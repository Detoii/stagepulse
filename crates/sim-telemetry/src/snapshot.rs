//! Normalized, zero-allocation `Copy` telemetry snapshot shared across all threads.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GameId {
    #[default]
    SyntheticBench,
    RbrNgp,
    ReplayFile,
}

impl GameId {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::SyntheticBench => "Test Bench",
            Self::RbrNgp => "Richard Burns Rally (NGP)",
            Self::ReplayFile => "Session Replay (.simrec)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SurfaceType {
    #[default]
    Tarmac,
    Gravel,
    Snow,
    DirtGrass,
}

impl SurfaceType {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Tarmac => "TARMAC",
            Self::Gravel => "GRAVEL",
            Self::Snow => "SNOW",
            Self::DirtGrass => "DIRT",
        }
    }
}

/// Wheel corner order used everywhere in StagePulse: `[FL, FR, RL, RR]`.
pub const FL: usize = 0;
pub const FR: usize = 1;
pub const RL: usize = 2;
pub const RR: usize = 3;

/// Compact `Copy` telemetry frame published via `triple_buffer` to DSP, Controller, and UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TelemetrySnapshot {
    pub game_id: GameId,
    pub frame_counter: u64,
    pub active: bool,
    pub paused: bool,
    pub ground_speed_kmh: f32,
    /// Per-wheel rotational linear speed in km/h (`[FL, FR, RL, RR]`).
    pub wheel_speed_kmh: [f32; 4],
    /// Signed slip percentage in `-100.0..=100.0` (`+` = wheelspin, `-` = brake lockup).
    pub slip_pct: [f32; 4],
    /// Per-wheel speed delta relative to ground speed (`wheel_speed - ground_speed`, km/h).
    pub wheel_delta_kmh: [f32; 4],
    /// Normalized suspension compression (`0.0` = full droop/airborne, `0.5` = ride height, `1.0` = bumpstop).
    pub susp_deflection_norm: [f32; 4],
    /// Damper piston velocity in m/s (`+` = compression spike, `-` = rebound).
    pub damper_vel: [f32; 4],
    /// Normalized transient impact intensity (`0.0..=1.0`) for HUD rail flash & DSP impulse trigger.
    pub impact_intensity: [f32; 4],
    /// True when the wheel is at full droop / airborne.
    pub wheel_airborne: [bool; 4],
    /// Per-wheel road surface classification.
    pub surface: [SurfaceType; 4],
    /// Per-wheel high-frequency road roughness (`0.0..=1.0`, derived from 720 Hz damper jerk).
    pub surface_roughness: [f32; 4],
    /// Normalized engine RPM (`0.0..=1.0`, `>= 0.96` = shift flash / limiter).
    pub rpm_norm: f32,
    /// Driver throttle input (`0.0..=1.0`).
    pub throttle: f32,
    /// Driver brake input (`0.0..=1.0`).
    pub brake: f32,
}

impl Default for TelemetrySnapshot {
    fn default() -> Self {
        Self {
            game_id: GameId::SyntheticBench,
            frame_counter: 0,
            active: false,
            paused: true,
            ground_speed_kmh: 0.0,
            wheel_speed_kmh: [0.0; 4],
            slip_pct: [0.0; 4],
            wheel_delta_kmh: [0.0; 4],
            susp_deflection_norm: [0.5; 4],
            damper_vel: [0.0; 4],
            impact_intensity: [0.0; 4],
            wheel_airborne: [false; 4],
            surface: [SurfaceType::Tarmac; 4],
            surface_roughness: [0.0; 4],
            rpm_norm: 0.0,
            throttle: 0.0,
            brake: 0.0,
        }
    }
}

impl TelemetrySnapshot {
    /// Dominant surface badge for the HUD (shows `"AIRBORNE"` when all 4 corners are in full droop).
    pub fn hud_surface_badge(&self) -> &'static str {
        if self.wheel_airborne.iter().all(|&a| a) {
            return "AIRBORNE";
        }
        // Prefer front-left surface or majority surface.
        self.surface[FL].badge()
    }

    pub fn is_all_airborne(&self) -> bool {
        self.wheel_airborne.iter().all(|&a| a)
    }
}
