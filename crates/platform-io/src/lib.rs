//! OS-facing audio, HID, DSX backend arbitration, and adaptive trigger policy engine.

pub mod audio;
pub mod controller;
pub mod trigger_policy;

pub use audio::{AudioDeviceInfo, AudioEngine, AudioHealth, AudioMetersAtomic};
pub use controller::{
    ActiveBackend, BackendPreference, ControllerConfig, ControllerRuntime, ControllerStatus,
};
pub use dualsense_proto::InputFeedback;
pub use trigger_policy::{
    LedConfig, TriggerConfig, TriggerPhilosophy, compute_led_state, compute_triggers,
};
