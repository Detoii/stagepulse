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

use crate::games::rbr_mem::RbrMemSample;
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
    /// Auto-calibrated effective rolling radius (meters) for continuous `wheel + 0xEA0` omega.
    wheel_radius_m: f32,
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
            wheel_radius_m: 0.315,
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
    /// Online 2-anchor bicycle-model inverse steering gain `inv_K(v) = (vx * |steer|) / |vyaw_rad|`
    /// learned during calm grounded turns (adapts across 2.3x RSF `MaxSteeringLock` + surface grip).
    inv_k_lo: f32,
    v2_lo: f32,
    cal_lo_s: f32,
    inv_k_hi: f32,
    v2_hi: f32,
    cal_hi_s: f32,
    prev_steer: f32,
    ayaw_ema: f32,
    /// Online self-calibrating baseline steering-column stiffness `|FFB_Nm| / |steer|` learned
    /// during calm grounded turns when `StagePulsePlugin.dll` (or memory tap) is active.
    ffb_stiff_ref: f32,
    ffb_cal_s: f32,
    ffb_torque_ema: f32,
    /// Previous raw FFB torque sample and monotonic sim time for lateral rut/snowbank kicks.
    prev_ffb_torque_nm: f32,
    prev_ffb_sim_t: f32,
    has_prev_ffb: bool,
    front_understeer_ema: f32,
    rear_oversteer_ema: f32,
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
            inv_k_lo: 11.0,
            v2_lo: 210.0,
            cal_lo_s: 0.0,
            inv_k_hi: 18.0,
            v2_hi: 850.0,
            cal_hi_s: 0.0,
            prev_steer: 0.0,
            ayaw_ema: 0.0,
            ffb_stiff_ref: 320.0,
            ffb_cal_s: 0.0,
            ffb_torque_ema: 0.0,
            prev_ffb_torque_nm: 0.0,
            prev_ffb_sim_t: 0.0,
            has_prev_ffb: false,
            front_understeer_ema: 0.0,
            rear_oversteer_ema: 0.0,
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
        self.inv_k_lo = 11.0;
        self.v2_lo = 210.0;
        self.cal_lo_s = 0.0;
        self.inv_k_hi = 18.0;
        self.v2_hi = 850.0;
        self.cal_hi_s = 0.0;
        self.prev_steer = 0.0;
        self.ayaw_ema = 0.0;
        self.ffb_stiff_ref = 320.0;
        self.ffb_cal_s = 0.0;
        self.ffb_torque_ema = 0.0;
        self.prev_ffb_torque_nm = 0.0;
        self.prev_ffb_sim_t = 0.0;
        self.has_prev_ffb = false;
        self.front_understeer_ema = 0.0;
        self.rear_oversteer_ema = 0.0;
        self.wheels = Default::default();
        self.last_race_time = 0.0;
        self.sim_time = 0.0;
        self.last_steps = None;
    }

    pub fn update(&mut self, buf: &[u8]) -> Option<TelemetrySnapshot> {
        self.update_with_mem(buf, None)
    }

    /// Updates state from a 664-byte RBR NGP UDP datagram, optionally fused with a live
    /// `StagePulsePlugin.dll` / memory-tap [`RbrMemSample`] for zero-quantization 4-wheel
    /// `omega` (`~55–63 ms` faster lockup detection) and raw FFB stiffness-drop early front
    /// understeer (`~160–240 ms` earlier washout warning on low-grip surfaces).
    pub fn update_with_mem(
        &mut self,
        buf: &[u8],
        mem: Option<&RbrMemSample>,
    ) -> Option<TelemetrySnapshot> {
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
        let ground_speed_mps =
            (surge_mps * surge_mps + sway_mps * sway_mps + heave_mps * heave_mps).sqrt();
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

        // Smooth decay constant for 720 Hz: continuous `omega` needs only ~5 ms filtering,
        // whereas pure-UDP 8-segment quantization uses ~18 ms to suppress step sawtooth.
        let slip_alpha = if dt > 0.0 {
            let tau = if mem.is_some() { 0.005 } else { 0.018 };
            1.0 - (-dt / tau).exp()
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
        // Dedicated log-scaled chassis collision severity (`[left, right]`):
        // 6G onset -> 25G scrape (~0.47) -> 150G wall (~0.78) -> 600G+ rock/tree slam (1.00).
        let crash_sev = if !paused && total_g > 6.0 {
            ((total_g - 5.0).ln() / 600.0_f32.ln()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (corner_chassis_shock, chassis_crash): ([f32; 4], [f32; 2]) = if chassis_shock > 0.0 {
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
            (
                [
                    (chassis_shock * left_w * front_w).clamp(0.0, 1.0),
                    (chassis_shock * right_w * front_w).clamp(0.0, 1.0),
                    (chassis_shock * left_w * rear_w).clamp(0.0, 1.0),
                    (chassis_shock * right_w * rear_w).clamp(0.0, 1.0),
                ],
                [
                    (crash_sev * left_w).clamp(0.0, 1.0),
                    (crash_sev * right_w).clamp(0.0, 1.0),
                ],
            )
        } else {
            ([0.0; 4], [0.0; 2])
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

        let mut front_ffb_kick = [0.0f32; 4];

        // Online self-calibrating bicycle model for front-understeer vs. rear-oversteer separation.
        // Verified NGP signs (`docs/rbr_ffb_and_lateral_dynamics.md`):
        // - `steering > 0` = right turn (already post-Curvature and post-Speed-Fade)
        // - `velocities.yaw` (deg/s) & `accelerations.yaw` (deg/s^2) are NEGATIVE on right turns
        // - `accelerations.sway` (G) is POSITIVE on right turns
        // - `ffb_torque_nm` (`car + 0xAEC`) is NEGATIVE on right turns / RIGHT-side kicks,
        //   POSITIVE on left turns / LEFT-side kicks.
        let vyaw_deg = sanitize(raw.car.velocities.yaw);
        let ayaw_deg_s2 = sanitize(raw.car.accelerations.yaw);
        if !paused && dt > 0.0 {
            let a_ayaw = 1.0 - (-dt / 0.025).exp();
            self.ayaw_ema += a_ayaw * (ayaw_deg_s2 - self.ayaw_ema);
            let steer_rate = (steering - self.prev_steer).abs() / dt.max(0.001);
            self.prev_steer = steering;

            let all_grounded = raw_susps
                .iter()
                .all(|s| sanitize(s.strut_force) < -500.0 && sanitize(s.spring_force) > 50.0);
            let front_grounded = sanitize(raw_susps[0].strut_force) < -500.0
                && sanitize(raw_susps[1].strut_force) < -500.0;
            let rear_grounded = sanitize(raw_susps[2].strut_force) < -500.0
                || sanitize(raw_susps[3].strut_force) < -500.0;

            // Lateral steering-rack / rut / snowbank kick detection from `d(ffb_torque_nm)/dt`.
            // Fires on sharp lateral front-hub impulses (45k-360k Nm/s) that vertical dampers miss,
            // while gating out normal cornering (p99 <= 16.3k Nm/s) and rapid stick flicks.
            if let Some(m) = mem {
                let ffb_nm = sanitize(m.ffb_torque_nm);
                if self.has_prev_ffb {
                    let dffb = ffb_nm - self.prev_ffb_torque_nm;
                    if dffb.abs() > 1e-4 {
                        let ffb_dt = (sim_t - self.prev_ffb_sim_t).clamp(0.0012, 0.05);
                        let ffb_rate = dffb.abs() / ffb_dt;
                        if front_grounded && ground_speed_kmh > 15.0 && steer_rate < 2.2 {
                            let rate_norm = ((ffb_rate - 18_000.0) / 55_000.0).clamp(0.0, 1.0);
                            let delta_norm = ((dffb.abs() - 20.0) / 45.0).clamp(0.0, 1.0);
                            let kick = (rate_norm * delta_norm).powf(0.70) * 0.72;
                            if kick > 0.01 {
                                // Verified sign: dffb > 0 = rightward steering kick (LEFT front tire struck)
                                if dffb > 0.0 {
                                    front_ffb_kick[0] = kick;
                                    front_ffb_kick[1] = kick * 0.35;
                                } else {
                                    front_ffb_kick[0] = kick * 0.35;
                                    front_ffb_kick[1] = kick;
                                }
                            }
                        }
                        self.prev_ffb_torque_nm = ffb_nm;
                        self.prev_ffb_sim_t = sim_t;
                    }
                } else {
                    self.prev_ffb_torque_nm = ffb_nm;
                    self.prev_ffb_sim_t = sim_t;
                    self.has_prev_ffb = true;
                }
            } else {
                self.has_prev_ffb = false;
            }

            let beta_deg = sway_mps.abs().atan2(surge_mps.max(1.0)).to_degrees();
            let turn_dir = if steering >= 0.0 { -1.0 } else { 1.0 };
            let vyaw_act_aligned = vyaw_deg * turn_dir;
            let vyaw_rad_aligned = vyaw_act_aligned.to_radians();
            let ayaw_aligned = self.ayaw_ema * turn_dir;

            // Calibrate 2-anchor inverse steering gain `inv_K(v) = (vx * |steer|) / |vyaw_rad|`
            // strictly during calm, grounded, low-G steady turns so it adapts automatically across
            // the 2.3x RSF `MaxSteeringLock` spread and surface cornering stiffness.
            if all_grounded
                && surge_mps > 8.0
                && steering.abs() > 0.10
                && steering.abs() < 0.55
                && steer_rate < 1.2
                && beta_deg < 3.5
                && brake < 0.08
                && handbrake < 0.05
                && ay_g.abs() > 0.15
                && ay_g.abs() < 0.65
                && vyaw_rad_aligned > 0.08
                && self.ayaw_ema.abs() < 40.0
            {
                let inv_k_meas = (surge_mps * steering.abs()) / vyaw_rad_aligned;
                if (3.0..=45.0).contains(&inv_k_meas) {
                    let v2 = surge_mps * surge_mps;
                    if (35.0..70.0).contains(&ground_speed_kmh) {
                        let tau = if self.cal_lo_s < 0.8 { 0.35 } else { 4.0 };
                        let alpha = 1.0 - (-dt / tau).exp();
                        self.inv_k_lo += alpha * (inv_k_meas - self.inv_k_lo);
                        self.v2_lo += alpha * (v2 - self.v2_lo);
                        self.cal_lo_s = (self.cal_lo_s + dt).min(60.0);
                    } else if (75.0..145.0).contains(&ground_speed_kmh) {
                        let tau = if self.cal_hi_s < 0.8 { 0.35 } else { 4.0 };
                        let alpha = 1.0 - (-dt / tau).exp();
                        self.inv_k_hi += alpha * (inv_k_meas - self.inv_k_hi);
                        self.v2_hi += alpha * (v2 - self.v2_hi);
                        self.cal_hi_s = (self.cal_hi_s + dt).min(60.0);
                    }
                }
            }

            let v2 = surge_mps * surge_mps;
            let inv_k_now = if self.cal_lo_s >= 0.10
                && self.cal_hi_s >= 0.10
                && (self.v2_hi - self.v2_lo) > 150.0
            {
                let slope =
                    ((self.inv_k_hi - self.inv_k_lo) / (self.v2_hi - self.v2_lo)).clamp(0.0, 0.030);
                (self.inv_k_lo + slope * (v2 - self.v2_lo)).max(4.0)
            } else if self.cal_lo_s >= 0.10 {
                (self.inv_k_lo + 0.011 * (v2 - self.v2_lo)).max(4.0)
            } else if self.cal_hi_s >= 0.10 {
                (self.inv_k_hi + 0.011 * (v2 - self.v2_hi)).max(4.0)
            } else {
                10.0 + 0.012 * v2
            };

            let vyaw_exp_deg = (surge_mps * steering.abs() / inv_k_now).to_degrees();
            let yaw_def_deg = vyaw_exp_deg - vyaw_act_aligned;
            let is_countersteer = steering.abs() > 0.15 && vyaw_act_aligned < -8.0;

            // True front understeer: yaw lags steering demand AND yaw acceleration in the steered
            // direction has stalled (`ayaw_aligned < 45 deg/s^2`), suppressing rapid stick flicks.
            let us_raw = if front_grounded
                && ground_speed_kmh > 35.0
                && surge_mps > 8.0
                && steering.abs() > 0.22
                && vyaw_exp_deg > 16.0
                && yaw_def_deg > 7.0
                && !is_countersteer
                && beta_deg < 10.0
                && ayaw_aligned < 45.0
            {
                let stall = ((45.0 - ayaw_aligned) / 35.0).clamp(0.0, 1.0);
                let def_ratio =
                    ((yaw_def_deg / vyaw_exp_deg.max(15.0) - 0.22) / 0.55).clamp(0.0, 1.0);
                stall * def_ratio
            } else {
                0.0
            };

            // Optional raw steering-column torque (`car + 0xAEC`) stiffness-drop fusion:
            // On front tire saturation, self-aligning torque `|FFB| / |steer|` collapses by 55-70%
            // 160-240 ms before chassis yaw deficit fully develops (especially on snow/black ice).
            let ffb_us_raw = if let Some(m) = mem {
                let abs_ffb = sanitize(m.ffb_torque_nm).abs();
                let a_ffb = 1.0 - (-dt / 0.016).exp();
                self.ffb_torque_ema += a_ffb * (abs_ffb - self.ffb_torque_ema);

                if all_grounded
                    && surge_mps > 8.0
                    && steering.abs() > 0.12
                    && steering.abs() < 0.48
                    && steer_rate < 1.2
                    && beta_deg < 3.5
                    && brake < 0.08
                    && handbrake < 0.05
                    && ay_g.abs() > 0.20
                    && ay_g.abs() < 0.75
                    && vyaw_rad_aligned > 0.08
                    && self.ayaw_ema.abs() < 40.0
                {
                    let stiff_meas = abs_ffb / steering.abs();
                    if (60.0..=1200.0).contains(&stiff_meas) {
                        let tau = if self.ffb_cal_s < 0.8 { 0.30 } else { 4.0 };
                        let alpha = 1.0 - (-dt / tau).exp();
                        self.ffb_stiff_ref += alpha * (stiff_meas - self.ffb_stiff_ref);
                        self.ffb_cal_s = (self.ffb_cal_s + dt).min(60.0);
                    }
                }

                if self.ffb_cal_s >= 0.20
                    && front_grounded
                    && ground_speed_kmh > 30.0
                    && surge_mps > 7.5
                    && steering.abs() > 0.22
                    && !is_countersteer
                    && beta_deg < 10.0
                    && steer_rate < 2.2
                    && ayaw_aligned < 75.0
                {
                    let ratio =
                        (self.ffb_torque_ema / steering.abs()) / self.ffb_stiff_ref.max(60.0);
                    ((0.66 - ratio) / 0.40).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            let us_combined = us_raw.max(ffb_us_raw);

            // Rear oversteer / tail-out slide from chassis slip angle + counter-steer rotation.
            let os_raw = if rear_grounded && ground_speed_kmh > 15.0 && surge_mps > 3.5 {
                let mut os = ((beta_deg - 6.0) / 18.0).clamp(0.0, 1.0);
                if is_countersteer && beta_deg > 4.0 {
                    os = os.max((-vyaw_act_aligned / 40.0).clamp(0.0, 1.0));
                }
                os
            } else {
                0.0
            };

            let us_tau = if mem.is_some() { 0.024 } else { 0.035 };
            let us_alpha = 1.0 - (-dt / us_tau).exp();
            let lat_alpha = 1.0 - (-dt / 0.035).exp();
            self.front_understeer_ema += us_alpha * (us_combined - self.front_understeer_ema);
            self.rear_oversteer_ema += lat_alpha * (os_raw - self.rear_oversteer_ema);
        } else if paused {
            self.front_understeer_ema *= 0.85;
            self.rear_oversteer_ema *= 0.85;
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
            let inst_impact = susp_impact
                .max(corner_chassis_shock[i])
                .max(front_ffb_kick[i])
                .clamp(0.0, 1.0);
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
                let j_alpha = if dt > 0.0 {
                    1.0 - (-dt / 0.35).exp()
                } else {
                    0.004
                };
                w.pv_jerk_ema += j_alpha * (jerk.min(0.12) - w.pv_jerk_ema);
            }
            surface_roughness[i] = ((w.pv_jerk_ema - 0.002) / 0.022).clamp(0.0, 1.0);

            // Auto surface classifier:
            // 1. User manual override (`surface_override`) always wins.
            // 2. Exact per-wheel RBR ground material Type from `StagePulsePlugin.dll` (`0..=5`)
            //    for instant 1-tick shoulder / verge / black-ice transitions per corner.
            // 3. Fallback pure-UDP classifier (studded snow >242 kPa + 720 Hz damper jerk).
            let mem_surface = mem.and_then(|m| rbr_surface_id_to_type(m.wheels[i].surface_type));
            surface[i] = if let Some(forced) = self.surface_override {
                forced
            } else if let Some(exact) = mem_surface {
                exact
            } else if is_studded_snow_tires {
                SurfaceType::Snow
            } else if w.pv_jerk_ema > 0.0090 {
                SurfaceType::Gravel
            } else {
                SurfaceType::Tarmac
            };

            // Per-wheel rotational speed estimation:
            // Prefer continuous unquantized `wheel + 0xEA0` omega from `StagePulsePlugin.dll`
            // (~55-63 ms faster lockup onset/release); fall back cleanly to 8-segment tracking.
            if !paused {
                if let Some(m) = mem {
                    // Left wheels are positive forward, right wheels negative forward in RBR.
                    let abs_omega = sanitize(m.wheels[i].omega).abs();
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
                        && abs_omega > 20.0;
                    if clean_rolling {
                        let measured_r = ground_speed_mps / abs_omega;
                        if (0.24..=0.40).contains(&measured_r) {
                            let r_alpha = if dt > 0.0 {
                                1.0 - (-dt / 0.25).exp()
                            } else {
                                0.02
                            };
                            w.wheel_radius_m += r_alpha * (measured_r - w.wheel_radius_m);
                        }
                    }
                    w.est_wheel_speed_mps = (abs_omega * w.wheel_radius_m).clamp(0.0, 110.0);
                    // Keep 8-segment tracker warm in case the bridge disconnects mid-stage.
                    if w.last_seg != Some(cur_seg) {
                        w.last_seg = Some(cur_seg);
                        w.last_seg_change_time = sim_t;
                    }
                } else {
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
                                        w.seg_length_m +=
                                            0.02 * (measured_seg_len - w.seg_length_m);
                                    }
                                }

                                let inst_mps = ((seg_steps as f32) * w.seg_length_m / seg_dt)
                                    .clamp(0.0, 110.0);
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
                if i < 2 {
                    // Front axle: keep longitudinal slip clean here; front lateral washout is
                    // carried via `front_understeer` so L2/R2 triggers never false-chatter.
                    long_slip
                } else {
                    let hb_lock = if handbrake > 0.4 && ground_speed_kmh > 10.0 {
                        long_slip.min(-handbrake * 85.0)
                    } else {
                        long_slip
                    };
                    // Rear axle only: fold rear oversteer slide into RL/RR without smearing FL/FR,
                    // gently biased toward the loaded outside rear wheel (`ay_g > 0` -> RL outside).
                    let lat_bias = (ay_g / 1.1).clamp(-1.0, 1.0);
                    let rear_w = if i == 2 {
                        if lat_bias < 0.0 {
                            (1.0 + 0.32 * lat_bias).clamp(0.68, 1.0)
                        } else {
                            1.0
                        }
                    } else if lat_bias > 0.0 {
                        (1.0 - 0.32 * lat_bias).clamp(0.68, 1.0)
                    } else {
                        1.0
                    };
                    let rear_slide = self.rear_oversteer_ema * rear_w * 72.0;
                    if rear_slide > 8.0 && hb_lock.abs() < rear_slide {
                        let sign = if brake > 0.25 { -1.0 } else { 1.0 };
                        sign * rear_slide
                    } else {
                        hb_lock
                    }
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

        let front_r = 0.5 * (self.wheels[0].wheel_radius_m + self.wheels[1].wheel_radius_m);
        self.wheels[0].wheel_radius_m = front_r;
        self.wheels[1].wheel_radius_m = front_r;
        let rear_r = 0.5 * (self.wheels[2].wheel_radius_m + self.wheels[3].wheel_radius_m);
        self.wheels[2].wheel_radius_m = rear_r;
        self.wheels[3].wheel_radius_m = rear_r;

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
            chassis_crash,
            wheel_airborne,
            surface,
            surface_roughness,
            rpm_norm,
            throttle,
            brake,
            front_understeer: self.front_understeer_ema.clamp(0.0, 1.0),
            rear_oversteer: self.rear_oversteer_ema.clamp(0.0, 1.0),
            lateral_g: ay_g.clamp(-8.0, 8.0),
        })
    }
}

#[inline]
fn sanitize(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Maps RBR's internal `SurfaceMaterial.Type` enum (`*(mat + 0x148)`, verified in `physics.lsp`
/// and `sub_539900`) directly to StagePulse's [`SurfaceType`].
#[inline]
pub fn rbr_surface_id_to_type(surface_type: u8) -> Option<SurfaceType> {
    match surface_type {
        0 => Some(SurfaceType::DirtGrass), // Rough / Water / Verge
        1 => Some(SurfaceType::Gravel),    // Gravel (Fine/Medium/Coarse)
        2 => Some(SurfaceType::Tarmac),    // Tarmac (Clean/Sprinkled/Covered)
        3 => Some(SurfaceType::Snow),      // Snow / SnowOnIce / Snowwall
        4 => Some(SurfaceType::DirtGrass), // Dirt
        5 => Some(SurfaceType::DirtGrass), // Grass
        _ => None,                         // 0xFF unknown / airborne -> fallback
    }
}

/// Stateless helper wrapper for one-off packet decoding (used in unit tests / quick inspection).
pub fn parse_rbr_ngp_packet(
    buf: &[u8],
    state: &mut NgpTelemetryState,
) -> Option<TelemetrySnapshot> {
    state.update(buf)
}

const UDP_READ_TIMEOUT: Duration = Duration::from_millis(4);
const MAX_BATCH_DRAIN: usize = 256;
/// Granularity of the Windows first-read wait (see [`windows_recv_first`]).
#[cfg(target_os = "windows")]
const WINDOWS_RECV_SLICE: Duration = Duration::from_millis(1);

/// Sleeps `dur` on a per-thread high-resolution waitable timer
/// (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`, Windows 10 1803+), which wakes with ~1 ms
/// accuracy independent of the global timer resolution. `SO_RCVTIMEO`, `WaitForSingleObject`
/// timeouts and `thread::sleep` otherwise quantize to the 15.6 ms tick when
/// `timeBeginPeriod(1)` is not honored (e.g. windows-latest CI runners, VMs, headless
/// sessions). Falls back to `thread::sleep` if the timer is unavailable.
#[cfg(target_os = "windows")]
fn windows_precise_sleep(dur: Duration) {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
        TIMER_ALL_ACCESS, WaitForSingleObject,
    };
    use windows::core::PCWSTR;

    struct Timer(Option<HANDLE>);
    impl Drop for Timer {
        fn drop(&mut self) {
            if let Some(h) = self.0.take() {
                let _ = unsafe { CloseHandle(h) };
            }
        }
    }
    thread_local! {
        static TIMER: Timer = Timer(unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok());
    }

    let waited = TIMER.with(|t| {
        let Some(handle) = t.0 else { return false };
        // Negative due time = relative, in 100 ns units.
        let due = -((dur.as_nanos() / 100) as i64).max(1);
        unsafe {
            SetWaitableTimer(handle, &due, 0, None, None, false).is_ok()
                && WaitForSingleObject(handle, 1000).0 == 0
        }
    });
    if !waited {
        std::thread::sleep(dur);
    }
}

/// Windows replacement for the blocking `recv_from` + `SO_RCVTIMEO(4 ms)` first read:
/// polls the non-blocking socket every [`WINDOWS_RECV_SLICE`] on the high-resolution timer
/// until `UDP_READ_TIMEOUT` elapses, so idle snapshots keep their ~250 Hz cadence even when
/// the system timer tick is 15.6 ms. Restores blocking mode before returning and reports a
/// timeout as `WouldBlock`, matching the blocking path.
#[cfg(target_os = "windows")]
fn windows_recv_first(socket: &UdpSocket, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr)> {
    socket.set_nonblocking(true)?;
    let deadline = Instant::now() + UDP_READ_TIMEOUT;
    let result = loop {
        match socket.recv_from(buf) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let now = Instant::now();
                if now >= deadline {
                    break Err(e);
                }
                windows_precise_sleep(WINDOWS_RECV_SLICE.min(deadline - now));
            }
            other => break other,
        }
    };
    let _ = socket.set_nonblocking(false);
    result
}

/// Non-blocking / timeout UDP receiver for 720.5 Hz RBR NGP packets with built-in UDP Relay.
///
/// Drains all queued datagrams per poll so 720 Hz tire-segment transitions are processed
/// without kernel socket backlog while controller/UI threads pace cleanly.
pub struct RbrNgpReceiver {
    socket: UdpSocket,
    relay_targets: Vec<SocketAddr>,
    parser_state: NgpTelemetryState,
    last_packet_at: Option<Instant>,
    last_snapshot: TelemetrySnapshot,
    rx_buf: [u8; 2048],
}

#[cfg(target_os = "windows")]
fn bind_exclusive_udp_socket(port: u16) -> std::io::Result<UdpSocket> {
    use std::os::windows::io::{FromRawSocket, RawSocket};
    use std::sync::OnceLock;
    use windows::Win32::Networking::WinSock::{
        AF_INET, IN_ADDR, IPPROTO_UDP, SO_EXCLUSIVEADDRUSE, SOCK_DGRAM, SOCKADDR, SOCKADDR_IN,
        SOCKET, SOL_SOCKET, WSADATA, WSAGetLastError, WSAStartup, bind, closesocket, setsockopt,
        socket,
    };

    static WSA_INIT: OnceLock<Result<(), i32>> = OnceLock::new();
    let init_res = *WSA_INIT.get_or_init(|| {
        let mut data = WSADATA::default();
        let rc = unsafe { WSAStartup(0x0202, &mut data) };
        if rc == 0 { Ok(()) } else { Err(rc) }
    });
    if let Err(rc) = init_res {
        return Err(std::io::Error::from_raw_os_error(rc));
    }

    struct SocketGuard(SOCKET);
    impl Drop for SocketGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = closesocket(self.0);
            }
        }
    }

    let sock = unsafe { socket(i32::from(AF_INET.0), SOCK_DGRAM, IPPROTO_UDP.0) }
        .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))?;
    let guard = SocketGuard(sock);

    let exclusive: i32 = 1;
    let opt_rc = unsafe {
        setsockopt(
            sock,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            Some(&exclusive.to_ne_bytes()),
        )
    };
    if opt_rc != 0 {
        let err = unsafe { WSAGetLastError().0 };
        return Err(std::io::Error::from_raw_os_error(err));
    }

    let addr = SOCKADDR_IN {
        sin_family: AF_INET,
        sin_port: port.to_be(),
        sin_addr: IN_ADDR::default(),
        sin_zero: [0; 8],
    };
    let bind_rc = unsafe {
        bind(
            sock,
            (&raw const addr).cast::<SOCKADDR>(),
            std::mem::size_of::<SOCKADDR_IN>() as i32,
        )
    };
    if bind_rc != 0 {
        let err = unsafe { WSAGetLastError().0 };
        return Err(std::io::Error::from_raw_os_error(err));
    }

    std::mem::forget(guard);
    Ok(unsafe { UdpSocket::from_raw_socket(sock.0 as RawSocket) })
}

#[cfg(not(target_os = "windows"))]
fn bind_exclusive_udp_socket(port: u16) -> std::io::Result<UdpSocket> {
    UdpSocket::bind(("0.0.0.0", port))
}

impl RbrNgpReceiver {
    pub fn bind(port: u16, relay_targets: Vec<SocketAddr>) -> std::io::Result<Self> {
        let socket = bind_exclusive_udp_socket(port)?;
        socket.set_read_timeout(Some(UDP_READ_TIMEOUT))?;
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

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn set_stage_surface(&mut self, surface: Option<SurfaceType>) {
        self.parser_state.surface_override = surface;
    }

    /// Waits briefly for the first packet, then drains all currently buffered 720 Hz packets
    /// in non-blocking mode. Returns `(latest_snapshot, all_raw_packets_received)`.
    pub fn poll_batch(&mut self) -> (TelemetrySnapshot, Vec<Vec<u8>>) {
        self.poll_batch_with_mem(None)
    }

    /// Same as [`Self::poll_batch`], fusing an optional [`RbrMemSample`] from
    /// `StagePulsePlugin.dll` (or Linux memory fallback) into each 720 Hz tick.
    pub fn poll_batch_with_mem(
        &mut self,
        mem: Option<&RbrMemSample>,
    ) -> (TelemetrySnapshot, Vec<Vec<u8>>) {
        let mut received = Vec::new();
        let mut batch_peak_impact = [0.0f32; 4];
        let mut batch_peak_crash = [0.0f32; 2];

        // First read uses short timeout (4 ms) so idle CPU stays low while keeping USB keepalive <= 8 ms and UI snapshots smooth
        #[cfg(target_os = "windows")]
        let first = windows_recv_first(&self.socket, &mut self.rx_buf);
        #[cfg(not(target_os = "windows"))]
        let first = self.socket.recv_from(&mut self.rx_buf);
        match first {
            Ok((n, _)) => {
                self.ingest_datagram(
                    n,
                    mem,
                    &mut received,
                    &mut batch_peak_impact,
                    &mut batch_peak_crash,
                );
                // Drain any remaining buffered 720 Hz packets without blocking
                let _ = self.socket.set_nonblocking(true);
                for _ in 0..MAX_BATCH_DRAIN {
                    match self.socket.recv_from(&mut self.rx_buf) {
                        Ok((m, _)) => self.ingest_datagram(
                            m,
                            mem,
                            &mut received,
                            &mut batch_peak_impact,
                            &mut batch_peak_crash,
                        ),
                        Err(_) => break,
                    }
                }
                let _ = self.socket.set_nonblocking(false);
                let _ = self.socket.set_read_timeout(Some(UDP_READ_TIMEOUT));
                // Preserve peak impact & crash across drained packets so 1-tick spikes never vanish
                for i in 0..4 {
                    self.last_snapshot.impact_intensity[i] =
                        self.last_snapshot.impact_intensity[i].max(batch_peak_impact[i]);
                }
                for s in 0..2 {
                    self.last_snapshot.chassis_crash[s] =
                        self.last_snapshot.chassis_crash[s].max(batch_peak_crash[s]);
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
        mem: Option<&RbrMemSample>,
        out: &mut Vec<Vec<u8>>,
        batch_peak_impact: &mut [f32; 4],
        batch_peak_crash: &mut [f32; 2],
    ) {
        let raw = &self.rx_buf[..n];
        for target in &self.relay_targets {
            let _ = self.socket.send_to(raw, target);
        }
        if let Some(snap) = self.parser_state.update_with_mem(raw, mem) {
            for i in 0..4 {
                batch_peak_impact[i] = batch_peak_impact[i].max(snap.impact_intensity[i]);
            }
            for s in 0..2 {
                batch_peak_crash[s] = batch_peak_crash[s].max(snap.chassis_crash[s]);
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
        assert!(
            !snap.wheel_airborne[2],
            "LB compressed hit must be grounded"
        );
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
        let rx_addr = std::net::SocketAddr::from(([127, 0, 0, 1], rx.local_addr().unwrap().port()));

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
            let mut us_frames = 0usize;
            let mut os_frames = 0usize;
            for f in &frames {
                if let Some(s) = st.update(&f.payload) {
                    assert!(s.ground_speed_kmh.is_finite());
                    assert!(s.slip_pct.iter().all(|v| v.is_finite()));
                    assert!(s.impact_intensity.iter().all(|v| v.is_finite()));
                    assert!(
                        s.front_understeer.is_finite() && (0.0..=1.0).contains(&s.front_understeer)
                    );
                    assert!(
                        s.rear_oversteer.is_finite() && (0.0..=1.0).contains(&s.rear_oversteer)
                    );
                    assert!(s.lateral_g.is_finite());
                    if s.ground_speed_kmh > 35.0 && !s.is_all_airborne() {
                        let idx = match s.dominant_surface() {
                            SurfaceType::Tarmac => 0,
                            SurfaceType::Gravel => 1,
                            SurfaceType::Snow => 2,
                            SurfaceType::DirtGrass => 3,
                        };
                        counts[idx] += 1;
                        if s.front_understeer > 0.15 {
                            us_frames += 1;
                        }
                        if s.rear_oversteer > 0.20 {
                            os_frames += 1;
                        }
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
            let us_pct = (us_frames as f32 / total.max(1) as f32) * 100.0;
            let os_pct = (os_frames as f32 / total.max(1) as f32) * 100.0;
            println!(
                "[REAL DATA] {rel} -> classified={got:?} ({acc:.1}% of {total} moving frames, heavy_hits={bottom_out_hits}, US={us_pct:.1}%, OS={os_pct:.1}%)"
            );
            if let Some(exp) = expected {
                assert_eq!(got, exp, "misclassified {rel}");
            }
            if rel.contains("stage565") || rel.contains("stage341") {
                assert!(
                    us_pct > 2.5,
                    "expected real front understeer detection on {rel}, got US={us_pct:.1}%"
                );
            }
        }
    }

    #[test]
    fn detects_front_understeer_and_suppresses_fast_stick_flicks() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        raw.car.velocities.surge = 20.0; // 72 km/h
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0;
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }

        // 1. Rapid right stick flick: steering = +0.75, car hasn't rotated yet (`vyaw = -5 deg/s`)
        //    BUT yaw acceleration is strongly negative (`-200 deg/s^2`, biting into the right turn!).
        raw.control.steering = 0.75;
        raw.car.velocities.yaw = -5.0;
        raw.car.accelerations.yaw = -200.0;
        raw.car.accelerations.sway = 0.8;
        let mut flick_snap = TelemetrySnapshot::default();
        for tick in 1..=120u32 {
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 / 720.5;
            let seg = ((tick as f32 / 9.0) as u32) & 7;
            for i in 0..4 {
                raw.car.suspensions[i].wheel.tire.current_segment = seg;
            }
            flick_snap = st.update(&to_bytes(&raw)).unwrap();
        }
        assert!(
            flick_snap.front_understeer < 0.08,
            "fast stick flick with strong ayaw must be suppressed, got {}",
            flick_snap.front_understeer
        );

        // 2. Sustained front understeer / black-ice plow: steering stays +0.75, yaw rate stalls
        //    at `-10 deg/s` while `ayaw` collapses to `+5 deg/s^2` (washing wider!).
        raw.car.velocities.yaw = -10.0;
        raw.car.accelerations.yaw = 5.0;
        raw.car.accelerations.sway = 0.25;
        let mut us_snap = TelemetrySnapshot::default();
        for tick in 121..=260u32 {
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 / 720.5;
            let seg = ((tick as f32 / 9.0) as u32) & 7;
            for i in 0..4 {
                raw.car.suspensions[i].wheel.tire.current_segment = seg;
            }
            us_snap = st.update(&to_bytes(&raw)).unwrap();
        }
        assert!(
            us_snap.front_understeer > 0.55,
            "sustained front washout expected >0.55, got {}",
            us_snap.front_understeer
        );
        assert!(
            us_snap.rear_oversteer < 0.10,
            "pure front push must not trigger rear oversteer, got {}",
            us_snap.rear_oversteer
        );
        assert!(
            us_snap.slip_pct[0].abs() < 12.0 && us_snap.slip_pct[1].abs() < 12.0,
            "front longitudinal slip_pct must stay clean during coasting understeer, got {:?}",
            us_snap.slip_pct
        );
    }

    #[test]
    fn separates_rear_oversteer_from_front_axle_slip() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        // 72 km/h forward + 6 m/s lateral sway -> beta ≈ 16.7 deg tail-out slide, counter-steering left!
        raw.car.velocities.surge = 20.0;
        raw.car.velocities.sway = 6.0;
        raw.car.velocities.yaw = -25.0; // rotating right while counter-steering left (`steer = -0.45`)
        raw.control.steering = -0.45;
        raw.car.accelerations.sway = 0.7;
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0;
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }
        let mut os_snap = TelemetrySnapshot::default();
        for tick in 1..=200u32 {
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 / 720.5;
            // Wheels rolling near ground speed (~20.88 m/s -> 8.63 ticks/seg)
            let seg = ((tick as f32 / 8.63) as u32) & 7;
            for i in 0..4 {
                raw.car.suspensions[i].wheel.tire.current_segment = seg;
            }
            os_snap = st.update(&to_bytes(&raw)).unwrap();
        }
        assert!(
            os_snap.rear_oversteer > 0.50,
            "tail-out slide expected rear_oversteer >0.50, got {}",
            os_snap.rear_oversteer
        );
        assert!(
            os_snap.front_understeer < 0.05,
            "counter-steering rear slide must not trigger front understeer, got {}",
            os_snap.front_understeer
        );
        assert!(
            os_snap.slip_pct[2] > 35.0 && os_snap.slip_pct[3] > 35.0,
            "rear slide should drive RL/RR slip_pct, got {:?}",
            os_snap.slip_pct
        );
        assert!(
            os_snap.slip_pct[0].abs() < 15.0 && os_snap.slip_pct[1].abs() < 15.0,
            "rear slide must NOT smear onto FL/FR slip_pct, got {:?}",
            os_snap.slip_pct
        );
    }

    #[test]
    fn continuous_omega_cuts_lockup_detection_latency_vs_8_segment() {
        use crate::games::rbr_mem::{RbrMemSample, RbrWheelMemSample};
        let mut st_udp = NgpTelemetryState::default();
        let mut st_mem = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        let v_mps = 12.0f32; // ~43 km/h rally hairpin braking speed
        let radius = 0.315f32;
        raw.car.velocities.surge = v_mps;
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0;
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }

        // Phase 1: 0.4 s clean straight coasting so radius & 8-segment calibrate
        let mut angle = 0.0f32;
        let dt = 1.0 / 720.5;
        for tick in 1..=288u32 {
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 * dt;
            let omega = v_mps / radius;
            angle += omega * dt;
            let seg = ((angle / (std::f32::consts::TAU / 8.0)) as u32) & 7;
            for i in 0..4 {
                raw.car.suspensions[i].wheel.tire.current_segment = seg;
            }
            let mem = RbrMemSample {
                ffb_torque_nm: 0.0,
                ffb_sens: 165.0,
                ffb_norm: 0.0,
                wheels: [
                    RbrWheelMemSample {
                        omega,
                        in_contact: 1,
                        ..Default::default()
                    },
                    RbrWheelMemSample {
                        omega: -omega,
                        in_contact: 1,
                        ..Default::default()
                    },
                    RbrWheelMemSample {
                        omega,
                        in_contact: 1,
                        ..Default::default()
                    },
                    RbrWheelMemSample {
                        omega: -omega,
                        in_contact: 1,
                        ..Default::default()
                    },
                ],
            };
            let bytes = to_bytes(&raw);
            st_udp.update(&bytes).unwrap();
            st_mem.update_with_mem(&bytes, Some(&mem)).unwrap();
        }

        // Phase 2: Instant FL lockup at tick 289 (omega drops linearly to 0 over 20 ms)
        raw.control.brake = 0.85;
        let mut onset_udp: Option<u32> = None;
        let mut onset_mem: Option<u32> = None;
        for dtick in 1..=140u32 {
            let tick = 288 + dtick;
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 * dt;
            let frac = (1.0 - (dtick as f32 / 14.0)).clamp(0.0, 1.0);
            let omega_fl = (v_mps / radius) * frac;
            let omega_ok = v_mps / radius;
            angle += omega_ok * dt;
            let seg_ok = ((angle / (std::f32::consts::TAU / 8.0)) as u32) & 7;
            // FL stays stuck on last segment once locked
            raw.car.suspensions[1].wheel.tire.current_segment = seg_ok;
            raw.car.suspensions[2].wheel.tire.current_segment = seg_ok;
            raw.car.suspensions[3].wheel.tire.current_segment = seg_ok;
            let mem = RbrMemSample {
                ffb_torque_nm: 0.0,
                ffb_sens: 165.0,
                ffb_norm: 0.0,
                wheels: [
                    RbrWheelMemSample {
                        omega: omega_fl,
                        in_contact: 1,
                        ..Default::default()
                    },
                    RbrWheelMemSample {
                        omega: -omega_ok,
                        in_contact: 1,
                        ..Default::default()
                    },
                    RbrWheelMemSample {
                        omega: omega_ok,
                        in_contact: 1,
                        ..Default::default()
                    },
                    RbrWheelMemSample {
                        omega: -omega_ok,
                        in_contact: 1,
                        ..Default::default()
                    },
                ],
            };
            let bytes = to_bytes(&raw);
            let s_udp = st_udp.update(&bytes).unwrap();
            let s_mem = st_mem.update_with_mem(&bytes, Some(&mem)).unwrap();
            if onset_udp.is_none() && s_udp.slip_pct[0] < -35.0 {
                onset_udp = Some(dtick);
            }
            if onset_mem.is_none() && s_mem.slip_pct[0] < -35.0 {
                onset_mem = Some(dtick);
            }
        }

        let u_ms = onset_udp.expect("UDP detected lockup") as f32 / 0.7205;
        let m_ms = onset_mem.expect("omega detected lockup") as f32 / 0.7205;
        assert!(
            u_ms - m_ms > 25.0,
            "continuous omega should beat 8-segment lockup onset by >25 ms (got mem={m_ms:.1} ms vs udp={u_ms:.1} ms)"
        );
    }

    #[test]
    fn ffb_stiffness_drop_detects_early_front_understeer_and_validates_paired_recordings() {
        use crate::games::rbr_mem::{RbrMemSample, RbrWheelMemSample, load_ffb_csv};
        use crate::recorder::SimRecReader;

        // 1. Synthetic FFB stiffness-drop test: calibrate on calm turn (|FFB|/|steer| = 360),
        //    then collapse FFB torque to 32% while steering stays steady (black-ice front washout)
        //    BEFORE yaw deficit develops.
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        raw.car.velocities.surge = 20.0;
        raw.control.steering = 0.30;
        raw.car.velocities.yaw = -24.0;
        raw.car.accelerations.yaw = 0.0;
        raw.car.accelerations.sway = 0.55;
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0;
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
        }
        let omega = 20.0 / 0.315;
        let mk_mem = |ffb_nm: f32| RbrMemSample {
            ffb_torque_nm: ffb_nm,
            ffb_sens: 165.0,
            ffb_norm: 0.0,
            wheels: [
                RbrWheelMemSample {
                    omega,
                    in_contact: 1,
                    ..Default::default()
                },
                RbrWheelMemSample {
                    omega: -omega,
                    in_contact: 1,
                    ..Default::default()
                },
                RbrWheelMemSample {
                    omega,
                    in_contact: 1,
                    ..Default::default()
                },
                RbrWheelMemSample {
                    omega: -omega,
                    in_contact: 1,
                    ..Default::default()
                },
            ],
        };

        // Calibrate for 0.4 s at |FFB| = 108 Nm (stiffness = 360 Nm/unit)
        let mut calm_snap = TelemetrySnapshot::default();
        for tick in 1..=288u32 {
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 / 720.5;
            calm_snap = st
                .update_with_mem(&to_bytes(&raw), Some(&mk_mem(108.0)))
                .unwrap();
        }
        assert!(
            calm_snap.front_understeer < 0.05,
            "calm grip turn must stay clean, got {}",
            calm_snap.front_understeer
        );

        // Sudden front tire washout: steering = 0.50, FFB collapses to 52 Nm (stiff=104 = 29% ref!)
        // even while yaw rate is still fairly close to expected (yaw deficit hasn't fully grown yet).
        raw.control.steering = 0.50;
        raw.car.velocities.yaw = -34.0;
        raw.car.accelerations.yaw = 10.0;
        raw.car.accelerations.sway = 0.40;
        let mut ffb_us_snap = TelemetrySnapshot::default();
        for tick in 289..=400u32 {
            raw.total_steps = tick;
            raw.stage.race_time = tick as f32 / 720.5;
            ffb_us_snap = st
                .update_with_mem(&to_bytes(&raw), Some(&mk_mem(52.0)))
                .unwrap();
        }
        assert!(
            ffb_us_snap.front_understeer > 0.50,
            "FFB stiffness collapse should trigger early front_understeer >0.50, got {}",
            ffb_us_snap.front_understeer
        );

        // 2. Real paired `.simrec` + `.ffb.csv` validation on user's Peugeot 306 Maxi tarmac & snow runs
        for (rel_sim, rel_ffb, label) in [
            (
                "recordings/rbr_stage341_car6_1795897182.simrec",
                "recordings/rbr_stage341_car6_1795897182.ffb.csv",
                "Tarmac 306 Maxi",
            ),
            (
                "recordings/rbr_stage437_car6_1795898329.simrec",
                "recordings/rbr_stage437_car6_1795898329.ffb.csv",
                "Snow 306 Maxi",
            ),
        ] {
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let p_sim = root.join(rel_sim);
            let p_ffb = root.join(rel_ffb);
            if !p_sim.exists() || !p_ffb.exists() {
                continue;
            }
            let frames = SimRecReader::open(&p_sim).unwrap().read_all().unwrap();
            let ffb_rows = load_ffb_csv(&p_ffb).unwrap();
            assert!(!ffb_rows.is_empty());

            let mut st_pure = NgpTelemetryState::default();
            let mut st_fused = NgpTelemetryState::default();
            let mut fi = 0usize;
            let mut pure_us_frames = 0usize;
            let mut fused_us_frames = 0usize;
            let mut moving_frames = 0usize;
            for f in &frames {
                let steps =
                    u32::from_le_bytes([f.payload[0], f.payload[1], f.payload[2], f.payload[3]]);
                while fi + 1 < ffb_rows.len() && ffb_rows[fi + 1].0 <= steps {
                    fi += 1;
                }
                let mem = if steps.abs_diff(ffb_rows[fi].0) <= 60 {
                    Some(&ffb_rows[fi].1)
                } else {
                    None
                };
                let s_pure = st_pure.update(&f.payload).unwrap();
                let s_fused = st_fused.update_with_mem(&f.payload, mem).unwrap();
                assert!(s_fused.slip_pct.iter().all(|v| v.is_finite()));
                assert!(s_fused.front_understeer.is_finite());
                if s_fused.ground_speed_kmh > 35.0 && !s_fused.is_all_airborne() {
                    moving_frames += 1;
                    if s_pure.front_understeer > 0.15 {
                        pure_us_frames += 1;
                    }
                    if s_fused.front_understeer > 0.15 {
                        fused_us_frames += 1;
                    }
                }
            }
            let pure_pct = 100.0 * pure_us_frames as f32 / moving_frames.max(1) as f32;
            let fused_pct = 100.0 * fused_us_frames as f32 / moving_frames.max(1) as f32;
            println!(
                "[PAIRED FFB] {label}: moving={moving_frames}, pure_US={pure_pct:.1}%, fused_US={fused_pct:.1}%, cal_r_fl={:.4}m, ffb_ref={:.1}",
                st_fused.wheels[0].wheel_radius_m, st_fused.ffb_stiff_ref
            );
            assert!(
                (0.29..=0.34).contains(&st_fused.wheels[0].wheel_radius_m),
                "{label}: calibrated wheel radius out of range: {}",
                st_fused.wheels[0].wheel_radius_m
            );
            assert!(
                fused_pct >= pure_pct,
                "{label}: fused US ({fused_pct:.1}%) should be >= pure UDP ({pure_pct:.1}%)"
            );
            assert!(
                fused_pct < 38.0,
                "{label}: fused US ({fused_pct:.1}%) should not over-trigger on clean driving"
            );
        }
    }

    #[test]
    fn exact_per_wheel_surface_ids_and_lateral_ffb_kicks_pan_correctly() {
        use crate::games::rbr_mem::{RBR_SURFACE_UNKNOWN, RbrMemSample, RbrWheelMemSample};

        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 6;
        raw.car.velocities.surge = 20.0; // 72 km/h
        raw.control.steering = 0.20;
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = -3500.0;
            raw.car.suspensions[i].spring_force = 3500.0;
            raw.car.suspensions[i].spring_deflection = 0.22;
            raw.car.suspensions[i].damper.piston_velocity = 0.0; // ZERO vertical damper hit!
        }

        let omega = 20.0 / 0.315;
        let mut mem = RbrMemSample {
            ffb_torque_nm: -40.0,
            ffb_sens: 165.0,
            ffb_norm: 0.0,
            wheels: [
                RbrWheelMemSample {
                    omega,
                    in_contact: 1,
                    surface_type: 2,
                    ..Default::default()
                }, // FL Tarmac
                RbrWheelMemSample {
                    omega: -omega,
                    in_contact: 1,
                    surface_type: 5,
                    ..Default::default()
                }, // FR Grass
                RbrWheelMemSample {
                    omega,
                    in_contact: 1,
                    surface_type: 3,
                    ..Default::default()
                }, // RL Snow/Ice
                RbrWheelMemSample {
                    omega: -omega,
                    in_contact: 1,
                    surface_type: 1,
                    ..Default::default()
                }, // RR Gravel
            ],
        };

        // Tick 1: prime baseline FFB & verify instant 1-tick per-wheel surface IDs
        raw.total_steps = 1;
        let s1 = st.update_with_mem(&to_bytes(&raw), Some(&mem)).unwrap();
        assert_eq!(s1.surface[0], SurfaceType::Tarmac);
        assert_eq!(s1.surface[1], SurfaceType::DirtGrass);
        assert_eq!(s1.surface[2], SurfaceType::Snow);
        assert_eq!(s1.surface[3], SurfaceType::Gravel);
        assert!(s1.impact_intensity.iter().all(|&v| v < 0.01));

        // Tick 2: sharp LEFT-side lateral rut/snowbank kick (dffb = +160 Nm in 1.39 ms -> ~115k Nm/s)
        // with ZERO vertical damper velocity -> must fire FL strongly and pan FL > FR!
        raw.total_steps = 2;
        mem.ffb_torque_nm = 120.0; // +160 Nm jump
        mem.wheels[1].surface_type = RBR_SURFACE_UNKNOWN; // airborne/unknown falls back to heuristic (Tarmac)
        let s2 = st.update_with_mem(&to_bytes(&raw), Some(&mem)).unwrap();
        assert!(
            s2.impact_intensity[0] > 0.55,
            "FL lateral FFB kick expected >0.55, got {}",
            s2.impact_intensity[0]
        );
        assert!(
            s2.impact_intensity[0] > s2.impact_intensity[1] * 2.0,
            "LEFT lateral kick must pan FL ({:.2}) >> FR ({:.2})",
            s2.impact_intensity[0],
            s2.impact_intensity[1]
        );
        assert_eq!(
            s2.surface[1],
            SurfaceType::Tarmac,
            "0xFF should fall back to heuristic"
        );

        // Tick 3: rapid stick flick (steer jumps +0.55 in 1 tick -> steer_rate >> 2.2) must NOT
        // trigger a false lateral FFB kick on FR!
        let mut st2 = NgpTelemetryState::default();
        raw.total_steps = 1;
        raw.control.steering = 0.0;
        mem.ffb_torque_nm = 0.0;
        st2.update_with_mem(&to_bytes(&raw), Some(&mem)).unwrap();
        raw.total_steps = 2;
        raw.control.steering = 0.65;
        mem.ffb_torque_nm = -120.0;
        let s_flick = st2.update_with_mem(&to_bytes(&raw), Some(&mem)).unwrap();
        assert!(
            s_flick.impact_intensity[0] < 0.01 && s_flick.impact_intensity[1] < 0.01,
            "rapid stick flick must not false-trigger lateral FFB kick, got {:?}",
            s_flick.impact_intensity
        );
    }
}
