//! User-tunable haptic mixing configuration shared wait-free with the audio callback.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HapticConfig {
    pub enabled: bool,
    pub master_gain: f32,
    /// Deadzone slip percentage before Layer 1 slip haptics engage (default `8.0%`).
    pub slip_threshold_pct: f32,
    /// Front axle gain (`1.00` default for equal-force balance vs. 70 Hz rear resonance).
    pub front_gain: f32,
    /// Rear axle gain (`0.68` default to compensate for ~2.3× mechanical resonance at 70 Hz).
    pub rear_gain: f32,
    /// Front tactile frequency range in Hz (`100..=138 Hz`).
    pub front_hz_range: (f32, f32),
    /// Rear tactile frequency range in Hz (`54..=78 Hz`, centered on 70 Hz Edge peak).
    pub rear_hz_range: (f32, f32),
    /// Wheel speed (km/h) that maps to the upper end of each axle's Hz band.
    pub speed_ref_kmh: f32,
    /// Right-side fallback detune in Hz (`+3.5 Hz`) to prevent standing-wave mono collapse.
    pub right_detune_hz: f32,
    /// Layer 2: Suspension / curb / touchdown transient impulse gain (`0.0..=1.0`).
    pub suspension_gain: f32,
    /// Layer 3: Road surface ambient bed gain (`0.0..=1.0`, internally capped to `0.18`).
    pub surface_gain: f32,
    /// Slip sidechain ducking factor on Layer 3 (`0.0..=0.95`, default `0.75` = -75% during slip).
    pub surface_duck_amount: f32,
    /// Gate Layer 1 + Layer 3 to silence when a corner is airborne (full suspension droop).
    pub airborne_droop_gate: bool,
    /// Optional pure-tone VCM calibration sweep override (`Some(hz)` bypasses telemetry synth).
    pub sweep_override_hz: Option<f32>,
}

impl Default for HapticConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            master_gain: 0.90,
            slip_threshold_pct: 8.0,
            front_gain: 1.00,
            rear_gain: 0.68,
            front_hz_range: (100.0, 138.0),
            rear_hz_range: (54.0, 78.0),
            speed_ref_kmh: 160.0,
            right_detune_hz: 3.5,
            suspension_gain: 0.75,
            surface_gain: 0.65,
            surface_duck_amount: 0.75,
            airborne_droop_gate: true,
            sweep_override_hz: None,
        }
    }
}

impl HapticConfig {
    pub fn preset_tarmac() -> Self {
        Self {
            surface_gain: 0.35,
            suspension_gain: 0.80,
            slip_threshold_pct: 7.0,
            ..Default::default()
        }
    }

    pub fn preset_gravel() -> Self {
        Self {
            surface_gain: 0.75,
            suspension_gain: 0.85,
            slip_threshold_pct: 10.0,
            ..Default::default()
        }
    }

    pub fn preset_snow() -> Self {
        Self {
            surface_gain: 0.50,
            suspension_gain: 0.65,
            slip_threshold_pct: 12.0,
            front_hz_range: (94.0, 128.0),
            ..Default::default()
        }
    }
}
