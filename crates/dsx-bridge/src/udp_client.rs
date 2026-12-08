//! Legacy DSX protocol 2 / v3 UDP client (`127.0.0.1:6969` or `%LOCALAPPDATA%\DSX\DSX_UDP_PortNumber.txt`).
//!
//! Uses modern DSX v3.1+ trigger modes (`20..=26`) + `Type=10` Haptics presets and avoids
//! the DualSenseY v2 WAV-loop deadlock instructions (`type=20/21`) completely.

use crate::{
    DEFAULT_MOD_ID, DsxError,
    models::{Instruction, Packet, ServerResponse, build_reset, build_status},
};
use std::net::{ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const DEFAULT_DSX_UDP_PORT: u16 = 6969;

/// Returns the path to DSX's auto-written UDP port file (`%LOCALAPPDATA%\DSX\DSX_UDP_PortNumber.txt`).
pub fn dsx_udp_port_file_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
    Some(
        PathBuf::from(base)
            .join("DSX")
            .join("DSX_UDP_PortNumber.txt"),
    )
}

/// Parses a DSX UDP port file's text contents (tolerates whitespace and optional UTF-8 BOM).
pub fn parse_dsx_udp_port(contents: &str) -> Option<u16> {
    let trimmed = contents.trim_start_matches('\u{feff}').trim();
    let port: u16 = trimmed.parse().ok()?;
    (port > 0).then_some(port)
}

/// Reads the active DSX UDP port from `%LOCALAPPDATA%\DSX\DSX_UDP_PortNumber.txt`, if present and valid.
pub fn read_dsx_udp_port_file() -> Option<u16> {
    let path = dsx_udp_port_file_path()?;
    let contents = std::fs::read_to_string(path).ok()?;
    parse_dsx_udp_port(&contents)
}

/// Builds an ordered, deduplicated list of candidate DSX UDP ports to probe.
///
/// If `configured_port` differs from `DEFAULT_DSX_UDP_PORT` (6969), it is tried first,
/// followed by `file_port` (if present), then `6969`. When `configured_port` is the
/// default `6969` (or `0`), `file_port` is tried first so user-configured ports in
/// `DSX_UDP_PortNumber.txt` take precedence before falling back to `6969`.
pub fn candidate_dsx_udp_ports_with_override(
    configured_port: u16,
    file_port: Option<u16>,
) -> Vec<u16> {
    let mut ports = Vec::with_capacity(3);
    let mut push_unique = |p: u16| {
        if p > 0 && !ports.contains(&p) {
            ports.push(p);
        }
    };

    if configured_port != 0 && configured_port != DEFAULT_DSX_UDP_PORT {
        push_unique(configured_port);
        if let Some(fp) = file_port {
            push_unique(fp);
        }
        push_unique(DEFAULT_DSX_UDP_PORT);
    } else {
        if let Some(fp) = file_port {
            push_unique(fp);
        }
        push_unique(DEFAULT_DSX_UDP_PORT);
    }
    ports
}

/// Returns candidate DSX UDP ports using `%LOCALAPPDATA%\DSX\DSX_UDP_PortNumber.txt` and `configured_port`.
pub fn candidate_dsx_udp_ports(configured_port: u16) -> Vec<u16> {
    candidate_dsx_udp_ports_with_override(configured_port, read_dsx_udp_port_file())
}

pub struct DsxLegacyUdpClient {
    socket: UdpSocket,
    host: String,
    port: u16,
    target: String,
    pub mod_id: String,
    pub app_id: Option<u32>,
    last_packet_sent: Instant,
    last_haptic_or_rumble: Instant,
}

impl DsxLegacyUdpClient {
    pub fn new(host: &str, port: u16) -> Result<Self, DsxError> {
        let target = format!("{host}:{port}");
        let mut addrs: Vec<_> = target.to_socket_addrs()?.collect();
        // Prefer IPv4 loopback (127.0.0.1) over IPv6 (::1) when resolving "localhost",
        // because DSX binds IPv4 UDP sockets by default.
        addrs.sort_by_key(|a| a.is_ipv6());
        let resolved = addrs.into_iter().next().ok_or_else(|| {
            DsxError::Unavailable(format!("Could not resolve DSX UDP address {target}"))
        })?;
        let bind_addr = if resolved.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let socket = UdpSocket::bind(bind_addr)?;
        socket.set_read_timeout(Some(Duration::from_millis(60)))?;
        // Connecting the UDP socket surfaces ICMP Port Unreachable immediately on both
        // Windows (WSAECONNRESET 10054) and Linux (ECONNREFUSED) instead of waiting for timeout.
        socket.connect(resolved)?;

        let now = Instant::now();
        Ok(Self {
            socket,
            host: host.to_string(),
            port,
            target,
            mod_id: DEFAULT_MOD_ID.to_string(),
            app_id: None,
            last_packet_sent: now,
            last_haptic_or_rumble: now - Duration::from_secs(1),
        })
    }

    /// Connects to `host:port` and requires a valid `ServerResponse` to `GetDSXStatus`.
    pub fn connect_and_probe(host: &str, port: u16) -> Result<(Self, ServerResponse), DsxError> {
        let mut client = Self::new(host, port)?;
        match client.get_status()? {
            Some(resp) => Ok((client, resp)),
            None => Err(DsxError::Unavailable(format!(
                "DSX UDP ({host}:{port}) timed out waiting for status response"
            ))),
        }
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns true if the 20 ms (50 Hz) DSX rate-limit window for `Rumble`/`Haptics` has elapsed.
    pub fn can_send_haptic_or_rumble(&self) -> bool {
        self.last_haptic_or_rumble.elapsed() >= Duration::from_millis(22)
    }

    /// Returns true if a periodic `GetDSXStatus` poll should be sent to renew leases and refresh `Devices[]`.
    pub fn needs_keepalive(&self) -> bool {
        self.last_packet_sent.elapsed() >= Duration::from_secs(3)
    }

    pub fn send_instructions(
        &mut self,
        instructions: Vec<Instruction>,
    ) -> Result<Option<ServerResponse>, DsxError> {
        let touches_haptic = instructions
            .iter()
            .any(|i| i.instruction_type == 9 || i.instruction_type == 10);

        let packet = Packet {
            mod_id: Some(self.mod_id.clone()),
            app_id: self.app_id,
            instructions,
        };
        let payload = serde_json::to_vec(&packet)?;
        self.socket.send(&payload)?;
        if touches_haptic {
            self.last_haptic_or_rumble = Instant::now();
        }

        let mut buf = [0u8; 8192];
        match self.socket.recv(&mut buf) {
            Ok(n) => {
                let resp: ServerResponse = serde_json::from_slice(&buf[..n])?;
                self.last_packet_sent = Instant::now();
                Ok(Some(resp))
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Ok(None)
            }
            Err(e) => Err(DsxError::Io(e)),
        }
    }

    pub fn get_status(&mut self) -> Result<Option<ServerResponse>, DsxError> {
        self.send_instructions(vec![build_status()])
    }

    pub fn reset_to_user_settings(&mut self, controller_index: i32) -> Result<(), DsxError> {
        let _ = self.send_instructions(vec![build_reset(controller_index)])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn parses_dsx_udp_port_file_contents() {
        assert_eq!(parse_dsx_udp_port("6969"), Some(6969));
        assert_eq!(parse_dsx_udp_port("\u{feff} 7012\r\n"), Some(7012));
        assert_eq!(parse_dsx_udp_port("0\n"), None);
        assert_eq!(parse_dsx_udp_port("not-a-port"), None);
        assert_eq!(parse_dsx_udp_port("  "), None);
    }

    #[test]
    fn builds_ordered_candidate_port_list() {
        assert_eq!(
            candidate_dsx_udp_ports_with_override(6969, None),
            vec![6969]
        );
        assert_eq!(
            candidate_dsx_udp_ports_with_override(6969, Some(6970)),
            vec![6970, 6969]
        );
        assert_eq!(
            candidate_dsx_udp_ports_with_override(6969, Some(6969)),
            vec![6969]
        );
        assert_eq!(
            candidate_dsx_udp_ports_with_override(7001, Some(6970)),
            vec![7001, 6970, 6969]
        );
        assert_eq!(
            candidate_dsx_udp_ports_with_override(0, Some(6970)),
            vec![6970, 6969]
        );
    }

    #[test]
    fn connect_and_probe_rejects_closed_port_and_accepts_mock_server() {
        // Bind an ephemeral port and immediately drop it to obtain a closed local port.
        let closed_port = {
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            sock.local_addr().unwrap().port()
        };
        let err = DsxLegacyUdpClient::connect_and_probe("127.0.0.1", closed_port)
            .err()
            .expect("closed UDP port must fail probe");
        assert!(matches!(err, DsxError::Io(_) | DsxError::Unavailable(_)));

        // Spin up a minimal mock DSX UDP responder.
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let (n, peer) = server.recv_from(&mut buf).unwrap();
            let pkt: Packet = serde_json::from_slice(&buf[..n]).unwrap();
            assert_eq!(pkt.instructions[0].instruction_type, 0);
            let reply = br#"{
              "Status": "DSX Received Instructions",
              "isControllerConnected": true,
              "BatteryLevel": 75,
              "Devices": [{
                "Index": 0,
                "DeviceType": "DualSenseEdge",
                "ConnectionType": "Bluetooth",
                "BatteryLevel": 75,
                "IsSupportAT": true,
                "IsSupportHaptics": true
              }],
              "Diagnostics": []
            }"#;
            server.send_to(reply, peer).unwrap();
        });

        let (client, resp) = DsxLegacyUdpClient::connect_and_probe("127.0.0.1", port).unwrap();
        assert_eq!(client.port(), port);
        assert!(resp.is_controller_connected);
        assert_eq!(resp.devices.len(), 1);
        assert!(resp.devices[0].is_bluetooth());
        handle.join().unwrap();
    }
}
