//! Richard Burns Rally (NGP / RallySimFans) UDP Telemetry receiver, UDP relay, and parser.
//!
//! Struct layout matches `/Plugins/NGP/sdk/rbr.telemetry.data.TelemetryData.h` (`#pragma pack(push, 1)`),
//! verified at compile time to be **exactly 664 bytes**, and validated against live 720.5 Hz
//! RallySimFans NGP stage recordings (Limnis Plastiras / Clio Rally 3):
//!
//! Verified NGP physics sign conventions:
//! - UDP rate: **720.5 Hz** (`1` step per packet, `dt ≈ 1.388 ms`)
//! - `Car::velocities_` (`surge_, sway_, heave_` in m/s): true 3D ground velocity
//!   (`Car::speed_` is driven-wheel speedo and drops during lockups / rises during spin!)
//! - `Suspension::springDeflection_`: **larger = droop/extension** (`~0.302 m` full droop, `~0.23 m` ride, `~0.08 m` bumpstop)
//! - `Suspension::strutForce_`: **negative under ground compression** (`~-3500 N` ride, `-71,500 N` hard hit; `>= -50 N` = unloaded/airborne)
//! - `Suspension::springForce_`: positive under load (`~+3500 N` ride, `<= 50 N` at full droop)
//! - `Damper::pistonVelocity_`: **negative = compression**, positive = rebound (`-2.8..-4.5 m/s` on hard hits)
//! - `Tire::currentSegment_` (`0..=7`): 8 radial segments around the tire circumference (~16k ticks/stage)

use crate::snapshot::{GameId, SurfaceType, TelemetrySnapshot};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub const DEFAULT_RBR_PORT: u16 = 6776;
pub const NGP_PACKET_SIZE: usize = 664;

// --- Exact `#pragma pack(push, 1)` mirror of `rbr.telemetry.data.TelemetryData.h` ---

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawTireSegment {
    pub temperature: f32,
    pub wear: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawTire {
    pub pressure: f32,
    pub temperature: f32,
    pub carcass_temperature: f32,
    pub tread_temperature: f32,
    pub current_segment: u32,
    pub segments: [RawTireSegment; 8],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawBrakeDisk {
    pub layer_temperature: f32,
    pub temperature: f32,
    pub wear: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawWheel {
    pub brake_disk: RawBrakeDisk,
    pub tire: RawTire,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawDamper {
    pub damage: f32,
    pub piston_velocity: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawSuspension {
    pub spring_deflection: f32,
    pub rollbar_force: f32,
    pub spring_force: f32,
    pub damper_force: f32,
    pub strut_force: f32,
    pub helper_spring_is_active: i32,
    pub damper: RawDamper,
    pub wheel: RawWheel,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawEngine {
    pub rpm: f32,
    pub radiator_coolant_temperature: f32,
    pub engine_coolant_temperature: f32,
    pub engine_temperature: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawMotion {
    pub surge: f32,
    pub sway: f32,
    pub heave: f32,
    pub roll: f32,
    pub pitch: f32,
    pub yaw: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawCar {
    pub index: i32,
    pub speed: f32,
    pub position_x: f32,
    pub position_y: f32,
    pub position_z: f32,
    pub roll: f32,
    pub pitch: f32,
    pub yaw: f32,
    pub velocities: RawMotion,
    pub accelerations: RawMotion,
    pub engine: RawEngine,
    /// Order in NGP SDK: `[LF, RF, LB, RB]` == `[FL, FR, RL, RR]`.
    pub suspensions: [RawSuspension; 4],
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawControl {
    pub steering: f32,
    pub throttle: f32,
    pub brake: f32,
    pub handbrake: f32,
    pub clutch: f32,
    pub gear: i32,
    pub footbrake_pressure: f32,
    pub handbrake_pressure: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawStage {
    pub index: i32,
    pub progress: f32,
    pub race_time: f32,
    pub drive_line_location: f32,
    pub distance_to_end: f32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawTelemetryData {
    pub total_steps: u32,
    pub stage: RawStage,
    pub control: RawControl,
    pub car: RawCar,
}

const _: () = assert!(std::mem::size_of::<RawSuspension>() == 128);
const _: () = assert!(std::mem::size_of::<RawTelemetryData>() == NGP_PACKET_SIZE);

/// Decodes raw 664-byte little-endian NGP payload into [`RawTelemetryData`].
pub fn decode_raw_ngp(buf: &[u8]) -> Option<RawTelemetryData> {
    if buf.len() < NGP_PACKET_SIZE {
        return None;
    }
    // SAFETY: `RawTelemetryData` is `#[repr(C, packed)]` consisting strictly of primitive
    // `f32`/`i32`/`u32` fields with total size == 664 bytes; `read_unaligned` is valid on LE hosts.
    let raw = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const RawTelemetryData) };
    Some(raw)
}

#[derive(Debug, Clone, Copy)]
struct WheelEstimator {
    last_seg: Option<u32>,
    last_seg_change_time: f32,
    est_wheel_speed_mps: f32,
    smooth_slip_pct: f32,
    /// Auto-calibrated arc length per 1/8th tire revolution (meters). Default ~2.00 m / 8 = 0.25 m.
    seg_length_m: f32,
    /// Adaptive droop/bumpstop bounds for `springDeflection_` (larger = droop, smaller = compressed).
    droop_defl: f32,
    bump_defl: f32,
    /// Peak-hold decay for HUD/DSP impact visibility across 720 Hz -> 60 Hz UI sampling.
    impact_hold: f32,
    /// Previous raw damper piston velocity for 720 Hz high-frequency road-roughness jerk.
    prev_pv: f32,
    /// Exponential moving average of `|d(pv)/tick|` (Tarmac ~0.004, Gravel ~0.014, Snow ~0.003).
    pv_jerk_ema: f32,
}

impl Default for WheelEstimator {
    fn default() -> Self {
        Self {
            last_seg: None,
            last_seg_change_time: 0.0,
            est_wheel_speed_mps: 0.0,
            smooth_slip_pct: 0.0,
            seg_length_m: 0.25,
            droop_defl: 0.30,
            bump_defl: 0.08,
            impact_hold: 0.0,
            prev_pv: 0.0,
            pv_jerk_ema: 0.004,
        }
    }
}

/// Stateful NGP physics telemetry interpreter tracking 720 Hz wheel segment rotation rates,
/// auto-calibrated tire circumference, per-axle nominal corner load (for car-adaptive bottom-out),
/// per-corner roughness & auto surface detection, per-car redline RPM, and stage pause detection.
pub struct NgpTelemetryState {
    last_steps: Option<u32>,
    last_race_time: f32,
    /// Penalty-free monotonic simulation clock (seconds) derived strictly from 720.5 Hz `total_steps`
    /// so render-rate `stage.race_time` stepping, post-finish freezes, and +35s CFH/cut penalties
    /// never corrupt wheel-segment velocity timing.
    sim_time: f64,
    last_car_index: Option<i32>,
    peak_rpm: f32,
    /// Symmetric per-axle `[front, rear]` steady-state corner strut load in Newtons (1.0 G static +
    /// cruising aero). Shared across L/R on each axle so camber/cornering never introduces L/R bias.
    axle_nom_load: [f32; 2],
    axle_nom_inited: [bool; 2],
    wheels: [WheelEstimator; 4],
    /// `None` = automatic per-corner surface classification from 720 Hz damper jerk + tire telemetry.
    pub surface_override: Option<SurfaceType>,
    frame_counter: u64,
}

impl Default for NgpTelemetryState {
    fn default() -> Self {
        Self {
            last_steps: None,
            last_race_time: 0.0,
            sim_time: 0.0,
            last_car_index: None,
            peak_rpm: 7400.0,
            axle_nom_load: [3300.0; 2],
            axle_nom_inited: [false; 2],
            wheels: Default::default(),
            surface_override: None,
            frame_counter: 0,
        }
    }
}

impl NgpTelemetryState {
    pub fn reset_for_car(&mut self, car_index: i32) {
        self.last_car_index = Some(car_index);
        self.peak_rpm = 7400.0;
        self.axle_nom_load = [3300.0; 2];
        self.axle_nom_inited = [false; 2];
        self.wheels = Default::default();
        self.last_race_time = 0.0;
        self.sim_time = 0.0;
        self.last_steps = None;
    }

    pub fn update(&mut self, buf: &[u8]) -> Option<TelemetrySnapshot> {
        let raw = decode_raw_ngp(buf)?;
        self.frame_counter = self.frame_counter.wrapping_add(1);

        let total_steps = raw.total_steps;
        let race_time = raw.stage.race_time;
        let car_index = raw.car.index;

        if self.last_car_index != Some(car_index)
            || race_time + 0.5 < self.last_race_time
            || self.last_steps.is_some_and(|prev| total_steps < prev)
        {
            self.reset_for_car(car_index);
        }

        let prev_steps = self.last_steps;
        let paused = prev_steps.is_some_and(|prev| prev == total_steps);
        self.last_steps = Some(total_steps);

        let dsteps = prev_steps.map_or(1, |p| total_steps.saturating_sub(p));
        let dt = if paused {
            0.0
        } else {
            // `total_steps` advances cleanly at 720.5 Hz every physics tick, whereas `stage.race_time`
            // only steps at the graphics frame rate (~240-300 FPS, zero on ~60% of packets), freezes
            // past the finish line, and jumps +35s on CFH/cut penalties. Using `dsteps / 720.5`
            // directly prevents ~1.5x clock double-counting and phantom negative wheel slip.
            (dsteps as f32 / 720.5).clamp(0.0, 0.25)
        };
        if race_time > self.last_race_time {
            self.last_race_time = race_time;
        }
        if !paused {
            self.sim_time += dt as f64;
        }
        let sim_t = self.sim_time as f32;

        let steering = sanitize(raw.control.steering).clamp(-1.0, 1.0);
        let throttle = sanitize(raw.control.throttle).clamp(0.0, 1.0);
        let brake = sanitize(raw.control.brake).clamp(0.0, 1.0);
        let handbrake = sanitize(raw.control.handbrake).clamp(0.0, 1.0);

        // True 3D linear ground velocity in m/s from Car::velocities_ (independent of wheel spin/lockup & kph/mph!)
        let surge_mps = sanitize(raw.car.velocities.surge);
        let sway_mps = sanitize(raw.car.velocities.sway);
        let heave_mps = sanitize(raw.car.velocities.heave);
        let ground_speed_mps = (surge_mps * surge_mps + sway_mps * sway_mps + heave_mps * heave_mps).sqrt();
        let ground_speed_kmh = (ground_speed_mps * 3.6).min(360.0);

        // Adaptive per-car RPM normalization
        let rpm = sanitize(raw.car.engine.rpm).max(0.0);
        if rpm > self.peak_rpm && rpm < 14_000.0 {
            self.peak_rpm = rpm;
        }
        let rpm_norm = (rpm / self.peak_rpm.max(5000.0)).clamp(0.0, 1.0);

        // Lateral chassis drift ratio (sideways slip on gravel/tarmac powerslides)
        let drift_ratio = if ground_speed_mps > 4.0 {
            (sway_mps.abs() / ground_speed_mps).clamp(0.0, 1.0)
        } else {
            0.0
        };

        // Smooth decay constant for 720 Hz -> ~12 ms slip smoothing and ~40 ms impact hold
        let slip_alpha = if dt > 0.0 {
            1.0 - (-dt / 0.018).exp()
        } else {
            0.08
        };
        let imp_decay_bump = if dt > 0.0 { (-dt / 0.036).exp() } else { 0.96 };
        let imp_decay_heavy = if dt > 0.0 { (-dt / 0.072).exp() } else { 0.98 };

        let mut wheel_speed_kmh = [ground_speed_kmh; 4];
        let mut wheel_delta_kmh = [0.0f32; 4];
        let mut slip_pct = [0.0f32; 4];
        let mut susp_deflection_norm = [0.5f32; 4];
        let mut damper_vel = [0.0f32; 4];
        let mut impact_intensity = [0.0f32; 4];
        let mut wheel_airborne = [false; 4];
        let mut surface = [SurfaceType::Tarmac; 4];
        let mut surface_roughness = [0.0f32; 4];

        let raw_susps = raw.car.suspensions;

        // Chassis G-shock impact (NGP `accelerations_` is in G; normal hard driving p99.9 <= 2.7 G,
        // while real berm/tree/nose/roof impacts spike 12..1894 G even when struts don't bottom out).
        // Sign conventions verified against real telemetry:
        // - `surge < 0` = rearward decel -> FRONT impact
        // - `sway > 0`  = rightward accel -> LEFT-side impact (wall/berm pushes car right)
        let ax_g = sanitize(raw.car.accelerations.surge);
        let ay_g = sanitize(raw.car.accelerations.sway);
        let az_g = sanitize(raw.car.accelerations.heave);
        let total_g = (ax_g * ax_g + ay_g * ay_g + az_g * az_g).sqrt();
        let chassis_shock = if !paused && total_g > 5.5 {
            ((total_g - 5.5) / 20.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let corner_chassis_shock: [f32; 4] = if chassis_shock > 0.0 {
            let dir_den = total_g.max(1.0);
            let lat_ratio = (ay_g / dir_den).clamp(-1.0, 1.0);
            let long_ratio = (ax_g / dir_den).clamp(-1.0, 1.0);
            // Pure frontal hit (lat_ratio=0) keeps 1.0 on both grips; pure side swipe
            // (lat_ratio=+1 left / -1 right) pans strongly (1.0 vs 0.30) to the struck side.
            let left_w = if lat_ratio < 0.0 {
                (1.0 + 0.70 * lat_ratio).clamp(0.30, 1.0)
            } else {
                1.0
            };
            let right_w = if lat_ratio > 0.0 {
                (1.0 - 0.70 * lat_ratio).clamp(0.30, 1.0)
            } else {
                1.0
            };
            let front_w = if long_ratio > 0.0 {
                (1.0 - 0.35 * long_ratio).clamp(0.65, 1.0)
            } else {
                1.0
            };
            let rear_w = if long_ratio < 0.0 {
                (1.0 + 0.35 * long_ratio).clamp(0.65, 1.0)
            } else {
                1.0
            };
            [
                (chassis_shock * left_w * front_w).clamp(0.0, 1.0),
                (chassis_shock * right_w * front_w).clamp(0.0, 1.0),
                (chassis_shock * left_w * rear_w).clamp(0.0, 1.0),
                (chassis_shock * right_w * rear_w).clamp(0.0, 1.0),
            ]
        } else {
            [0.0; 4]
        };

        // Studded snow tires run ~259-280 kPa on ALL 4 corners (even vintage Group B 911 SC RS
        // fronts sit at 259 kPa while rears hit 309 kPa), whereas Tarmac/Gravel `min` across all 4
        // corners stays <= 222 kPa (even when rear-engine 911 rears warm up to 277 kPa on Tarmac).
        // 242 kPa sits dead-center in that 37 kPa gap.
        let min_tire_pressure = raw_susps
            .iter()
            .map(|s| sanitize(s.wheel.tire.pressure))
            .fold(f32::INFINITY, f32::min);
        let is_studded_snow_tires = min_tire_pressure.is_finite() && min_tire_pressure > 242_000.0;

        // Estimate symmetric per-axle `[front, rear]` steady-state corner load (static weight +
        // cruising aero downforce) so bottom-out & load normalization scale accurately across every
        // RBR car (1,416 N Trabant P 800 RS rear .. 4,580 N Impreza N14 front / WRC 1.6L aero rear).
        // Averaging L & R on each axle cancels lateral weight transfer & road camber, keeping L/R
        // haptic balance strictly symmetric.
        if !paused {
            let calm_pitch = ax_g.abs() < 0.20 && az_g.abs() < 0.30;
            let nom_alpha = if dt > 0.0 {
                1.0 - (-dt / 3.0).exp()
            } else {
                0.002
            };
            for axle in 0..2 {
                let c0 = axle * 2;
                let c1 = c0 + 1;
                let st0 = sanitize(raw_susps[c0].strut_force);
                let sp0 = sanitize(raw_susps[c0].spring_force);
                let pv0 = sanitize(raw_susps[c0].damper.piston_velocity);
                let st1 = sanitize(raw_susps[c1].strut_force);
                let sp1 = sanitize(raw_susps[c1].spring_force);
                let pv1 = sanitize(raw_susps[c1].damper.piston_velocity);
                let grounded0 = st0 < -50.0 && sp0 > 50.0;
                let grounded1 = st1 < -50.0 && sp1 > 50.0;
                if grounded0 && grounded1 {
                    let avg_load = 0.5 * ((-st0) + (-st1));
                    if (1_000.0..=7_500.0).contains(&avg_load) {
                        if !self.axle_nom_inited[axle] && pv0.abs() < 0.25 && pv1.abs() < 0.25 {
                            self.axle_nom_load[axle] = avg_load.clamp(1_200.0, 6_500.0);
                            self.axle_nom_inited[axle] = true;
                        } else if calm_pitch && pv0.abs() < 0.20 && pv1.abs() < 0.20 {
                            let next = self.axle_nom_load[axle]
                                + nom_alpha * (avg_load - self.axle_nom_load[axle]);
                            self.axle_nom_load[axle] = next.clamp(1_200.0, 6_500.0);
                        }
                    }
                }
            }
        }

        for i in 0..4 {
            let s = raw_susps[i];
            let w = &mut self.wheels[i];
            let nom_load = self.axle_nom_load[i / 2];

            let defl = sanitize(s.spring_deflection);
            let strut_f = sanitize(s.strut_force);
            let spring_f = sanitize(s.spring_force);
            let pist_v = sanitize(s.damper.piston_velocity);
            let cur_seg = s.wheel.tire.current_segment & 0x07;

            // Verified NGP sign convention:
            // - strutForce_ is NEGATIVE under ground compression (~ -3500 N at ride, -71k N hard hit)
            // - springForce_ is POSITIVE under compression (~ +3500 N at ride, <= 0 at full droop)
            let airborne = strut_f >= -50.0 || spring_f <= 50.0;
            wheel_airborne[i] = airborne;

            // springDeflection_: larger = droop (~0.302 m), smaller = full compression (~0.075 m)
            if defl > 0.01 && defl < 0.8 {
                if defl > w.droop_defl {
                    w.droop_defl = defl;
                }
                if defl < w.bump_defl {
                    w.bump_defl = defl;
                }
            }
            susp_deflection_norm[i] = if airborne {
                0.02
            } else {
                let span = (w.droop_defl - w.bump_defl).max(0.08);
                let comp_norm = ((w.droop_defl - defl) / span).clamp(0.0, 1.0);
                let load_norm = ((-strut_f).max(0.0) / (2.60 * nom_load)).clamp(0.0, 1.0);
                (0.70 * comp_norm + 0.30 * load_norm).clamp(0.06, 1.0)
            };

            // Verified NGP sign convention: NEGATIVE pistonVelocity_ = compression!
            // Dynamic per-axle bottom-out threshold (2.80 G onset .. 7.10 G full): validated across
            // all 102 RSF cars (1,416 N Trabant rear -> 3,965 N onset; 3,227 N median -> 9,036 N;
            // 4,580 N Impreza N4 / WRC aero -> 11,500-12,824 N) and all 22 local recordings.
            let comp_vel = (-pist_v).max(0.0);
            damper_vel[i] = (-pist_v).clamp(-12.0, 12.0);
            let vel_impact = ((comp_vel - 0.48) / 1.35).clamp(0.0, 1.0).powf(0.75);
            let bottom_onset = 2.80 * nom_load;
            let bottom_span = 4.30 * nom_load;
            let bottom_out = (((-strut_f) - bottom_onset) / bottom_span)
                .clamp(0.0, 1.0)
                .powf(0.80);
            let susp_impact = vel_impact.max(bottom_out);
            let inst_impact = susp_impact.max(corner_chassis_shock[i]).clamp(0.0, 1.0);
            w.impact_hold = if paused {
                w.impact_hold * 0.85
            } else {
                let decay = if w.impact_hold >= 0.70 {
                    imp_decay_heavy
                } else {
                    imp_decay_bump
                };
                (w.impact_hold * decay).max(inst_impact)
            };
            impact_intensity[i] = w.impact_hold;

            // 720 Hz per-corner road roughness from high-frequency damper jerk |d(pv)/tick|
            // Measured Kolvenjaret A/B: Tarmac p50=0.0043, Gravel p50=0.0164 (4x), Snow p50=0.0029
            let jerk = (pist_v - w.prev_pv).abs();
            w.prev_pv = pist_v;
            if !paused && !airborne && ground_speed_kmh > 20.0 {
                // Smooth over ~0.35 s so left/right shoulder drops react crisply without flickering
                let j_alpha = if dt > 0.0 { 1.0 - (-dt / 0.35).exp() } else { 0.004 };
                w.pv_jerk_ema += j_alpha * (jerk.min(0.12) - w.pv_jerk_ema);
            }
            surface_roughness[i] = ((w.pv_jerk_ema - 0.002) / 0.022).clamp(0.0, 1.0);

            // Auto surface classifier (validated across Fiesta Rally3, Clio Rally3, Group B 911 SC RS,
            // and F2 Kit Car across community & Warthog stages):
            // - Snow: narrow studded tires (>242 kPa on all 4 corners); icy ruts/snowbanks stay Snow
            //   while `surface_roughness` modulates the crunch intensity dynamically.
            // - Gravel: high 720 Hz damper jerk (3-4x tarmac)
            surface[i] = if let Some(forced) = self.surface_override {
                forced
            } else if is_studded_snow_tires {
                SurfaceType::Snow
            } else if w.pv_jerk_ema > 0.0090 {
                SurfaceType::Gravel
            } else {
                SurfaceType::Tarmac
            };

            // Per-wheel rotational speed estimation via 720 Hz Tire::currentSegment_ (0..=7)
            if !paused {
                match w.last_seg {
                    None => {
                        w.last_seg = Some(cur_seg);
                        w.last_seg_change_time = sim_t;
                        w.est_wheel_speed_mps = ground_speed_mps;
                    }
                    Some(prev_seg) => {
                        let step_fwd = (cur_seg + 8 - prev_seg) & 7;
                        let step_rev = (prev_seg + 8 - cur_seg) & 7;
                        let seg_steps = step_fwd.min(step_rev);

                        if seg_steps > 0 {
                            let seg_dt = (sim_t - w.last_seg_change_time).max(0.0012);
                            w.last_seg = Some(cur_seg);
                            w.last_seg_change_time = sim_t;

                            // Auto-calibrate tire segment arc length strictly during straight,
                            // low-G coasting so gravel power slip or inside/outside cornering
                            // never biases tire circumference.
                            let clean_rolling = !airborne
                                && strut_f < -500.0
                                && ground_speed_mps > 10.0
                                && steering.abs() < 0.10
                                && ax_g.abs() < 0.22
                                && ay_g.abs() < 0.22
                                && throttle < 0.15
                                && brake < 0.02
                                && handbrake < 0.02
                                && drift_ratio < 0.08
                                && seg_steps == 1;
                            if clean_rolling {
                                let measured_seg_len = ground_speed_mps * seg_dt;
                                if (0.20..=0.28).contains(&measured_seg_len) {
                                    w.seg_length_m += 0.02 * (measured_seg_len - w.seg_length_m);
                                }
                            }

                            let inst_mps =
                                ((seg_steps as f32) * w.seg_length_m / seg_dt).clamp(0.0, 110.0);
                            w.est_wheel_speed_mps += 0.32 * (inst_mps - w.est_wheel_speed_mps);
                        } else {
                            // No segment transition yet: if stalled longer than expected -> lockup decay!
                            let since_change = (sim_t - w.last_seg_change_time).max(0.0);
                            if ground_speed_mps > 2.0 {
                                let upper_bound_mps =
                                    (w.seg_length_m / since_change.max(0.004)).min(110.0);
                                if upper_bound_mps < w.est_wheel_speed_mps {
                                    w.est_wheel_speed_mps +=
                                        0.35 * (upper_bound_mps - w.est_wheel_speed_mps);
                                }
                            } else if dt > 0.0 {
                                w.est_wheel_speed_mps *= (-dt / 0.05).exp();
                            }
                        }
                    }
                }
            }

            let wspd_kmh = (w.est_wheel_speed_mps * 3.6).clamp(0.0, 400.0);
            wheel_speed_kmh[i] = wspd_kmh;
            let delta_kmh = wspd_kmh - ground_speed_kmh;
            wheel_delta_kmh[i] = delta_kmh;

            let raw_slip = if airborne || (ground_speed_kmh < 4.0 && throttle < 0.15) {
                0.0
            } else {
                let denom = ground_speed_kmh.max(10.0);
                let long_slip = ((delta_kmh / denom) * 100.0).clamp(-100.0, 100.0);
                let hb_lock = if i >= 2 && handbrake > 0.4 && ground_speed_kmh > 10.0 {
                    long_slip.min(-handbrake * 85.0)
                } else {
                    long_slip
                };
                if drift_ratio > 0.18 && hb_lock.abs() < drift_ratio * 65.0 {
                    let sign = if brake > 0.25 { -1.0 } else { 1.0 };
                    sign * (drift_ratio * 65.0)
                } else {
                    hb_lock
                }
            };

            w.smooth_slip_pct += slip_alpha * (raw_slip - w.smooth_slip_pct);
            slip_pct[i] = w.smooth_slip_pct.clamp(-100.0, 100.0);
        }

        // Left & right tires on the same axle share identical nominal circumference;
        // averaging keeps L/R wheel-speed calibration symmetric across corners.
        let front_seg = 0.5 * (self.wheels[0].seg_length_m + self.wheels[1].seg_length_m);
        self.wheels[0].seg_length_m = front_seg;
        self.wheels[1].seg_length_m = front_seg;
        let rear_seg = 0.5 * (self.wheels[2].seg_length_m + self.wheels[3].seg_length_m);
        self.wheels[2].seg_length_m = rear_seg;
        self.wheels[3].seg_length_m = rear_seg;

        Some(TelemetrySnapshot {
            game_id: GameId::RbrNgp,
            frame_counter: self.frame_counter,
            active: !paused,
            paused,
            ground_speed_kmh,
            wheel_speed_kmh,
            slip_pct,
            wheel_delta_kmh,
            susp_deflection_norm,
            damper_vel,
            impact_intensity,
            wheel_airborne,
            surface,
            surface_roughness,
            rpm_norm,
            throttle,
            brake,
        })
    }
}

#[inline]
fn sanitize(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Stateless helper wrapper for one-off packet decoding (used in unit tests / quick inspection).
pub fn parse_rbr_ngp_packet(
    buf: &[u8],
    state: &mut NgpTelemetryState,
) -> Option<TelemetrySnapshot> {
    state.update(buf)
}

/// Non-blocking / timeout UDP receiver for 720.5 Hz RBR NGP packets with built-in UDP Relay.
///
/// Drains all queued datagrams per poll so 720 Hz tire-segment transitions are processed
/// without kernel socket backlog while controller/UI threads pace cleanly at ~60 Hz.
pub struct RbrNgpReceiver {
    socket: UdpSocket,
    relay_targets: Vec<SocketAddr>,
    parser_state: NgpTelemetryState,
    last_packet_at: Option<Instant>,
    last_snapshot: TelemetrySnapshot,
    rx_buf: [u8; 2048],
}

impl RbrNgpReceiver {
    pub fn bind(port: u16, relay_targets: Vec<SocketAddr>) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", port))?;
        socket.set_read_timeout(Some(Duration::from_millis(12)))?;
        Ok(Self {
            socket,
            relay_targets,
            parser_state: NgpTelemetryState::default(),
            last_packet_at: None,
            last_snapshot: TelemetrySnapshot {
                game_id: GameId::RbrNgp,
                ..Default::default()
            },
            rx_buf: [0u8; 2048],
        })
    }

    pub fn set_relay_targets(&mut self, targets: Vec<SocketAddr>) {
        self.relay_targets = targets;
    }

    pub fn set_stage_surface(&mut self, surface: Option<SurfaceType>) {
        self.parser_state.surface_override = surface;
    }

    /// Waits briefly for the first packet, then drains all currently buffered 720 Hz packets
    /// in non-blocking mode. Returns `(latest_snapshot, all_raw_packets_received)`.
    pub fn poll_batch(&mut self) -> (TelemetrySnapshot, Vec<Vec<u8>>) {
        let mut received = Vec::new();
        let mut batch_peak_impact = [0.0f32; 4];

        // First read uses short timeout (~12 ms) so idle CPU stays low
        match self.socket.recv_from(&mut self.rx_buf) {
            Ok((n, _)) => {
                self.ingest_datagram(n, &mut received, &mut batch_peak_impact);
                // Drain any remaining buffered 720 Hz packets without blocking
                let _ = self.socket.set_nonblocking(true);
                for _ in 0..64 {
                    match self.socket.recv_from(&mut self.rx_buf) {
                        Ok((m, _)) => {
                            self.ingest_datagram(m, &mut received, &mut batch_peak_impact)
                        }
                        Err(_) => break,
                    }
                }
                let _ = self.socket.set_nonblocking(false);
                let _ = self.socket.set_read_timeout(Some(Duration::from_millis(12)));
                // Preserve peak impact across drained packets so brief spikes never get attenuated
                for i in 0..4 {
                    self.last_snapshot.impact_intensity[i] =
                        self.last_snapshot.impact_intensity[i].max(batch_peak_impact[i]);
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                if self
                    .last_packet_at
                    .is_some_and(|t| t.elapsed() > Duration::from_millis(150))
                {
                    self.last_snapshot.active = false;
                    self.last_snapshot.paused = true;
                }
            }
            Err(_) => {}
        }

        (self.last_snapshot, received)
    }

    /// Convenience single-packet poll wrapper (returns latest packet if any arrived).
    pub fn poll(&mut self) -> (TelemetrySnapshot, Option<Vec<u8>>) {
        let (snap, mut batch) = self.poll_batch();
        (snap, batch.pop())
    }

    fn ingest_datagram(
        &mut self,
        n: usize,
        out: &mut Vec<Vec<u8>>,
        batch_peak_impact: &mut [f32; 4],
    ) {
        let raw = &self.rx_buf[..n];
        for target in &self.relay_targets {
            let _ = self.socket.send_to(raw, target);
        }
        if let Some(snap) = self.parser_state.update(raw) {
            for i in 0..4 {
                batch_peak_impact[i] = batch_peak_impact[i].max(snap.impact_intensity[i]);
            }
            self.last_packet_at = Some(Instant::now());
            self.last_snapshot = snap;
            out.push(raw.to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    fn zero_raw_packet() -> RawTelemetryData {
        // SAFETY: All-zero bit pattern is valid for packed f32/i32/u32 structs.
        unsafe { std::mem::zeroed() }
    }

    fn to_bytes(raw: &RawTelemetryData) -> [u8; NGP_PACKET_SIZE] {
        // SAFETY: Exact 664-byte packed struct with no padding.
        unsafe { std::mem::transmute_copy(raw) }
    }

    #[test]
    fn ngp_struct_offsets_match_sdk_header_exactly() {
        assert_eq!(std::mem::size_of::<RawTelemetryData>(), 664);
        assert_eq!(offset_of!(RawTelemetryData, total_steps), 0);
        assert_eq!(
            offset_of!(RawTelemetryData, stage) + offset_of!(RawStage, race_time),
            12
        );
        assert_eq!(
            offset_of!(RawTelemetryData, control) + offset_of!(RawControl, throttle),
            28
        );
        assert_eq!(
            offset_of!(RawTelemetryData, control) + offset_of!(RawControl, brake),
            32
        );
        assert_eq!(
            offset_of!(RawTelemetryData, car) + offset_of!(RawCar, speed),
            60
        );
        assert_eq!(
            offset_of!(RawTelemetryData, car) + offset_of!(RawCar, velocities),
            88
        );
        assert_eq!(
            offset_of!(RawTelemetryData, car) + offset_of!(RawCar, engine),
            136
        );
        assert_eq!(
            offset_of!(RawTelemetryData, car) + offset_of!(RawCar, suspensions),
            152
        );
        assert_eq!(offset_of!(RawSuspension, strut_force), 16);
        assert_eq!(
            offset_of!(RawSuspension, damper) + offset_of!(RawDamper, piston_velocity),
            28
        );
        assert_eq!(
            offset_of!(RawSuspension, wheel)
                + offset_of!(RawWheel, tire)
                + offset_of!(RawTire, current_segment),
            60
        );
    }

    #[test]
    fn detects_front_lockup_and_rear_wheelspin_at_720hz() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        raw.car.velocities.surge = 25.0; // 90 km/h (0.25m seg -> 10 ms/seg)
        raw.control.brake = 0.7;
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0; // grounded (negative in NGP!)
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }

        let mut last = TelemetrySnapshot::default();
        // Simulate 250 ms at 720 Hz (~1.388 ms ticks):
        // FL locked (seg stays 0), FR rolling (~1 seg / 7 ticks), RL spinning 2x (~1 seg / 3.5 ticks)
        for tick in 0..180u32 {
            raw.total_steps = tick + 1;
            raw.stage.race_time = tick as f32 / 720.0;
            raw.car.suspensions[0].wheel.tire.current_segment = 0; // FL locked
            raw.car.suspensions[1].wheel.tire.current_segment = (tick / 7) & 7; // FR normal
            raw.car.suspensions[2].wheel.tire.current_segment = ((tick * 2) / 7) & 7; // RL spin 2x
            raw.car.suspensions[3].wheel.tire.current_segment = (tick / 7) & 7;
            last = st.update(&to_bytes(&raw)).unwrap();
        }

        assert!(
            last.slip_pct[0] < -45.0,
            "FL lockup expected <-45%, got {}",
            last.slip_pct[0]
        );
        assert!(
            last.slip_pct[1].abs() < 15.0,
            "FR normal rolling expected near 0%, got {}",
            last.slip_pct[1]
        );
        assert!(
            last.slip_pct[2] > 45.0,
            "RL wheelspin expected >+45%, got {}",
            last.slip_pct[2]
        );
    }

    #[test]
    fn post_finish_frozen_race_time_does_not_spike_wheelspin() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        raw.car.velocities.surge = 20.0; // 72 km/h rolling past finish line
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0;
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }

        let mut last = TelemetrySnapshot::default();
        for tick in 0..200u32 {
            raw.total_steps = tick + 1;
            // After tick 50, stage.race_time freezes at finish line while total_steps keeps ticking!
            raw.stage.race_time = (tick.min(50) as f32) / 720.5;
            for i in 0..4 {
                raw.car.suspensions[i].wheel.tire.current_segment = (tick / 9) & 7;
            }
            last = st.update(&to_bytes(&raw)).unwrap();
        }
        assert!(
            last.slip_pct.iter().all(|s| s.abs() < 20.0),
            "post-finish frozen race_time should not fake wheelspin, got {:?}",
            last.slip_pct
        );
    }

    #[test]
    fn detects_airborne_droop_and_negative_pv_compression_impact() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.total_steps = 10;
        raw.stage.race_time = 1.0;
        raw.car.velocities.surge = 25.0;

        // FL airborne (droop: strut >= 0, spring <= 0, defl = 0.302)
        raw.car.suspensions[0].strut_force = 265.0;
        raw.car.suspensions[0].spring_force = -290.0;
        raw.car.suspensions[0].spring_deflection = 0.302;

        // LB hard compression hit (negative strut & negative piston_velocity!)
        raw.car.suspensions[2].strut_force = -25000.0;
        raw.car.suspensions[2].spring_force = 8500.0;
        raw.car.suspensions[2].spring_deflection = 0.086;
        raw.car.suspensions[2].damper.piston_velocity = -2.85;

        let snap = st.update(&to_bytes(&raw)).unwrap();
        assert!(snap.wheel_airborne[0], "FL droop should be airborne");
        assert!(!snap.wheel_airborne[2], "LB compressed hit must be grounded");
        assert!(
            snap.susp_deflection_norm[2] > 0.85,
            "LB compression expected >0.85, got {}",
            snap.susp_deflection_norm[2]
        );
        assert!(
            snap.impact_intensity[2] > 0.90,
            "LB negative pv=-2.85 should produce high impact, got {}",
            snap.impact_intensity[2]
        );
    }

    #[test]
    fn udp_relay_forwards_raw_datagram_on_loopback() {
        let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
        sink.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let sink_addr = sink.local_addr().unwrap();

        let mut rx = RbrNgpReceiver::bind(0, vec![sink_addr]).unwrap();
        let rx_addr = rx.socket.local_addr().unwrap();

        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut raw = zero_raw_packet();
        raw.total_steps = 42;
        raw.control.throttle = 0.75;
        let pkt = to_bytes(&raw);
        tx.send_to(&pkt, rx_addr).unwrap();

        let (snap, forwarded) = rx.poll();
        assert!(forwarded.is_some());
        assert!((snap.throttle - 0.75).abs() < 1e-4);

        let mut relayed = [0u8; 1024];
        let (n, _) = sink.recv_from(&mut relayed).unwrap();
        assert_eq!(n, NGP_PACKET_SIZE);
        assert_eq!(&relayed[0..4], &42u32.to_le_bytes());
    }

    #[test]
    fn frame_rate_stepped_race_time_does_not_create_phantom_lockup() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        raw.car.velocities.surge = 25.0; // 90 km/h (0.25m seg -> 10.0 ms/seg -> 7.205 ticks/seg)
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0;
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }

        let mut last = TelemetrySnapshot::default();
        // Simulate real RBR NGP telemetry: total_steps advances at 720.5 Hz while
        // stage.race_time only updates every 3rd physics tick (~240 FPS render rate).
        for tick in 0..360u32 {
            raw.total_steps = tick + 1;
            raw.stage.race_time = ((tick / 3) * 3) as f32 / 720.5;
            let seg = ((tick as f32 / 7.205) as u32) & 7;
            for i in 0..4 {
                raw.car.suspensions[i].wheel.tire.current_segment = seg;
            }
            last = st.update(&to_bytes(&raw)).unwrap();
        }
        assert!(
            last.slip_pct.iter().all(|s| s.abs() < 6.0),
            "render-rate stepped race_time must not double-count sim_time into phantom lockup, got {:?}",
            last.slip_pct
        );
    }

    #[test]
    fn dynamic_bottom_out_scales_to_light_and_heavy_cars() {
        // 1. Light car rear corner (e.g. Trabant P 800 RS GrpA: ~1,416 N static rear)
        let mut light = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        raw.car.velocities.surge = 25.0;
        for i in 0..4 {
            let load = if i < 2 { 2410.0 } else { 1416.0 };
            raw.car.suspensions[i].strut_force = -load;
            raw.car.suspensions[i].spring_force = load;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }
        for tick in 1..=20u32 {
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 / 720.5;
            light.update(&to_bytes(&raw)).unwrap();
        }
        // Hit a 6,500 N (4.59 G!) rear bump — invisible to old 8,800 N, must trigger cleanly now
        raw.total_steps = 21;
        raw.car.suspensions[2].strut_force = -6500.0;
        raw.car.suspensions[2].spring_force = 5500.0;
        let snap_light = light.update(&to_bytes(&raw)).unwrap();
        assert!(
            snap_light.impact_intensity[2] > 0.40,
            "light car 4.6 G rear bottom-out expected >0.40, got {}",
            snap_light.impact_intensity[2]
        );

        // 2. Heavy / high-aero car (e.g. Subaru Impreza N14 front / WRC 1.6L aero rear: ~4,500 N)
        let mut heavy = NgpTelemetryState::default();
        let mut raw_h = zero_raw_packet();
        raw_h.car.index = 6;
        raw_h.car.velocities.surge = 45.0;
        for i in 0..4 {
            let load = 4500.0;
            raw_h.car.suspensions[i].strut_force = -load;
            raw_h.car.suspensions[i].spring_force = load;
            raw_h.car.suspensions[i].spring_deflection = 0.24;
        }
        for tick in 1..=20u32 {
            raw_h.total_steps = tick;
            raw_h.stage.race_time = tick as f32 / 720.5;
            heavy.update(&to_bytes(&raw_h)).unwrap();
        }
        // Routine 9,500 N (2.11 G) compression must NOT false-trigger bottom-out
        raw_h.total_steps = 21;
        raw_h.car.suspensions[0].strut_force = -9500.0;
        raw_h.car.suspensions[0].spring_force = 8500.0;
        let snap_heavy_mild = heavy.update(&to_bytes(&raw_h)).unwrap();
        assert!(
            snap_heavy_mild.impact_intensity[0] < 0.01,
            "heavy/aero car routine 2.1 G compression should not trigger bottom-out, got {}",
            snap_heavy_mild.impact_intensity[0]
        );
        // True 22,000 N (4.89 G) slam must trigger strongly
        raw_h.total_steps = 22;
        raw_h.car.suspensions[0].strut_force = -22000.0;
        raw_h.car.suspensions[0].spring_force = 15000.0;
        let snap_heavy_hard = heavy.update(&to_bytes(&raw_h)).unwrap();
        assert!(
            snap_heavy_hard.impact_intensity[0] > 0.50,
            "heavy/aero car 4.9 G slam expected >0.50, got {}",
            snap_heavy_hard.impact_intensity[0]
        );
    }

    #[test]
    fn auto_surface_classifier_validates_against_local_recordings_if_present() {
        use crate::recorder::SimRecReader;
        let cases = [
            (
                "recordings/rbr_stage341_car6_20261128_002254.simrec",
                Some(SurfaceType::Tarmac),
            ),
            (
                "recordings/rbr_stage339_car6_20261128_001549.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage538_car6_20261128_000806.simrec",
                Some(SurfaceType::Snow),
            ),
            (
                "recordings/rbr_stage541_car6_20261127_235108.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage34_car6_20261128_004543.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage234_car6_20261128_010019.simrec",
                Some(SurfaceType::Tarmac),
            ),
            (
                "recordings/rbr_stage259_car6_20261128_011208.simrec",
                Some(SurfaceType::Snow),
            ),
            (
                "recordings/rbr_stage33_car6_20261128_011805.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage34_car6_20261128_013128.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage259_car6_20261128_015013.simrec",
                Some(SurfaceType::Snow),
            ),
            (
                "recordings/rbr_stage234_car6_20261128_020330.simrec",
                Some(SurfaceType::Tarmac),
            ),
            (
                "recordings/rbr_stage437_car6_20261128_024515.simrec",
                Some(SurfaceType::Snow),
            ),
            // Mixed ~50/50 Tarmac+BlackIce+SnowOnGravel on Tarmac Dry/Wet tires
            ("recordings/rbr_stage565_car6_20261128_025400.simrec", None),
            ("recordings/rbr_stage565_car6_20261128_025854.simrec", None),
            (
                "recordings/rbr_stage534_car6_1795831785.simrec",
                Some(SurfaceType::Gravel),
            ),
            // Inland Road 2022 & Hokkara Gravel (Clio 16S Williams, 911 SC RS, Citroen C3 WRC 2017)
            (
                "recordings/rbr_stage547_car6_1795877927.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage431_car6_1795878113.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage547_car6_1795878282.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage431_car6_1795878493.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage547_car6_1795878689.simrec",
                Some(SurfaceType::Gravel),
            ),
            (
                "recordings/rbr_stage431_car6_1795878867.simrec",
                Some(SurfaceType::Gravel),
            ),
        ];
        for (rel, expected) in cases {
            let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(rel);
            if !p.exists() {
                continue;
            }
            let frames = SimRecReader::open(&p).unwrap().read_all().unwrap();
            let mut st = NgpTelemetryState::default();
            let mut counts = [0usize; 4];
            let mut bottom_out_hits = 0usize;
            for f in &frames {
                if let Some(s) = st.update(&f.payload) {
                    assert!(s.ground_speed_kmh.is_finite());
                    assert!(s.slip_pct.iter().all(|v| v.is_finite()));
                    assert!(s.impact_intensity.iter().all(|v| v.is_finite()));
                    if s.ground_speed_kmh > 35.0 && !s.is_all_airborne() {
                        let idx = match s.dominant_surface() {
                            SurfaceType::Tarmac => 0,
                            SurfaceType::Gravel => 1,
                            SurfaceType::Snow => 2,
                            SurfaceType::DirtGrass => 3,
                        };
                        counts[idx] += 1;
                    }
                    if s.impact_intensity.iter().any(|&v| v >= 0.80) {
                        bottom_out_hits += 1;
                    }
                }
            }
            let total: usize = counts.iter().sum();
            let dom_idx = counts
                .iter()
                .enumerate()
                .max_by_key(|&(_, c)| *c)
                .map(|(i, _)| i)
                .unwrap();
            let got = [
                SurfaceType::Tarmac,
                SurfaceType::Gravel,
                SurfaceType::Snow,
                SurfaceType::DirtGrass,
            ][dom_idx];
            let acc = (counts[dom_idx] as f32 / total.max(1) as f32) * 100.0;
            println!(
                "[REAL DATA] {rel} -> classified={got:?} ({acc:.1}% of {total} moving frames, counts={counts:?}, heavy_hits={bottom_out_hits})"
            );
            if let Some(exp) = expected {
                assert_eq!(got, exp, "misclassified {rel}");
            }
        }
    }
}
