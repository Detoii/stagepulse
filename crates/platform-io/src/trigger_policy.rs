//! Backend-agnostic Adaptive Trigger Policy Engine (all 4 philosophies) + RPM Shift LED Engine.

use dualsense_proto::{PlayerLeds, RgbColor, TriggerEffect};
use serde::{Deserialize, Serialize};
use sim_telemetry::TelemetrySnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TriggerPhilosophy {
    /// Default: whisper-light linear L2 slope (1..2/8) + high-freq scrub chatter on incipient lockup
    /// -> deeper chatter on full lockup; R2 free -> proportional wheelspin vibration.
    #[default]
    MotorsportPurist,
    /// Dynamic front/rear suspension load modulates light trigger weight (goes completely free over crests!).
    DynamicLoadAware,
    /// 2x2 Spatial Anchor: FL slip -> L2, FR slip -> R2; rear axle stays strictly in the palms.
    FrontCornerSpatial,
    /// Zero baseline spring resistance; triggers only pulse with crisp vibration when slipping.
    FeatherweightPureCue,
}

impl TriggerPhilosophy {
    pub const ALL: [Self; 4] = [
        Self::MotorsportPurist,
        Self::DynamicLoadAware,
        Self::FrontCornerSpatial,
        Self::FeatherweightPureCue,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::MotorsportPurist => "1. Motorsport Purist (Default)",
            Self::DynamicLoadAware => "2. Dynamic Load-Aware",
            Self::FrontCornerSpatial => "3. Front-Corner 2×2 Spatial",
            Self::FeatherweightPureCue => "4. Featherweight Pure Cue",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::MotorsportPurist => {
                "Light 1-to-2/8 brake slope, crisp scrub chatter at incipient lockup, deeper chatter at full lockup; R2 vibrates on wheelspin."
            }
            Self::DynamicLoadAware => {
                "Modulates light resistance from real suspension load—goes weightless over crests so you feel unloaded tires instantly."
            }
            Self::FrontCornerSpatial => {
                "Anchors FL slip to L2 and FR slip to R2 fingertips while rear slip stays deep in your palms."
            }
            Self::FeatherweightPureCue => {
                "Zero spring resistance during clean grip; triggers stay completely free until slip crosses threshold."
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TriggerConfig {
    pub enabled: bool,
    pub philosophy: TriggerPhilosophy,
    /// Master trigger intensity multiplier (`0.0..=1.0`).
    pub strength: f32,
    /// Slip percentage deadzone before trigger slip vibration engages (`1.0..=30.0`).
    pub slip_threshold_pct: f32,
    /// Optional subtle R2 rev-limiter micro-pulse when `rpm_norm >= 0.96`.
    pub rev_limiter_pulse: bool,
    /// Disabled by default: optional subtle mechanical bite-point cue on L2 (never a hard wall).
    pub soft_bite_point_enabled: bool,
    /// Zone position (`2..=7`, roughly 25%..75% pull) for the optional soft bite-point cue.
    pub soft_bite_point_pos: u8,
    /// Strength (`1..=2` recommended) for the optional soft bite-point cue.
    pub soft_bite_point_strength: u8,
}

impl Default for TriggerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            philosophy: TriggerPhilosophy::MotorsportPurist,
            strength: 0.90,
            slip_threshold_pct: 10.0,
            rev_limiter_pulse: true,
            soft_bite_point_enabled: false,
            soft_bite_point_pos: 4,
            soft_bite_point_strength: 2,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LedConfig {
    pub enabled: bool,
    pub player_leds_rpm_bar: bool,
    /// When using the Native HID backend while DSX is also running, pause Native LED writes
    /// so StagePulse and DSX do not fight over the lightbar and touchpad player indicators.
    #[serde(default = "default_true")]
    pub yield_when_dsx_active: bool,
    pub brightness: u8, // 0=high, 1=med, 2=low
    pub yellow_rpm_pct: f32,
    pub red_rpm_pct: f32,
    pub flash_rpm_pct: f32,
}

impl Default for LedConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            player_leds_rpm_bar: true,
            yield_when_dsx_active: true,
            brightness: 0,
            yellow_rpm_pct: 0.75,
            red_rpm_pct: 0.90,
            flash_rpm_pct: 0.96,
        }
    }
}

fn scale_amp(raw_1_to_8: f32, strength: f32) -> u8 {
    (raw_1_to_8 * strength.clamp(0.0, 1.0))
        .round()
        .clamp(1.0, 8.0) as u8
}

/// Quantize trigger vibration frequency to 2 Hz steps so DualSense actuator firmware
/// isn't repeatedly reset mid-cycle by 1 Hz slip jitter.
fn quantize_freq_hz(hz: f32, lo: f32, hi: f32) -> u8 {
    let clamped = hz.clamp(lo, hi);
    ((clamped * 0.5).round() * 2.0).clamp(lo, hi) as u8
}

fn build_optional_bite_detent(cfg: &TriggerConfig) -> TriggerEffect {
    let mut zones = [0u8; 10];
    let pos = cfg.soft_bite_point_pos.clamp(2, 7) as usize;
    let s = cfg.soft_bite_point_strength.clamp(1, 3);
    zones[pos] = s;
    if pos + 1 < 10 {
        zones[pos + 1] = s.saturating_sub(1).max(1);
    }
    TriggerEffect::MultiPosFeedback { zones }
}

/// Evaluates `(left_trigger_L2, right_trigger_R2)` from normalized telemetry and user trigger config.
pub fn compute_triggers(
    telem: &TelemetrySnapshot,
    cfg: &TriggerConfig,
) -> (TriggerEffect, TriggerEffect) {
    if !cfg.enabled || cfg.strength <= 0.01 || telem.paused || !telem.active {
        return (TriggerEffect::Off, TriggerEffect::Off);
    }

    let thr = cfg.slip_threshold_pct.clamp(1.0, 40.0);
    let fl = telem.slip_pct[0];
    let fr = telem.slip_pct[1];
    let rl = telem.slip_pct[2];
    let rr = telem.slip_pct[3];

    let front_lock = (-fl).max(-fr).max(0.0);
    let max_spin = fl.max(fr).max(rl).max(rr).max(0.0);
    let rear_lock = (-rl).max(-rr).max(0.0);
    let all_airborne = telem.is_all_airborne();

    let (l2, mut r2) = match cfg.philosophy {
        TriggerPhilosophy::MotorsportPurist => {
            // L2 Brake: whisper-light linear slope -> fine scrub chatter -> deeper lockup chatter
            let l2 = if all_airborne {
                TriggerEffect::Off
            } else if front_lock > thr + 20.0 {
                // Deep lockup: slower, heavier pulse signaling "bleed off brake!"
                let norm = ((front_lock - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                let amp = scale_amp(4.5 + 3.0 * norm, cfg.strength);
                let freq = quantize_freq_hz(18.0 - 6.0 * norm, 12.0, 18.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: amp,
                    frequency: freq,
                }
            } else if front_lock > thr {
                // Incipient lockup: crisp high-frequency rubber scrub
                let norm = ((front_lock - thr) / 20.0).clamp(0.0, 1.0);
                let amp = scale_amp(2.0 + 2.5 * norm, cfg.strength);
                let freq = quantize_freq_hz(24.0 + 14.0 * norm, 22.0, 38.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: amp,
                    frequency: freq,
                }
            } else if cfg.soft_bite_point_enabled {
                build_optional_bite_detent(cfg)
            } else {
                // Whisper-light progressive pedal weight (never stiff!)
                TriggerEffect::SlopeFeedback {
                    start: 1,
                    end: 9,
                    start_strength: 1,
                    end_strength: scale_amp(2.2, cfg.strength).min(3),
                }
            };

            // R2 Throttle: free on clean grip -> proportional spin vibration
            let r2 = if all_airborne {
                TriggerEffect::Off
            } else if max_spin > thr {
                let norm = ((max_spin - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                let amp = scale_amp(1.5 + 5.0 * norm, cfg.strength);
                let freq = quantize_freq_hz(14.0 + 18.0 * norm, 14.0, 32.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: amp,
                    frequency: freq,
                }
            } else if rear_lock > thr {
                let norm = ((rear_lock - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(1.5 + 4.0 * norm, cfg.strength),
                    frequency: quantize_freq_hz(14.0 + 12.0 * norm, 14.0, 28.0),
                }
            } else {
                TriggerEffect::Off
            };
            (l2, r2)
        }

        TriggerPhilosophy::DynamicLoadAware => {
            let front_load = 0.5 * (telem.susp_deflection_norm[0] + telem.susp_deflection_norm[1]);
            let rear_load = 0.5 * (telem.susp_deflection_norm[2] + telem.susp_deflection_norm[3]);
            let front_air = telem.wheel_airborne[0] && telem.wheel_airborne[1];
            let rear_air = telem.wheel_airborne[2] && telem.wheel_airborne[3];

            let l2 = if front_air || front_load < 0.12 {
                // Crest / unloaded front -> completely weightless warning!
                TriggerEffect::Off
            } else if front_lock > thr {
                let norm = ((front_lock - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(2.0 + 5.0 * norm, cfg.strength),
                    frequency: quantize_freq_hz(28.0 - 12.0 * norm, 14.0, 32.0),
                }
            } else {
                // Light load-proportional resistance (capped at 4/8 so always modulatable)
                let end_s = scale_amp(1.0 + 3.0 * front_load, cfg.strength).min(4);
                TriggerEffect::SlopeFeedback {
                    start: 1,
                    end: 9,
                    start_strength: 1,
                    end_strength: end_s,
                }
            };

            let r2 = if rear_air || rear_load < 0.12 {
                TriggerEffect::Off
            } else if max_spin > thr {
                let norm = ((max_spin - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(1.5 + 5.0 * norm, cfg.strength),
                    frequency: quantize_freq_hz(15.0 + 18.0 * norm, 14.0, 34.0),
                }
            } else if rear_lock > thr {
                let norm = ((rear_lock - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(1.5 + 4.0 * norm, cfg.strength),
                    frequency: quantize_freq_hz(14.0 + 12.0 * norm, 14.0, 28.0),
                }
            } else {
                let end_s = scale_amp(1.0 + 1.5 * rear_load, cfg.strength).min(3);
                TriggerEffect::SlopeFeedback {
                    start: 2,
                    end: 9,
                    start_strength: 1,
                    end_strength: end_s,
                }
            };
            (l2, r2)
        }

        TriggerPhilosophy::FrontCornerSpatial => {
            let us_w = telem.front_understeer_corner_weights();
            let us_base = telem.front_understeer.clamp(0.0, 1.0) * 78.0;
            let corner_vib = |slip: f32, understeer_pct: f32, airborne: bool| -> TriggerEffect {
                let a = slip.abs().max(understeer_pct);
                if airborne || a <= thr {
                    return TriggerEffect::Off;
                }
                let norm = ((a - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(1.5 + 6.5 * norm, cfg.strength),
                    frequency: quantize_freq_hz(16.0 + 22.0 * norm, 16.0, 38.0),
                }
            };
            (
                corner_vib(fl, us_base * us_w[0], telem.wheel_airborne[0]),
                corner_vib(fr, us_base * us_w[1], telem.wheel_airborne[1]),
            )
        }

        TriggerPhilosophy::FeatherweightPureCue => {
            let l2 = if !all_airborne && front_lock > thr {
                let norm = ((front_lock - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(2.0 + 5.0 * norm, cfg.strength),
                    frequency: quantize_freq_hz(24.0 - 8.0 * norm, 14.0, 30.0),
                }
            } else {
                TriggerEffect::Off
            };
            let r2 = if !all_airborne && max_spin > thr {
                let norm = ((max_spin - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(1.5 + 5.0 * norm, cfg.strength),
                    frequency: quantize_freq_hz(16.0 + 18.0 * norm, 14.0, 34.0),
                }
            } else if !all_airborne && rear_lock > thr {
                let norm = ((rear_lock - thr) / (100.0 - thr).max(1.0)).clamp(0.0, 1.0);
                TriggerEffect::Vibration {
                    start: 1,
                    amplitude: scale_amp(1.5 + 4.0 * norm, cfg.strength),
                    frequency: quantize_freq_hz(14.0 + 12.0 * norm, 14.0, 28.0),
                }
            } else {
                TriggerEffect::Off
            };
            (l2, r2)
        }
    };

    // Optional subtle rev-limiter upshift cue on R2 when R2 isn't already busy with slip
    if cfg.rev_limiter_pulse
        && matches!(r2, TriggerEffect::Off)
        && telem.rpm_norm >= 0.96
        && telem.throttle > 0.5
    {
        r2 = TriggerEffect::Vibration {
            start: 4,
            amplitude: scale_amp(2.5, cfg.strength).min(3),
            frequency: 36,
        };
    }

    (l2, r2)
}

/// Computes RGB shift lightbar + 5-LED progressive RPM bar.
pub fn compute_led_state(
    telem: &TelemetrySnapshot,
    cfg: &LedConfig,
    flash_phase_on: bool,
) -> (RgbColor, PlayerLeds) {
    if !cfg.enabled {
        return (RgbColor::new(0, 0, 0), PlayerLeds::Off);
    }
    if telem.paused || !telem.active {
        return (RgbColor::new(0, 40, 160), PlayerLeds::Off);
    }

    let rpm = telem.rpm_norm.clamp(0.0, 1.0);
    let color = if rpm >= cfg.flash_rpm_pct {
        if flash_phase_on {
            RgbColor::new(255, 20, 20)
        } else {
            RgbColor::new(255, 255, 255)
        }
    } else if rpm >= cfg.red_rpm_pct {
        RgbColor::new(255, 24, 0)
    } else if rpm >= cfg.yellow_rpm_pct {
        let t = ((rpm - cfg.yellow_rpm_pct) / (cfg.red_rpm_pct - cfg.yellow_rpm_pct).max(0.01))
            .clamp(0.0, 1.0);
        RgbColor::new(255, (235.0 * (1.0 - t * 0.7)) as u8, 0)
    } else {
        RgbColor::new(0, 210, 90)
    };

    let player = if cfg.player_leds_rpm_bar {
        if rpm >= 0.92 {
            PlayerLeds::Five
        } else if rpm >= 0.78 {
            PlayerLeds::Four
        } else if rpm >= 0.62 {
            PlayerLeds::Three
        } else if rpm >= 0.45 {
            PlayerLeds::Two
        } else if rpm >= 0.25 {
            PlayerLeds::One
        } else {
            PlayerLeds::Off
        }
    } else {
        PlayerLeds::Off
    };

    (color, player)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn purist_l2_never_exceeds_light_slope_before_lockup() {
        let snap = TelemetrySnapshot {
            active: true,
            paused: false,
            ground_speed_kmh: 90.0,
            susp_deflection_norm: [0.55; 4],
            ..Default::default()
        };
        let cfg = TriggerConfig::default();
        let (l2, r2) = compute_triggers(&snap, &cfg);
        assert!(matches!(
            l2,
            TriggerEffect::SlopeFeedback {
                end_strength: 1..=3,
                ..
            }
        ));
        assert_eq!(r2, TriggerEffect::Off);
    }

    #[test]
    fn dynamic_load_aware_goes_free_over_crest() {
        let snap = TelemetrySnapshot {
            active: true,
            paused: false,
            ground_speed_kmh: 110.0,
            susp_deflection_norm: [0.02; 4],
            wheel_airborne: [true; 4],
            ..Default::default()
        };
        let cfg = TriggerConfig {
            philosophy: TriggerPhilosophy::DynamicLoadAware,
            ..Default::default()
        };
        assert_eq!(
            compute_triggers(&snap, &cfg),
            (TriggerEffect::Off, TriggerEffect::Off)
        );
    }

    #[test]
    fn spatial_anchor_routes_fl_to_l2_and_fr_to_r2() {
        let snap = TelemetrySnapshot {
            active: true,
            paused: false,
            ground_speed_kmh: 80.0,
            slip_pct: [-50.0, 0.0, 80.0, 80.0],
            ..Default::default()
        };
        let cfg = TriggerConfig {
            philosophy: TriggerPhilosophy::FrontCornerSpatial,
            ..Default::default()
        };
        let (l2, r2) = compute_triggers(&snap, &cfg);
        assert!(matches!(l2, TriggerEffect::Vibration { .. }));
        assert_eq!(
            r2,
            TriggerEffect::Off,
            "rear slip must stay in palms, not R2"
        );
    }

    #[test]
    fn front_understeer_does_not_false_trigger_purist_but_drives_spatial_front_triggers() {
        let snap = TelemetrySnapshot {
            active: true,
            paused: false,
            ground_speed_kmh: 70.0,
            slip_pct: [0.0; 4],
            front_understeer: 0.80,
            lateral_g: 0.9,
            ..Default::default()
        };
        let (purist_l2, purist_r2) = compute_triggers(&snap, &TriggerConfig::default());
        assert!(
            matches!(purist_l2, TriggerEffect::SlopeFeedback { .. }),
            "coasting front understeer must not false-trigger L2 brake lockup"
        );
        assert_eq!(
            purist_r2,
            TriggerEffect::Off,
            "coasting front understeer must not false-trigger R2 wheelspin"
        );

        let spatial_cfg = TriggerConfig {
            philosophy: TriggerPhilosophy::FrontCornerSpatial,
            ..Default::default()
        };
        let (sp_l2, sp_r2) = compute_triggers(&snap, &spatial_cfg);
        assert!(matches!(sp_l2, TriggerEffect::Vibration { .. }));
        assert!(matches!(sp_r2, TriggerEffect::Vibration { .. }));
    }
}
