//! Richard Burns Rally (NGP / RallySimFans) UDP Telemetry receiver, UDP relay, and parser.
//!
//! Default UDP port: `6776`, little-endian 664-byte packet matching
//! `Plugins/PhysicsNG/sdk/rbr.telemetry.data.TelemetryData.h`.

use crate::snapshot::{GameId, SurfaceType, TelemetrySnapshot};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

pub const DEFAULT_RBR_PORT: u16 = 6776;
pub const NGP_PACKET_SIZE: usize = 664;

fn read_i32_le(buf: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap_or([0; 4]))
}

fn read_f32_le(buf: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap_or([0; 4]))
}

/// Decodes a 664-byte RBR NGP UDP packet into a normalized [`TelemetrySnapshot`].
///
/// NOTE: Core offsets (`TotalSteps=0`, `ControlThrottle=28`, `ControlBrake=32`, `Car.Speed`,
/// per-wheel `Suspension`/`Wheel` blocks) will be cross-verified verbatim against the local
/// `Plugins/PhysicsNG/sdk/rbr.telemetry.data.TelemetryData.h` once RBR finishes installing.
pub fn parse_rbr_ngp_packet(
    buf: &[u8],
    prev_steps: Option<i32>,
    prev_snapshot: &TelemetrySnapshot,
) -> Option<TelemetrySnapshot> {
    if buf.len() < NGP_PACKET_SIZE {
        return None;
    }

    let total_steps = read_i32_le(buf, 0);
    let paused = prev_steps.is_some_and(|p| p == total_steps);

    // Control inputs (NGP Control struct starting at byte 24/28)
    let throttle = read_f32_le(buf, 28).clamp(0.0, 1.0);
    let brake = read_f32_le(buf, 32).clamp(0.0, 1.0);

    // Car.Speed (m/s or km/h depending on NGP SDK — sanitized cleanly)
    let speed_raw = read_f32_le(buf, 68);
    let ground_speed_kmh = if speed_raw.is_finite() {
        speed_raw.abs().min(350.0)
    } else {
        0.0
    };

    // Engine RPM (normalized against 8000 RPM fallback until car-specific redline is wired)
    let rpm_raw = read_f32_le(buf, 160);
    let rpm_norm = if rpm_raw.is_finite() && rpm_raw > 0.0 {
        (rpm_raw / 8000.0).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Per-corner Suspension blocks (4 corners, 124 bytes each starting at offset 168 in NGP6/7)
    // Exact sub-offsets are validated against TelemetryData.h in Phase 4.
    let mut wheel_speed_kmh = [ground_speed_kmh; 4];
    let mut slip_pct = [0.0f32; 4];
    let mut wheel_delta_kmh = [0.0f32; 4];
    let mut susp_deflection_norm = [0.5f32; 4];
    let mut damper_vel = [0.0f32; 4];
    let mut impact_intensity = [0.0f32; 4];
    let mut wheel_airborne = [false; 4];

    const SUSP_BASE: usize = 168;
    const SUSP_STRIDE: usize = 124;

    for i in 0..4 {
        let base = SUSP_BASE + i * SUSP_STRIDE;
        if base + SUSP_STRIDE > buf.len() {
            break;
        }
        let spring_deflection = read_f32_le(buf, base);
        let piston_vel = read_f32_le(buf, base + 24);
        let wheel_spd = read_f32_le(buf, base + 56);

        if spring_deflection.is_finite() {
            let norm = (spring_deflection / 0.25).clamp(0.0, 1.0);
            susp_deflection_norm[i] = norm;
            wheel_airborne[i] = norm < 0.04;
        }
        if piston_vel.is_finite() {
            damper_vel[i] = piston_vel.clamp(-10.0, 10.0);
            impact_intensity[i] = ((piston_vel.max(0.0) - 0.35) / 2.2).clamp(0.0, 1.0);
        }
        if wheel_spd.is_finite() {
            let wspd_kmh = wheel_spd.abs().min(400.0);
            wheel_speed_kmh[i] = wspd_kmh;
            let delta = wspd_kmh - ground_speed_kmh;
            wheel_delta_kmh[i] = delta;
            let denom = ground_speed_kmh.max(8.0);
            slip_pct[i] = ((delta / denom) * 100.0).clamp(-100.0, 100.0);
        }
    }

    Some(TelemetrySnapshot {
        game_id: GameId::RbrNgp,
        frame_counter: prev_snapshot.frame_counter.wrapping_add(1),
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
        surface: [SurfaceType::Gravel; 4],
        rpm_norm,
        throttle,
        brake,
    })
}

/// Non-blocking / timeout UDP receiver for RBR NGP with built-in zero-copy UDP Relay Forwarder.
pub struct RbrNgpReceiver {
    socket: UdpSocket,
    relay_targets: Vec<SocketAddr>,
    last_steps: Option<i32>,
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
            last_steps: None,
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

    /// Polls for the next RBR NGP datagram, forwards raw bytes to all relay targets,
    /// and auto-idles cleanly if >150 ms elapses without a packet.
    pub fn poll(&mut self) -> (TelemetrySnapshot, Option<Vec<u8>>) {
        match self.socket.recv_from(&mut self.rx_buf) {
            Ok((n, _src)) => {
                let raw = &self.rx_buf[..n];
                for target in &self.relay_targets {
                    let _ = self.socket.send_to(raw, target);
                }
                if let Some(snap) = parse_rbr_ngp_packet(raw, self.last_steps, &self.last_snapshot)
                {
                    self.last_steps = Some(read_i32_le(raw, 0));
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

    #[test]
    fn udp_relay_forwards_raw_datagram_on_loopback() {
        let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
        sink.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let sink_addr = sink.local_addr().unwrap();

        let mut rx = RbrNgpReceiver::bind(0, vec![sink_addr]).unwrap();
        let rx_addr = rx.socket.local_addr().unwrap();

        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut pkt = [0u8; NGP_PACKET_SIZE];
        pkt[0..4].copy_from_slice(&42i32.to_le_bytes());
        pkt[28..32].copy_from_slice(&0.75f32.to_le_bytes());
        tx.send_to(&pkt, rx_addr).unwrap();

        let (snap, raw) = rx.poll();
        assert!(raw.is_some());
        assert!((snap.throttle - 0.75).abs() < 1e-4);

        let mut relayed = [0u8; 1024];
        let (n, _) = sink.recv_from(&mut relayed).unwrap();
        assert_eq!(n, NGP_PACKET_SIZE);
        assert_eq!(&relayed[0..4], &42i32.to_le_bytes());
    }
}
