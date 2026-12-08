//! Fallback mappers for:
//! 1. Native Bluetooth legacy asymmetric rumble (`motor_left` heavy / `motor_right` light)
//! 2. DSX v3 `DSX.Mod.v1` `Type=10` 50 Hz Haptics Preset downmix (works wired & BT via DSX+)

use crate::config::HapticConfig;
use dsx_bridge::{DsxHapticPreset, HapticsWaveform};
use sim_telemetry::{SurfaceType, TelemetrySnapshot};

/// Maps 4-corner slip + suspension impacts + gravel texture to DualSense's two asymmetric
/// rumble channels (`(motor_left, motor_right)` in `0..=255`) for Native Bluetooth fallback.
pub fn compute_bt_rumble(telem: &TelemetrySnapshot, cfg: &HapticConfig) -> (u8, u8) {
    if !cfg.enabled || telem.paused || !telem.active || cfg.master_gain <= 0.001 {
        return (0, 0);
    }
    let max_raw_impact = telem.impact_intensity.into_iter().fold(0.0f32, f32::max);
    let max_crash = telem.chassis_crash[0].max(telem.chassis_crash[1]);
    let max_impact = (max_raw_impact * cfg.suspension_gain).max(max_crash * 1.15);
    let airborne_muted = cfg.airborne_droop_gate && telem.is_all_airborne();
    if airborne_muted && max_raw_impact <= 0.25 && max_crash <= 0.15 {
        return (0, 0);
    }

    let thr = cfg.slip_threshold_pct;
    let norm_slip = |s: f32| -> f32 {
        let a = s.abs();
        if airborne_muted || a <= thr {
            0.0
        } else {
            ((a - thr) / (100.0 - thr).max(1.0))
                .clamp(0.0, 1.0)
                .powf(0.8)
        }
    };

    let front_scrub = telem.front_understeer.clamp(0.0, 1.0) * 78.0;
    let front_slip = norm_slip(telem.slip_pct[0])
        .max(norm_slip(telem.slip_pct[1]))
        .max(norm_slip(front_scrub));
    let rear_slip = norm_slip(telem.slip_pct[2]).max(norm_slip(telem.slip_pct[3]));

    let gravel_bed = if !airborne_muted
        && matches!(
            telem.dominant_surface(),
            SurfaceType::Gravel | SurfaceType::DirtGrass
        ) {
        let spd = (telem.ground_speed_kmh / cfg.speed_ref_kmh.max(1.0)).clamp(0.0, 1.0);
        0.14 * spd * cfg.surface_gain * (1.0 - cfg.surface_duck_amount * front_slip.max(rear_slip))
    } else {
        0.0
    };

    // Left motor (heavy low-freq): rear slip weight + heavy suspension landings
    let left_f =
        ((rear_slip * cfg.rear_gain + max_impact * 0.90) * cfg.master_gain).clamp(0.0, 1.0);
    // Right motor (light crisp): front slip/lockup scrub + subtle gravel bed
    let right_f = ((front_slip * cfg.front_gain + gravel_bed + max_impact * 0.35)
        * cfg.master_gain)
        .clamp(0.0, 1.0);

    (
        (left_f * 255.0).round() as u8,
        (right_f * 255.0).round() as u8,
    )
}

/// Priority downmixer for DSX v3 `InstructionType::Haptics` (Form 1 Preset, 50 Hz rate limit):
/// Layer 2 Suspension Impact > Layer 1 Dominant Slip > Layer 3 Subtle Gravel Noise.
pub fn compute_dsx_haptic_preset(
    telem: &TelemetrySnapshot,
    cfg: &HapticConfig,
) -> Option<DsxHapticPreset> {
    if !cfg.enabled || telem.paused || !telem.active || cfg.master_gain <= 0.001 {
        return None;
    }
    // 1. Dedicated chassis crash or suspension/touchdown impact takes momentary priority
    // (never muted by airborne droop gate!)
    let max_crash = telem.chassis_crash[0].max(telem.chassis_crash[1]);
    if max_crash > 0.15 {
        let intensity = ((max_crash * cfg.master_gain).clamp(0.0, 1.0) * 255.0).round() as u8;
        if intensity >= 12 {
            return Some(DsxHapticPreset {
                waveform: HapticsWaveform::Sine,
                frequency_hz: 55,
                intensity,
                duration_ms: 220,
            });
        }
    }
    let max_impact = telem.impact_intensity.into_iter().fold(0.0f32, f32::max);
    if max_impact > 0.35 && cfg.suspension_gain > 0.05 {
        let intensity = ((max_impact * cfg.suspension_gain * cfg.master_gain).clamp(0.0, 1.0)
            * 255.0)
            .round() as u8;
        if intensity >= 12 {
            return Some(DsxHapticPreset {
                waveform: HapticsWaveform::Sine,
                frequency_hz: 60,
                intensity,
                duration_ms: 90,
            });
        }
    }

    if cfg.airborne_droop_gate && telem.is_all_airborne() {
        return None;
    }

    // 2. Dominant wheel slip (rear 58-76 Hz vs front 105-135 Hz)
    let thr = cfg.slip_threshold_pct;
    let front_scrub = telem.front_understeer.clamp(0.0, 1.0) * 78.0;
    let front_slip = telem.slip_pct[0]
        .abs()
        .max(telem.slip_pct[1].abs())
        .max(front_scrub);
    let rear_slip = telem.slip_pct[2].abs().max(telem.slip_pct[3].abs());
    let dom = front_slip.max(rear_slip);
    if dom > thr {
        let norm = ((dom - thr) / (100.0 - thr).max(1.0))
            .clamp(0.0, 1.0)
            .powf(0.75);
        let is_rear = rear_slip >= front_slip;
        let spd = (telem.ground_speed_kmh / cfg.speed_ref_kmh.max(1.0)).clamp(0.0, 1.0);
        let (lo, hi) = if is_rear {
            cfg.rear_hz_range
        } else {
            cfg.front_hz_range
        };
        let freq = (lo + (hi - lo) * spd).round().clamp(20.0, 500.0) as u16;
        let gain = if is_rear {
            cfg.rear_gain
        } else {
            cfg.front_gain
        };
        let intensity = ((norm * gain * cfg.master_gain).clamp(0.0, 1.0) * 255.0).round() as u8;
        if intensity >= 8 {
            return Some(DsxHapticPreset {
                waveform: HapticsWaveform::Sine,
                frequency_hz: freq,
                intensity,
                duration_ms: 80,
            });
        }
    }

    // 3. Subtle gravel/dirt ambient bed
    if matches!(
        telem.dominant_surface(),
        SurfaceType::Gravel | SurfaceType::DirtGrass
    ) && telem.ground_speed_kmh > 10.0
        && cfg.surface_gain > 0.05
    {
        let spd = (telem.ground_speed_kmh / cfg.speed_ref_kmh.max(1.0)).clamp(0.0, 1.0);
        let intensity = ((0.16 * spd.sqrt() * cfg.surface_gain * cfg.master_gain).clamp(0.0, 0.25)
            * 255.0)
            .round() as u8;
        if intensity >= 5 {
            return Some(DsxHapticPreset {
                waveform: HapticsWaveform::PinkNoise,
                frequency_hz: 140,
                intensity,
                duration_ms: 100,
            });
        }
    }

    None
}
