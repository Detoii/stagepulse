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
    /// Dedicated log-scaled chassis collision severity (`[left, right]` in `0.0..=1.0`) for
    /// body/rock/tree/wall hits (`total_g > 6 G`), panned strictly by 3D impact direction.
    pub chassis_crash: [f32; 2],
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
    /// Front-axle lateral understeer / washout intensity (`0.0..=1.0`), `ayaw`-gated against flicks.
    pub front_understeer: f32,
    /// Rear-axle lateral oversteer / tail-out slide intensity (`0.0..=1.0`).
    pub rear_oversteer: f32,
    /// Signed chassis lateral acceleration in `G` (`+` = right turn / FL outside, `-` = left turn / FR outside).
    pub lateral_g: f32,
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
            chassis_crash: [0.0; 2],
            wheel_airborne: [false; 4],
            surface: [SurfaceType::Tarmac; 4],
            surface_roughness: [0.0; 4],
            rpm_norm: 0.0,
            throttle: 0.0,
            brake: 0.0,
            front_understeer: 0.0,
            rear_oversteer: 0.0,
            lateral_g: 0.0,
        }
    }
}

impl TelemetrySnapshot {
    /// Load-weighted dominant surface across all grounded corners so an unloaded inside
    /// corner during hard cornering doesn't flicker the HUD badge or BT fallback.
    pub fn dominant_surface(&self) -> SurfaceType {
        let mut weights = [0.0f32; 4];
        for i in 0..4 {
            if self.wheel_airborne[i] {
                continue;
            }
            let w = self.susp_deflection_norm[i].max(0.05);
            let idx = match self.surface[i] {
                SurfaceType::Tarmac => 0,
                SurfaceType::Gravel => 1,
                SurfaceType::Snow => 2,
                SurfaceType::DirtGrass => 3,
            };
            weights[idx] += w;
        }
        let best = weights
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        if weights[best] <= 0.0 {
            return self.surface[FL];
        }
        [
            SurfaceType::Tarmac,
            SurfaceType::Gravel,
            SurfaceType::Snow,
            SurfaceType::DirtGrass,
        ][best]
    }

    /// Dominant surface badge for the HUD (shows `"AIRBORNE"` when all 4 corners are in full droop).
    pub fn hud_surface_badge(&self) -> &'static str {
        if self.wheel_airborne.iter().all(|&a| a) {
            return "AIRBORNE";
        }
        self.dominant_surface().badge()
    }

    pub fn is_all_airborne(&self) -> bool {
        self.wheel_airborne.iter().all(|&a| a)
    }

    /// Returns `[FL, FR]` load-biased weights (`0.0..=1.0`) for front understeer scrub:
    /// the loaded outside front wheel stays at `1.0` while the unloaded inside wheel tapers
    /// gently down to `0.62` (symmetric `[1.0, 1.0]` on straight/ice washout; `0.0` if airborne).
    pub fn front_understeer_corner_weights(&self) -> [f32; 2] {
        let lat_bias = (self.lateral_g / 1.1).clamp(-1.0, 1.0);
        // `lateral_g > 0` = right turn -> FL is outside loaded wheel, FR is inside wheel
        let fl = if self.wheel_airborne[FL] {
            0.0
        } else if lat_bias < 0.0 {
            (1.0 + 0.38 * lat_bias).clamp(0.62, 1.0)
        } else {
            1.0
        };
        let fr = if self.wheel_airborne[FR] {
            0.0
        } else if lat_bias > 0.0 {
            (1.0 - 0.38 * lat_bias).clamp(0.62, 1.0)
        } else {
            1.0
        };
        [fl, fr]
    }
}
