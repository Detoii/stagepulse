//! Strictly zero-allocation real-time 4-channel 48 kHz procedural haptic synthesizer
//! calibrated to Sony DualSense / DualSense Edge Foster VCM actuators.
//!
//! Channel layout:
//! - `ch0`: Speaker / Headphone L (always `0.0`)
//! - `ch1`: Headphone R (always `0.0`)
//! - `ch2`: Left grip VCM (`FL + RL`)
//! - `ch3`: Right grip VCM (`FR + RR`)

pub mod config;
pub mod fallback;
pub mod sweep;
pub mod synth;

pub use config::HapticConfig;
pub use fallback::{compute_bt_rumble, compute_dsx_haptic_preset};
pub use sweep::{SWEEP_FREQS_HZ, SweepCommand, SweepPoint, VcmSweepGenerator};
pub use synth::{DualSenseHapticSynth, ProcessMeters};
