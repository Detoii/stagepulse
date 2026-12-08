//! Built-in Synthetic Test Bench porting the Windows demo's 7 wheel patterns,
//! 60 s stepped-sinusoidal waveform, instant 0.85 s corner pulses, and interactive rally scenarios.

use crate::snapshot::{FL, FR, GameId, RL, RR, SurfaceType, TelemetrySnapshot};
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

pub const TOTAL_DURATION_S: f64 = 60.0;
pub const CYCLE_DURATION_S: f64 = 30.0;
const PAUSE_LEVELS: [f64; 5] = [20.0, 40.0, 60.0, 80.0, 100.0];
const PAUSE_DUR_S: f64 = 2.0;

#[derive(Debug, Clone, Copy)]
pub struct BenchPattern {
    pub id: usize,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub mask: [bool; 4], // [FL, FR, RL, RR]
}

pub const BENCH_PATTERNS: [BenchPattern; 7] = [
    BenchPattern {
        id: 1,
        name: "All 4 Wheels",
        subtitle: "FL + FR + RL + RR",
        mask: [true, true, true, true],
    },
    BenchPattern {
        id: 2,
        name: "Front Axle",
        subtitle: "FL + FR",
        mask: [true, true, false, false],
    },
    BenchPattern {
        id: 3,
        name: "Rear Axle",
        subtitle: "RL + RR",
        mask: [false, false, true, true],
    },
    BenchPattern {
        id: 4,
        name: "Front Left",
        subtitle: "FL Only",
        mask: [true, false, false, false],
    },
    BenchPattern {
        id: 5,
        name: "Front Right",
        subtitle: "FR Only",
        mask: [false, true, false, false],
    },
    BenchPattern {
        id: 6,
        name: "Rear Left",
        subtitle: "RL Only",
        mask: [false, false, true, false],
    },
    BenchPattern {
        id: 7,
        name: "Rear Right",
        subtitle: "RR Only",
        mask: [false, false, false, true],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SlipPolarity {
    #[default]
    Alternating,
    Spin,
    Lockup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuickPulseTarget {
    FL,
    FR,
    RL,
    RR,
    LeftSide,
    RightSide,
    UndersteerLeft,
    UndersteerRight,
    UndersteerBoth,
    OversteerLeft,
    OversteerRight,
    CurbHitFL,
    CrashLeft,
    CrashRight,
    CrashHeadOn,
    JumpLanding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BenchScenario {
    FrontLockup,
    GravelDrift,
    CrestJump,
    FlCurbHit,
    CleanGravel,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SteppedSineEval {
    pub mag_pct: f64,
    pub cycle: u8,
    pub is_hold: bool,
    pub hold_pct: u8,
}

/// Exact port of `DemoEngine.EvalSteppedSine` (60 s total, 2×30 s cycles, 2 s holds at 20/40/60/80/100%).
pub fn eval_stepped_sine(t_total: f64) -> SteppedSineEval {
    if t_total <= 0.0 {
        return SteppedSineEval {
            mag_pct: 0.0,
            cycle: 1,
            is_hold: false,
            hold_pct: 0,
        };
    }
    if t_total >= TOTAL_DURATION_S {
        return SteppedSineEval {
            mag_pct: 0.0,
            cycle: 2,
            is_hold: false,
            hold_pct: 0,
        };
    }

    let cycle = if t_total < CYCLE_DURATION_S { 1 } else { 2 };
    let tc = t_total - f64::from(cycle - 1) * CYCLE_DURATION_S;

    let mut acc_pause = 0.0;
    for &lvl in &PAUSE_LEVELS {
        let c = (1.0 - lvl / 50.0).clamp(-1.0, 1.0);
        let pause_motion_t = (c.acos() / TAU) * 20.0;
        let start_pause = pause_motion_t + acc_pause;
        let end_pause = start_pause + PAUSE_DUR_S;

        if tc < start_pause {
            let tm = tc - acc_pause;
            let u = tm / 20.0;
            let mag_pct = 50.0 * (1.0 - (TAU * u).cos());
            return SteppedSineEval {
                mag_pct,
                cycle,
                is_hold: false,
                hold_pct: 0,
            };
        }
        if tc <= end_pause {
            return SteppedSineEval {
                mag_pct: lvl,
                cycle,
                is_hold: true,
                hold_pct: lvl as u8,
            };
        }
        acc_pause += PAUSE_DUR_S;
    }

    let tm = tc - acc_pause;
    let u = (tm / 20.0).min(1.0);
    let mag_pct = 50.0 * (1.0 - (TAU * u).cos());
    SteppedSineEval {
        mag_pct,
        cycle,
        is_hold: false,
        hold_pct: 0,
    }
}

#[derive(Debug, Clone)]
pub enum BenchControl {
    Play,
    Pause,
    Stop,
    Restart,
    Seek(f64),
    SetPattern(usize),
    SetLoop(bool),
    SetPolarity(SlipPolarity),
    SetSurface(SurfaceType),
    SetBaseSpeedKmh(f32),
    QuickPulse(QuickPulseTarget),
    TriggerScenario(BenchScenario),
}

#[derive(Debug, Clone)]
pub struct BenchState {
    pub running: bool,
    pub pattern_id: usize,
    pub elapsed_s: f64,
    pub looping: bool,
    pub polarity: SlipPolarity,
    pub surface: SurfaceType,
    pub base_speed_kmh: f32,
    pub phase_label: String,
    pub active_scenario: Option<BenchScenario>,
}

impl Default for BenchState {
    fn default() -> Self {
        Self {
            running: false,
            pattern_id: 1,
            elapsed_s: 0.0,
            looping: true,
            polarity: SlipPolarity::Alternating,
            surface: SurfaceType::Tarmac,
            base_speed_kmh: 95.0,
            phase_label: "Idle".to_string(),
            active_scenario: None,
        }
    }
}

pub struct SyntheticBenchSource {
    pub state: BenchState,
    pulse_target: Option<QuickPulseTarget>,
    pulse_remaining_s: f64,
    scenario_remaining_s: f64,
    frame_counter: u64,
}

impl Default for SyntheticBenchSource {
    fn default() -> Self {
        Self {
            state: BenchState::default(),
            pulse_target: None,
            pulse_remaining_s: 0.0,
            scenario_remaining_s: 0.0,
            frame_counter: 0,
        }
    }
}

impl SyntheticBenchSource {
    pub fn apply_control(&mut self, ctrl: BenchControl) {
        match ctrl {
            BenchControl::Play => {
                self.pulse_target = None;
                self.state.active_scenario = None;
                if self.state.elapsed_s >= TOTAL_DURATION_S - 0.02 {
                    self.state.elapsed_s = 0.0;
                }
                self.state.running = true;
            }
            BenchControl::Pause => {
                self.state.running = false;
                self.state.phase_label = "Paused".to_string();
            }
            BenchControl::Stop => {
                self.state.running = false;
                self.state.elapsed_s = 0.0;
                self.pulse_target = None;
                self.state.active_scenario = None;
                self.state.phase_label = "Idle".to_string();
            }
            BenchControl::Restart => {
                self.pulse_target = None;
                self.state.active_scenario = None;
                self.state.elapsed_s = 0.0;
                self.state.running = true;
            }
            BenchControl::Seek(t) => {
                self.state.elapsed_s = t.clamp(0.0, TOTAL_DURATION_S);
            }
            BenchControl::SetPattern(id) => {
                if (1..=BENCH_PATTERNS.len()).contains(&id) {
                    self.state.pattern_id = id;
                }
            }
            BenchControl::SetLoop(l) => self.state.looping = l,
            BenchControl::SetPolarity(p) => self.state.polarity = p,
            BenchControl::SetSurface(s) => self.state.surface = s,
            BenchControl::SetBaseSpeedKmh(spd) => {
                self.state.base_speed_kmh = spd.clamp(15.0, 220.0);
            }
            BenchControl::QuickPulse(target) => {
                self.state.running = false;
                self.state.active_scenario = None;
                self.pulse_target = Some(target);
                self.pulse_remaining_s = match target {
                    QuickPulseTarget::JumpLanding => 1.4,
                    QuickPulseTarget::UndersteerLeft
                    | QuickPulseTarget::UndersteerRight
                    | QuickPulseTarget::UndersteerBoth
                    | QuickPulseTarget::OversteerLeft
                    | QuickPulseTarget::OversteerRight => 1.2,
                    _ => 0.85,
                };
                self.state.phase_label = format!("Quick Pulse: {target:?}");
            }
            BenchControl::TriggerScenario(sc) => {
                self.state.running = false;
                self.pulse_target = None;
                self.state.active_scenario = Some(sc);
                self.scenario_remaining_s = 4.0;
                self.state.phase_label = format!("Scenario: {sc:?}");
            }
        }
    }

    /// Advances the synthetic bench by `dt_s` and produces a fresh [`TelemetrySnapshot`].
    pub fn step(&mut self, dt_s: f64) -> TelemetrySnapshot {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let base_spd = self.state.base_speed_kmh;

        // 1. Active one-shot quick pulse
        if let Some(target) = self.pulse_target {
            self.pulse_remaining_s -= dt_s;
            if self.pulse_remaining_s <= 0.0 {
                self.pulse_target = None;
                self.state.phase_label = "Idle".to_string();
                return TelemetrySnapshot::default();
            }
            return self.build_quick_pulse(target, base_spd);
        }

        // 2. Active interactive rally scenario (matches HUD mockup scenarios)
        if let Some(sc) = self.state.active_scenario {
            self.scenario_remaining_s -= dt_s;
            if self.scenario_remaining_s <= 0.0 {
                self.state.active_scenario = None;
                self.state.phase_label = "Idle".to_string();
                return TelemetrySnapshot::default();
            }
            return self.build_scenario(sc, 4.0 - self.scenario_remaining_s);
        }

        // 3. Stepped sinusoidal 60 s timeline
        if !self.state.running {
            return TelemetrySnapshot::default();
        }

        self.state.elapsed_s += dt_s;
        if self.state.elapsed_s >= TOTAL_DURATION_S {
            if self.state.looping {
                self.state.elapsed_s %= TOTAL_DURATION_S;
            } else {
                self.state.elapsed_s = TOTAL_DURATION_S;
                self.state.running = false;
                self.state.phase_label = "Complete".to_string();
                return TelemetrySnapshot::default();
            }
        }

        let eval = eval_stepped_sine(self.state.elapsed_s);
        let sign = match self.state.polarity {
            SlipPolarity::Spin => 1.0f32,
            SlipPolarity::Lockup => -1.0f32,
            SlipPolarity::Alternating => {
                if eval.cycle == 1 {
                    1.0
                } else {
                    -1.0
                }
            }
        };

        self.state.phase_label = if eval.is_hold {
            format!("Cycle {} Hold {}%", eval.cycle, eval.hold_pct)
        } else {
            format!(
                "Cycle {} {} ({:.0}%)",
                eval.cycle,
                if sign > 0.0 { "Spin" } else { "Lockup" },
                eval.mag_pct
            )
        };

        let pat = BENCH_PATTERNS[self.state.pattern_id - 1];
        let signed_slip = sign * (eval.mag_pct as f32);

        let mut slip_pct = [0.0f32; 4];
        let mut wheel_speed_kmh = [base_spd; 4];
        let mut wheel_delta_kmh = [0.0f32; 4];
        for i in 0..4 {
            if pat.mask[i] {
                slip_pct[i] = signed_slip;
                let wspd = (base_spd * (1.0 + signed_slip / 100.0)).max(0.0);
                wheel_speed_kmh[i] = wspd;
                wheel_delta_kmh[i] = wspd - base_spd;
            }
        }

        TelemetrySnapshot {
            game_id: GameId::SyntheticBench,
            frame_counter: self.frame_counter,
            active: true,
            paused: false,
            ground_speed_kmh: base_spd,
            wheel_speed_kmh,
            slip_pct,
            wheel_delta_kmh,
            susp_deflection_norm: [0.52; 4],
            damper_vel: [0.0; 4],
            impact_intensity: [0.0; 4],
            wheel_airborne: [false; 4],
            surface: [self.state.surface; 4],
            surface_roughness: [default_bench_roughness(self.state.surface); 4],
            rpm_norm: (0.25 + 0.72 * (eval.mag_pct as f32 / 100.0)).clamp(0.0, 1.0),
            throttle: if sign > 0.0 {
                (eval.mag_pct as f32 / 100.0).clamp(0.0, 1.0)
            } else {
                0.0
            },
            brake: if sign < 0.0 {
                (eval.mag_pct as f32 / 100.0).clamp(0.0, 1.0)
            } else {
                0.0
            },
            ..Default::default()
        }
    }

    fn build_quick_pulse(&self, target: QuickPulseTarget, base_spd: f32) -> TelemetrySnapshot {
        let mut snap = TelemetrySnapshot {
            game_id: GameId::SyntheticBench,
            frame_counter: self.frame_counter,
            active: true,
            paused: false,
            ground_speed_kmh: base_spd,
            wheel_speed_kmh: [base_spd; 4],
            surface: [self.state.surface; 4],
            rpm_norm: 0.65,
            ..Default::default()
        };

        let set_corner = |s: &mut TelemetrySnapshot, idx: usize, slip: f32| {
            s.slip_pct[idx] = slip;
            s.wheel_speed_kmh[idx] = (base_spd * (1.0 + slip / 100.0)).max(0.0);
            s.wheel_delta_kmh[idx] = s.wheel_speed_kmh[idx] - base_spd;
        };

        match target {
            QuickPulseTarget::FL => {
                set_corner(&mut snap, FL, -75.0);
                snap.brake = 0.8;
            }
            QuickPulseTarget::FR => {
                set_corner(&mut snap, FR, -75.0);
                snap.brake = 0.8;
            }
            QuickPulseTarget::RL => {
                set_corner(&mut snap, RL, 80.0);
                snap.throttle = 0.85;
            }
            QuickPulseTarget::RR => {
                set_corner(&mut snap, RR, 80.0);
                snap.throttle = 0.85;
            }
            QuickPulseTarget::LeftSide => {
                set_corner(&mut snap, FL, 75.0);
                set_corner(&mut snap, RL, 75.0);
                snap.throttle = 0.8;
            }
            QuickPulseTarget::RightSide => {
                set_corner(&mut snap, FR, 75.0);
                set_corner(&mut snap, RR, 75.0);
                snap.throttle = 0.8;
            }
            QuickPulseTarget::UndersteerLeft => {
                // Pure front washout biased to Left grip (right-hand turn: FL outside loaded).
                // Zero longitudinal slip so only the 92-130 Hz front scrub layer fires.
                snap.front_understeer = 0.88;
                snap.lateral_g = 1.15;
                snap.susp_deflection_norm = [0.78, 0.36, 0.68, 0.40];
            }
            QuickPulseTarget::UndersteerRight => {
                // Pure front washout biased to Right grip (left-hand turn: FR outside loaded).
                snap.front_understeer = 0.88;
                snap.lateral_g = -1.15;
                snap.susp_deflection_norm = [0.36, 0.78, 0.40, 0.68];
            }
            QuickPulseTarget::UndersteerBoth => {
                // Symmetric straight-ahead black-ice front plow (FL + FR equal).
                snap.front_understeer = 0.90;
                snap.lateral_g = 0.0;
                snap.susp_deflection_norm = [0.55, 0.55, 0.50, 0.50];
            }
            QuickPulseTarget::OversteerLeft => {
                // Isolated rear-axle slide biased to Left grip (RL outside loaded, FL/FR silent).
                snap.rear_oversteer = 0.82;
                snap.lateral_g = 0.95;
                snap.throttle = 0.65;
                snap.susp_deflection_norm = [0.66, 0.40, 0.76, 0.36];
                set_corner(&mut snap, RL, 64.0);
                set_corner(&mut snap, RR, 42.0);
            }
            QuickPulseTarget::OversteerRight => {
                // Isolated rear-axle slide biased to Right grip (RR outside loaded, FL/FR silent).
                snap.rear_oversteer = 0.82;
                snap.lateral_g = -0.95;
                snap.throttle = 0.65;
                snap.susp_deflection_norm = [0.40, 0.66, 0.36, 0.76];
                set_corner(&mut snap, RL, 42.0);
                set_corner(&mut snap, RR, 64.0);
            }
            QuickPulseTarget::CurbHitFL => {
                let fresh = self.pulse_remaining_s > 0.68;
                snap.susp_deflection_norm[FL] = if fresh { 0.96 } else { 0.56 };
                snap.damper_vel[FL] = if fresh { 2.8 } else { 0.0 };
                snap.impact_intensity[FL] = if fresh { 0.95 } else { 0.1 };
            }
            QuickPulseTarget::CrashLeft => {
                let fresh = self.pulse_remaining_s > 0.72;
                snap.ground_speed_kmh = 0.0;
                snap.susp_deflection_norm = if fresh {
                    [0.98, 0.35, 0.95, 0.35]
                } else {
                    [0.5; 4]
                };
                snap.impact_intensity = if fresh {
                    [1.0, 0.30, 1.0, 0.30]
                } else {
                    [0.0; 4]
                };
                snap.chassis_crash = if fresh { [1.0, 0.30] } else { [0.0; 2] };
            }
            QuickPulseTarget::CrashRight => {
                let fresh = self.pulse_remaining_s > 0.72;
                snap.ground_speed_kmh = 0.0;
                snap.susp_deflection_norm = if fresh {
                    [0.35, 0.98, 0.35, 0.95]
                } else {
                    [0.5; 4]
                };
                snap.impact_intensity = if fresh {
                    [0.30, 1.0, 0.30, 1.0]
                } else {
                    [0.0; 4]
                };
                snap.chassis_crash = if fresh { [0.30, 1.0] } else { [0.0; 2] };
            }
            QuickPulseTarget::CrashHeadOn => {
                let fresh = self.pulse_remaining_s > 0.72;
                snap.ground_speed_kmh = 0.0;
                snap.susp_deflection_norm = if fresh {
                    [1.0, 1.0, 0.75, 0.75]
                } else {
                    [0.5; 4]
                };
                snap.impact_intensity = if fresh {
                    [1.0, 1.0, 0.75, 0.75]
                } else {
                    [0.0; 4]
                };
                snap.chassis_crash = if fresh { [1.0, 1.0] } else { [0.0; 2] };
            }
            QuickPulseTarget::JumpLanding => {
                // First 0.85 s airborne (weightless), then landing impact!
                if self.pulse_remaining_s > 0.55 {
                    snap.wheel_airborne = [true; 4];
                    snap.susp_deflection_norm = [0.02; 4];
                } else if self.pulse_remaining_s > 0.35 {
                    snap.susp_deflection_norm = [0.95; 4];
                    snap.damper_vel = [3.2, 3.0, 2.9, 2.8];
                    snap.impact_intensity = [0.95, 0.92, 0.88, 0.86];
                }
            }
        }
        snap
    }

    fn build_scenario(&self, sc: BenchScenario, t_in_sc: f64) -> TelemetrySnapshot {
        let mut snap = TelemetrySnapshot {
            game_id: GameId::SyntheticBench,
            frame_counter: self.frame_counter,
            active: true,
            paused: false,
            ground_speed_kmh: 98.0,
            ..Default::default()
        };

        let apply = |s: &mut TelemetrySnapshot, slips: [f32; 4], susp: [f32; 4], imp: [f32; 4]| {
            s.slip_pct = slips;
            s.susp_deflection_norm = susp;
            s.impact_intensity = imp;
            for i in 0..4 {
                s.wheel_speed_kmh[i] = (s.ground_speed_kmh * (1.0 + slips[i] / 100.0)).max(0.0);
                s.wheel_delta_kmh[i] = s.wheel_speed_kmh[i] - s.ground_speed_kmh;
                s.damper_vel[i] = imp[i] * 2.8;
                s.wheel_airborne[i] = susp[i] < 0.08;
            }
        };

        match sc {
            BenchScenario::FrontLockup => {
                snap.surface = [SurfaceType::Tarmac; 4];
                snap.surface_roughness = [0.15; 4];
                snap.brake = 0.82;
                snap.rpm_norm = 0.62;
                apply(
                    &mut snap,
                    [-68.0, -46.0, -11.0, -8.0],
                    [0.84, 0.78, 0.24, 0.28],
                    [0.15, 0.10, 0.0, 0.0],
                );
            }
            BenchScenario::GravelDrift => {
                snap.surface = [SurfaceType::Gravel; 4];
                snap.surface_roughness = [0.75; 4];
                snap.throttle = 0.92;
                snap.rpm_norm = 0.88;
                snap.rear_oversteer = 0.72;
                snap.lateral_g = -0.85;
                apply(
                    &mut snap,
                    [14.0, 22.0, 64.0, 78.0],
                    [0.36, 0.62, 0.42, 0.76],
                    [0.12, 0.18, 0.22, 0.25],
                );
            }
            BenchScenario::CrestJump => {
                snap.surface = [SurfaceType::Gravel; 4];
                snap.surface_roughness = [0.75; 4];
                snap.throttle = 0.45;
                snap.rpm_norm = 0.74;
                if t_in_sc < 2.2 {
                    apply(&mut snap, [0.0; 4], [0.02, 0.02, 0.04, 0.04], [0.0; 4]);
                } else if t_in_sc < 2.55 {
                    apply(
                        &mut snap,
                        [6.0, 8.0, 10.0, 12.0],
                        [0.95, 0.93, 0.90, 0.88],
                        [0.95, 0.92, 0.88, 0.85],
                    );
                } else {
                    apply(
                        &mut snap,
                        [4.0, 5.0, 6.0, 5.0],
                        [0.54, 0.52, 0.56, 0.53],
                        [0.10; 4],
                    );
                }
            }
            BenchScenario::FlCurbHit => {
                snap.surface = [SurfaceType::Tarmac; 4];
                snap.surface_roughness = [0.15; 4];
                snap.throttle = 0.65;
                snap.brake = 0.18;
                snap.rpm_norm = 0.70;
                let pulse = (t_in_sc % 1.2) < 0.18;
                apply(
                    &mut snap,
                    [12.0, 4.0, 9.0, 3.0],
                    [
                        if pulse { 0.96 } else { 0.55 },
                        0.54,
                        if pulse { 0.72 } else { 0.52 },
                        0.48,
                    ],
                    [
                        if pulse { 0.95 } else { 0.08 },
                        0.08,
                        if pulse { 0.45 } else { 0.05 },
                        0.05,
                    ],
                );
            }
            BenchScenario::CleanGravel => {
                snap.surface = [SurfaceType::Gravel; 4];
                snap.surface_roughness = [0.75; 4];
                snap.ground_speed_kmh = 112.0;
                snap.throttle = 0.78;
                snap.rpm_norm = 0.72;
                apply(
                    &mut snap,
                    [3.0, 2.0, 5.0, 4.0],
                    [0.52, 0.50, 0.55, 0.53],
                    [0.10, 0.12, 0.09, 0.11],
                );
            }
        }
        snap
    }
}

fn default_bench_roughness(s: SurfaceType) -> f32 {
    match s {
        SurfaceType::Tarmac => 0.15,
        SurfaceType::Gravel => 0.78,
        SurfaceType::Snow => 0.12,
        SurfaceType::DirtGrass => 0.65,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepped_sine_hits_expected_hold_levels_and_bounds() {
        assert_eq!(eval_stepped_sine(0.0).mag_pct, 0.0);
        assert_eq!(eval_stepped_sine(60.0).mag_pct, 0.0);

        // Scan 60s at 10 ms resolution to verify all 5 hold levels appear in cycle 1 & cycle 2
        let mut seen_c1 = [false; 5];
        let mut seen_c2 = [false; 5];
        for ms in (0..60_000).step_by(10) {
            let e = eval_stepped_sine(ms as f64 / 1000.0);
            if e.is_hold {
                if let Some(idx) = PAUSE_LEVELS.iter().position(|&p| p as u8 == e.hold_pct) {
                    if e.cycle == 1 {
                        seen_c1[idx] = true;
                    } else {
                        seen_c2[idx] = true;
                    }
                }
            }
        }
        assert!(seen_c1.iter().all(|&x| x));
        assert!(seen_c2.iter().all(|&x| x));
    }
}
