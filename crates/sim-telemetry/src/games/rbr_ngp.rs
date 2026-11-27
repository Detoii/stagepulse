//! Richard Burns Rally (NGP / RallySimFans) UDP Telemetry receiver, UDP relay, and parser.
//!
//! Struct layout matches `/Plugins/NGP/sdk/rbr.telemetry.data.TelemetryData.h` (`#pragma pack(push, 1)`),
//! verified at compile time to be **exactly 664 bytes**.
//!
//! Because NGP's 664-byte UDP struct does not include a direct per-wheel RPM float, StagePulse
//! computes per-wheel rotational speed and signed slip (`+spin` / `-lockup`) from:
//! - `Tire::currentSegment_` (`0..=7`, 8 radial segments around the tire circumference)
//! - `Stage::raceTime_` (exact NGP physics clock in seconds)
//! - `Car::velocities_` (`surge_`, `sway_` in m/s -> unit-independent ground speed & drift angle)
//! - Automatic tire circumference calibration during clean low-slip rolling for any rally car.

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
    max_deflection_seen: f32,
}

impl Default for WheelEstimator {
    fn default() -> Self {
        Self {
            last_seg: None,
            last_seg_change_time: 0.0,
            est_wheel_speed_mps: 0.0,
            smooth_slip_pct: 0.0,
            seg_length_m: 0.25,
            max_deflection_seen: 0.22,
        }
    }
}

/// Stateful NGP physics telemetry interpreter tracking wheel segment rotation rates,
/// auto-calibrated tire circumference, per-car redline RPM, and stage pause detection.
pub struct NgpTelemetryState {
    last_steps: Option<u32>,
    last_race_time: f32,
    last_car_index: Option<i32>,
    peak_rpm: f32,
    wheels: [WheelEstimator; 4],
    pub stage_surface: SurfaceType,
    frame_counter: u64,
}

impl Default for NgpTelemetryState {
    fn default() -> Self {
        Self {
            last_steps: None,
            last_race_time: 0.0,
            last_car_index: None,
            peak_rpm: 7500.0,
            wheels: Default::default(),
            stage_surface: SurfaceType::Gravel,
            frame_counter: 0,
        }
    }
}

impl NgpTelemetryState {
    pub fn reset_for_car(&mut self, car_index: i32) {
        self.last_car_index = Some(car_index);
        self.peak_rpm = 7500.0;
        self.wheels = Default::default();
        self.last_race_time = 0.0;
    }

    pub fn update(&mut self, buf: &[u8]) -> Option<TelemetrySnapshot> {
        let raw = decode_raw_ngp(buf)?;
        self.frame_counter = self.frame_counter.wrapping_add(1);

        let total_steps = raw.total_steps;
        let race_time = raw.stage.race_time;
        let car_index = raw.car.index;

        if self.last_car_index != Some(car_index) || race_time + 0.5 < self.last_race_time {
            self.reset_for_car(car_index);
        }

        let paused = self.last_steps.is_some_and(|prev| prev == total_steps);
        self.last_steps = Some(total_steps);

        let dt = (race_time - self.last_race_time).clamp(0.0, 0.25);
        if race_time > self.last_race_time {
            self.last_race_time = race_time;
        }

        let throttle = sanitize(raw.control.throttle).clamp(0.0, 1.0);
        let brake = sanitize(raw.control.brake).clamp(0.0, 1.0);
        let handbrake = sanitize(raw.control.handbrake).clamp(0.0, 1.0);

        // Linear body-frame velocity in m/s (unit-independent of kph/mph game setting!)
        let surge_mps = sanitize(raw.car.velocities.surge);
        let sway_mps = sanitize(raw.car.velocities.sway);
        let vel_ground_mps = surge_mps.hypot(sway_mps);
        let raw_car_speed_kmh = sanitize(raw.car.speed).abs();
        let ground_speed_mps = if vel_ground_mps > 0.2 {
            vel_ground_mps
        } else {
            raw_car_speed_kmh / 3.6
        };
        let ground_speed_kmh = (ground_speed_mps * 3.6).min(360.0);

        // Adaptive per-car RPM normalization
        let rpm = sanitize(raw.car.engine.rpm).max(0.0);
        if rpm > self.peak_rpm && rpm < 14_000.0 {
            self.peak_rpm = rpm;
        }
        let rpm_norm = (rpm / self.peak_rpm.max(5000.0)).clamp(0.0, 1.0);

        // Lateral chassis drift scrub contribution (e.g., 4-wheel gravel slide)
        let drift_ratio = if ground_speed_mps > 4.0 {
            (sway_mps.abs() / ground_speed_mps).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut wheel_speed_kmh = [ground_speed_kmh; 4];
        let mut wheel_delta_kmh = [0.0f32; 4];
        let mut slip_pct = [0.0f32; 4];
        let mut susp_deflection_norm = [0.5f32; 4];
        let mut damper_vel = [0.0f32; 4];
        let mut impact_intensity = [0.0f32; 4];
        let mut wheel_airborne = [false; 4];

        let raw_susps = raw.car.suspensions;
        for i in 0..4 {
            let s = raw_susps[i];
            let w = &mut self.wheels[i];

            let defl = sanitize(s.spring_deflection);
            let strut_f = sanitize(s.strut_force);
            let spring_f = sanitize(s.spring_force);
            let pist_v = sanitize(s.damper.piston_velocity);
            let cur_seg = s.wheel.tire.current_segment & 0x07;

            // Exact physical airborne / unloaded detection via vertical strut + spring force
            let airborne = strut_f <= 45.0 && spring_f <= 45.0;
            wheel_airborne[i] = airborne;

            if defl > w.max_deflection_seen && defl < 0.8 {
                w.max_deflection_seen = defl;
            }
            susp_deflection_norm[i] = if airborne {
                0.02
            } else {
                // Blend normalized spring deflection with vertical load (~3200 N static corner weight)
                let defl_n = (defl / w.max_deflection_seen.max(0.15)).clamp(0.0, 1.0);
                let load_n = (strut_f / 6500.0).clamp(0.0, 1.0);
                (0.65 * defl_n + 0.35 * load_n).clamp(0.08, 1.0)
            };

            damper_vel[i] = pist_v.clamp(-12.0, 12.0);
            // Compression spikes (>0.35 m/s) drive Layer 2 impacts & HUD rail flash
            impact_intensity[i] = ((pist_v.max(0.0) - 0.30) / 2.2).clamp(0.0, 1.0);

            // Per-wheel rotational speed estimation via Tire::currentSegment_ (0..=7)
            if !paused {
                match w.last_seg {
                    None => {
                        w.last_seg = Some(cur_seg);
                        w.last_seg_change_time = race_time;
                        w.est_wheel_speed_mps = ground_speed_mps;
                    }
                    Some(prev_seg) => {
                        let step_fwd = (cur_seg + 8 - prev_seg) & 7;
                        let step_rev = (prev_seg + 8 - cur_seg) & 7;
                        let seg_steps = step_fwd.min(step_rev);

                        if seg_steps > 0 {
                            let seg_dt = (race_time - w.last_seg_change_time).max(0.0025);
                            w.last_seg = Some(cur_seg);
                            w.last_seg_change_time = race_time;

                            // Auto-calibrate tire segment arc length during clean rolling
                            let clean_rolling = !airborne
                                && ground_speed_mps > 7.0
                                && throttle < 0.30
                                && brake < 0.05
                                && handbrake < 0.05
                                && drift_ratio < 0.12
                                && seg_steps <= 2;
                            if clean_rolling {
                                let measured_seg_len =
                                    (ground_speed_mps * seg_dt) / (seg_steps as f32);
                                if (0.16..=0.36).contains(&measured_seg_len) {
                                    w.seg_length_m += 0.06 * (measured_seg_len - w.seg_length_m);
                                }
                            }

                            let inst_mps =
                                ((seg_steps as f32) * w.seg_length_m / seg_dt).clamp(0.0, 110.0);
                            w.est_wheel_speed_mps += 0.42 * (inst_mps - w.est_wheel_speed_mps);
                        } else {
                            // No segment transition yet: if stalled longer than expected -> lockup decay!
                            let since_change = (race_time - w.last_seg_change_time).max(0.0);
                            if ground_speed_mps > 2.0 {
                                let upper_bound_mps =
                                    (w.seg_length_m / since_change.max(0.004)).min(110.0);
                                if upper_bound_mps < w.est_wheel_speed_mps {
                                    w.est_wheel_speed_mps +=
                                        0.55 * (upper_bound_mps - w.est_wheel_speed_mps);
                                }
                            } else if dt > 0.0 {
                                w.est_wheel_speed_mps *= 0.8;
                            }
                        }
                    }
                }
            }

            let wspd_kmh = (w.est_wheel_speed_mps * 3.6).clamp(0.0, 400.0);
            wheel_speed_kmh[i] = wspd_kmh;
            let delta_kmh = wspd_kmh - ground_speed_kmh;
            wheel_delta_kmh[i] = delta_kmh;

            let raw_slip = if airborne || ground_speed_kmh < 4.0 && throttle < 0.15 {
                0.0
            } else {
                let denom = ground_speed_kmh.max(10.0);
                let long_slip = ((delta_kmh / denom) * 100.0).clamp(-100.0, 100.0);
                // Reinforce handbrake rear lockup cleanly if handbrake is pulled at speed
                let hb_lock = if i >= 2 && handbrake > 0.4 && ground_speed_kmh > 10.0 {
                    long_slip.min(-handbrake * 85.0)
                } else {
                    long_slip
                };
                // Blend subtle lateral drift scrub when sliding sideways with low longitudinal slip
                if drift_ratio > 0.18 && hb_lock.abs() < drift_ratio * 65.0 {
                    let sign = if brake > 0.25 { -1.0 } else { 1.0 };
                    sign * (drift_ratio * 65.0)
                } else {
                    hb_lock
                }
            };

            w.smooth_slip_pct += 0.35 * (raw_slip - w.smooth_slip_pct);
            slip_pct[i] = w.smooth_slip_pct.clamp(-100.0, 100.0);
        }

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
            surface: [self.stage_surface; 4],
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

/// Non-blocking / timeout UDP receiver for RBR NGP with built-in zero-copy UDP Relay Forwarder.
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
        socket.set_read_timeout(Some(Duration::from_millis(25)))?;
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

    pub fn set_stage_surface(&mut self, surface: SurfaceType) {
        self.parser_state.stage_surface = surface;
    }

    /// Polls for the next RBR NGP datagram, forwards raw bytes to all relay targets,
    /// and auto-idles cleanly if >150 ms elapses without a packet.
    pub fn poll(&mut self) -> (TelemetrySnapshot, Option<Vec<u8>>) {
        match self.socket.recv_from(&mut self.rx_buf) {
            Ok((n, _src)) => {
                let raw = &self.rx_buf[..n];
                for target in &self.relay_targets {
                    let _ = self.socket.send_to(raw, target);
                }
                if let Some(snap) = self.parser_state.update(raw) {
                    self.last_packet_at = Some(Instant::now());
                    self.last_snapshot = snap;
                    return (snap, Some(raw.to_vec()));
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
        (self.last_snapshot, None)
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
        assert_eq!(offset_of!(RawTelemetryData, stage) + offset_of!(RawStage, race_time), 12);
        assert_eq!(offset_of!(RawTelemetryData, control) + offset_of!(RawControl, throttle), 28);
        assert_eq!(offset_of!(RawTelemetryData, control) + offset_of!(RawControl, brake), 32);
        assert_eq!(offset_of!(RawTelemetryData, car) + offset_of!(RawCar, speed), 60);
        assert_eq!(offset_of!(RawTelemetryData, car) + offset_of!(RawCar, velocities), 88);
        assert_eq!(offset_of!(RawTelemetryData, car) + offset_of!(RawCar, engine), 136);
        assert_eq!(offset_of!(RawTelemetryData, car) + offset_of!(RawCar, suspensions), 152);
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
    fn detects_front_lockup_and_rear_wheelspin_from_tire_segments() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.car.index = 7;
        raw.car.velocities.surge = 25.0; // 90 km/h (segment period @ 0.25m = 10 ms)
        raw.control.brake = 0.7;
        for i in 0..4 {
            raw.car.suspensions[i].strut_force = 3200.0;
            raw.car.suspensions[i].spring_deflection = 0.11;
        }

        let mut last = TelemetrySnapshot::default();
        // Simulate 200 ms at 200 Hz (5 ms ticks):
        // FL locked (seg stays 0), FR rolling normally (1 seg / 10 ms), RL spinning 2x (1 seg / 5 ms)
        for tick in 0..40u32 {
            raw.total_steps = tick + 1;
            raw.stage.race_time = tick as f32 * 0.005;
            raw.car.suspensions[0].wheel.tire.current_segment = 0; // FL locked!
            raw.car.suspensions[1].wheel.tire.current_segment = (tick / 2) & 7; // FR ~90 km/h
            raw.car.suspensions[2].wheel.tire.current_segment = tick & 7; // RL ~180 km/h spin!
            raw.car.suspensions[3].wheel.tire.current_segment = (tick / 2) & 7;
            last = st.update(&to_bytes(&raw)).unwrap();
        }

        assert!(
            last.slip_pct[0] < -40.0,
            "FL lockup expected <-40%, got {}",
            last.slip_pct[0]
        );
        assert!(
            last.slip_pct[1].abs() < 15.0,
            "FR normal rolling expected near 0%, got {}",
            last.slip_pct[1]
        );
        assert!(
            last.slip_pct[2] > 40.0,
            "RL wheelspin expected >+40%, got {}",
            last.slip_pct[2]
        );
    }

    #[test]
    fn detects_airborne_wheel_from_zero_strut_force() {
        let mut st = NgpTelemetryState::default();
        let mut raw = zero_raw_packet();
        raw.total_steps = 10;
        raw.stage.race_time = 1.0;
        raw.car.velocities.surge = 30.0;
        raw.car.suspensions[0].strut_force = 0.0;
        raw.car.suspensions[0].spring_force = 0.0;
        raw.car.suspensions[1].strut_force = 3400.0;

        let snap = st.update(&to_bytes(&raw)).unwrap();
        assert!(snap.wheel_airborne[0], "FL should be detected airborne");
        assert!(!snap.wheel_airborne[1], "FR should be grounded");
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
}
