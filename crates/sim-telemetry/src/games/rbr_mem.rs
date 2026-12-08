//! RBR 1.02 SSE + NGP 7 internal FFB & continuous wheel-speed bridge.
//!
//! Supports two zero-patch, read-only data paths into StagePulse:
//! 1. **Primary (Cross-Platform, Zero OS Privileges): `StagePulsePlugin.dll` UDP bridge (`:6777`)**
//!    A tiny passive 32-bit Windows RBR plugin dropped into `RBR/Plugins/` that reads
//!    `car + 0xAEC` (raw steering-column torque Nm), `*(car + 0x34) + 0x44A0` (`ForceFeedbackSensitivity`),
//!    and `wheel[i] + 0xEA0` / `+ 0xEBC` (continuous wheel angular velocity `rad/s` & contact flag)
//!    via `ReadProcessMemory(GetCurrentProcess(), ...)` and streams 44-byte `SPFB` UDP datagrams to
//!    `127.0.0.1:6777`. Works on both Windows and Linux/Proton without touching `ptrace_scope`.
//! 2. **Automatic Linux Fallback: `process_vm_readv` external memory reader (`RbrMemReader`)**
//!    Used automatically on Linux if no `:6777` plugin packets are arriving and the kernel allows
//!    read-only inspection (`ptrace_scope=0` or `CAP_SYS_PTRACE`).
//!
//! If neither path is active, StagePulse falls back seamlessly to pure-UDP 8-segment wheel speed
//! and bicycle-model understeer estimation.

use std::io::BufRead;
use std::net::UdpSocket;
use std::path::Path;
use std::time::{Duration, Instant};

use tracing::info;
#[cfg(target_os = "linux")]
use tracing::warn;

/// Default localhost UDP port for `StagePulsePlugin.dll` (`SPFB` packets).
pub const DEFAULT_RBR_FFB_PORT: u16 = 6777;
/// 4-byte ASCII header of `StagePulsePlugin.dll` UDP packets.
pub const SPFB_MAGIC: [u8; 4] = *b"SPFB";
/// Current `SPFB` binary packet version (v2 adds exact per-wheel RBR surface type IDs).
pub const SPFB_VERSION: u32 = 2;
/// Wire size of legacy `SPFB` v1 datagrams (without per-wheel surface IDs).
pub const SPFB_V1_PACKET_SIZE: usize = 44;
/// Exact packed wire size of `StagePulseFfbPacket` (v2) in bytes.
pub const SPFB_PACKET_SIZE: usize = 48;
/// Sentinel value when a wheel's RBR surface material ID is unknown or airborne.
pub const RBR_SURFACE_UNKNOWN: u8 = 0xFF;

/// Exact `#pragma pack(push, 1)` mirror of `StagePulseFfbPacket` (v2) emitted by `StagePulsePlugin.dll`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RawSpfbPacket {
    pub magic: [u8; 4],
    pub version: u32,
    pub seq: u32,
    pub ffb_torque_nm: f32,
    pub ffb_sens: f32,
    pub ffb_norm: f32,
    pub wheel_omega: [f32; 4],
    pub wheel_contact: [u8; 4],
    /// Per-wheel RBR material `Type` enum (`0..=5`) or [`RBR_SURFACE_UNKNOWN`] (`0xFF`).
    pub wheel_surface: [u8; 4],
}

const _: () = assert!(std::mem::size_of::<RawSpfbPacket>() == SPFB_PACKET_SIZE);

/// Decodes a `StagePulsePlugin.dll` (`SPFB` v1 44-byte or v2 48-byte) UDP datagram into [`RbrMemSample`].
pub fn decode_spfb_packet(buf: &[u8]) -> Option<RbrMemSample> {
    if buf.len() < SPFB_V1_PACKET_SIZE || &buf[0..4] != &SPFB_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if version != 1 && version != SPFB_VERSION {
        return None;
    }
    let ffb_torque_nm = sanitize_f32(f32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]));
    let ffb_sens = sanitize_f32(f32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]));
    let raw_norm = sanitize_f32(f32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]));
    let ffb_norm = if raw_norm != 0.0 || ffb_torque_nm == 0.0 {
        raw_norm.clamp(-1.0, 1.0)
    } else {
        compute_ngp_ffb_norm(ffb_torque_nm, ffb_sens)
    };
    let mut wheels = [RbrWheelMemSample::default(); 4];
    for i in 0..4 {
        let o = 24 + i * 4;
        wheels[i].omega = sanitize_f32(f32::from_le_bytes([
            buf[o],
            buf[o + 1],
            buf[o + 2],
            buf[o + 3],
        ]));
        wheels[i].in_contact = u8::from(buf[40 + i] != 0);
        wheels[i].surface_type = if version >= 2 && buf.len() >= SPFB_PACKET_SIZE {
            buf[44 + i]
        } else {
            RBR_SURFACE_UNKNOWN
        };
    }
    Some(RbrMemSample {
        ffb_torque_nm,
        ffb_sens,
        ffb_norm,
        wheels,
    })
}

/// Encodes an [`RbrMemSample`] into a 48-byte `SPFB` v2 wire packet (primarily for tests/tools).
pub fn encode_spfb_packet(sample: &RbrMemSample, seq: u32) -> [u8; SPFB_PACKET_SIZE] {
    let raw = RawSpfbPacket {
        magic: SPFB_MAGIC,
        version: SPFB_VERSION,
        seq,
        ffb_torque_nm: sample.ffb_torque_nm,
        ffb_sens: sample.ffb_sens,
        ffb_norm: sample.ffb_norm,
        wheel_omega: [
            sample.wheels[0].omega,
            sample.wheels[1].omega,
            sample.wheels[2].omega,
            sample.wheels[3].omega,
        ],
        wheel_contact: [
            sample.wheels[0].in_contact,
            sample.wheels[1].in_contact,
            sample.wheels[2].in_contact,
            sample.wheels[3].in_contact,
        ],
        wheel_surface: [
            sample.wheels[0].surface_type,
            sample.wheels[1].surface_type,
            sample.wheels[2].surface_type,
            sample.wheels[3].surface_type,
        ],
    };
    // SAFETY: `RawSpfbPacket` is packed with exact size == `SPFB_PACKET_SIZE`.
    unsafe { std::mem::transmute_copy(&raw) }
}

#[inline]
fn sanitize_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Fixed 32-bit virtual address of `CCar* dword_8EF660` in `RichardBurnsRally_SSE.exe` (non-ASLR,
/// base `0x00400000`, verified against both `RichardBurnsRally_SSE.exe` and `NGP.dll`).
pub const RBR_CAR_PTR_VA: usize = 0x008E_F660;
#[cfg(target_os = "linux")]
const RBR_PHYS_MGR_PTR_VA: usize = 0x0165_9B70;
#[cfg(target_os = "linux")]
const OFF_PHYS_MAT_TABLE: usize = 0x0024;
#[cfg(target_os = "linux")]
const OFF_MAT_TABLE_BASE: usize = 0x0018;
#[cfg(target_os = "linux")]
const MAT_ENTRY_STRIDE: usize = 352;
#[cfg(target_os = "linux")]
const OFF_MAT_ACTIVE_FLAG: usize = 356;
#[cfg(target_os = "linux")]
const OFF_MAT_DATA_BASE: usize = 12;
#[cfg(target_os = "linux")]
const OFF_MAT_SURFACE_TYPE: usize = 0x0148;

#[cfg(target_os = "linux")]
const OFF_CAR_CFG_PTR: usize = 0x0034;
#[cfg(target_os = "linux")]
const OFF_CAR_WHEEL_PTRS: usize = 0x0470; // 4 x u32 [LF, RF, LB, RB]
#[cfg(target_os = "linux")]
const OFF_CAR_FFB_TORQUE_NM: usize = 0x0AEC; // speed-smoothed raw steering column torque (Nm)
#[cfg(target_os = "linux")]
const OFF_CFG_FFB_SENS: usize = 0x44A0; // ForceFeedbackSensitivity

#[cfg(target_os = "linux")]
const OFF_WHEEL_TIRE_PTR: usize = 0x0AA0; // 2720
#[cfg(target_os = "linux")]
const OFF_WHEEL_MAT1_ID: usize = 0x0C04; // 3076: ground contact material 1 ID
#[cfg(target_os = "linux")]
const OFF_WHEEL_OMEGA: usize = 0x0EA0; // 3744: continuous angular velocity (rad/s)
#[cfg(target_os = "linux")]
const OFF_WHEEL_IN_CONTACT: usize = 0x0EBC; // 3772: wheel ground contact flag (0/1)

#[cfg(target_os = "linux")]
const OFF_TIRE_CONTACT_OUT_PTR: usize = 0x0014; // 20: contact output struct*
#[cfg(target_os = "linux")]
const OFF_TIRE_GRIP: usize = 0x01E8; // 488: friction-scaled load/grip
#[cfg(target_os = "linux")]
const OFF_TIRE_FCOMB: usize = 0x0388; // 904: combined tire contact magnitude
#[cfg(target_os = "linux")]
const OFF_TIRE_TLONG: usize = 0x03C8; // 968: longitudinal tire torque
#[cfg(target_os = "linux")]
const OFF_TIRE_MU: usize = 0x04BC; // 1212: effective surface friction mu

#[cfg(target_os = "linux")]
const OFF_CONTACT_OUT_FLAG: usize = 0x000C; // 12: tire contact active flag (0/1)
#[cfg(target_os = "linux")]
const OFF_CONTACT_OUT_FX: usize = 0x0040; // 64: longitudinal contact output
#[cfg(target_os = "linux")]
const OFF_CONTACT_OUT_FY: usize = 0x0044; // 68: lateral contact output

/// Per-wheel persistent physics state read from RBR memory (`[FL, FR, RL, RR]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RbrWheelMemSample {
    /// Continuous wheel angular velocity in `rad/s` (`wheel + 0xEA0`, unquantized).
    pub omega: f32,
    /// Ground contact flag (`0` = airborne, `1` = touching ground).
    pub in_contact: u8,
    /// RBR ground material `Type` enum (`0`=Rough/Water, `1`=Gravel, `2`=Tarmac,
    /// `3`=Snow/Ice, `4`=Dirt, `5`=Grass), or [`RBR_SURFACE_UNKNOWN`] (`0xFF`) if unknown/airborne.
    pub surface_type: u8,
    /// Longitudinal contact output (`*(tire + 0x14) + 0x40`).
    pub fx: f32,
    /// Lateral contact output (`*(tire + 0x14) + 0x44`).
    pub fy: f32,
    /// Effective surface friction coefficient `mu` (`tire + 0x4BC`).
    pub mu: f32,
    /// Friction-scaled tire grip/load state (`tire + 0x1E8`).
    pub grip: f32,
    /// Combined tire contact force/slip output (`tire + 0x388`).
    pub fcomb: f32,
    /// Longitudinal tire reaction torque (`tire + 0x3C8`).
    pub tlong: f32,
}

impl Default for RbrWheelMemSample {
    fn default() -> Self {
        Self {
            omega: 0.0,
            in_contact: 0,
            surface_type: RBR_SURFACE_UNKNOWN,
            fx: 0.0,
            fy: 0.0,
            mu: 0.0,
            grip: 0.0,
            fcomb: 0.0,
            tlong: 0.0,
        }
    }
}

/// Snapshot of car-level FFB torque + all 4 wheels read from `RichardBurnsRally_SSE.exe`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RbrMemSample {
    /// Raw unclipped steering-column torque in Nm (`car + 0xAEC`).
    pub ffb_torque_nm: f32,
    /// Active `ForceFeedbackSensitivity` (`*(car + 0x34) + 0x44A0`).
    pub ffb_sens: f32,
    /// Exact NGP compressed DirectInput FFB scalar in `-1.0..=1.0` (`NGP.dll` `sub_100421D0`).
    pub ffb_norm: f32,
    /// Per-wheel memory snapshot in StagePulse order `[FL, FR, RL, RR]`.
    pub wheels: [RbrWheelMemSample; 4],
}

/// Exact NGP non-linear FFB compression formula (`NGP.dll` `sub_100421D0`):
/// `sign(torque) * (1.0 - 0.975^(|torque| * 100.0 / ffb_sens))`.
pub fn compute_ngp_ffb_norm(torque_nm: f32, ffb_sens: f32) -> f32 {
    if !torque_nm.is_finite() || torque_nm == 0.0 || !ffb_sens.is_finite() || ffb_sens <= 1e-4 {
        return 0.0;
    }
    let exp = (torque_nm.abs() as f64) * 100.0 / (ffb_sens as f64);
    let mag = (1.0 - 0.975_000_023_841_857_9_f64.powf(exp)).clamp(0.0, 1.0) as f32;
    if torque_nm < 0.0 { -mag } else { mag }
}

/// CSV header for the synchronized `.ffb.csv` sidecar written alongside `.simrec` and `.imu.csv`.
pub const FFB_CSV_HEADER: &str = "\
timestamp_ms,total_steps,ffb_torque_nm,ffb_sens,ffb_norm,\
fl_omega,fl_contact,fl_fx,fl_fy,fl_mu,fl_grip,fl_fcomb,fl_tlong,\
fr_omega,fr_contact,fr_fx,fr_fy,fr_mu,fr_grip,fr_fcomb,fr_tlong,\
rl_omega,rl_contact,rl_fx,rl_fy,rl_mu,rl_grip,rl_fcomb,rl_tlong,\
rr_omega,rr_contact,rr_fx,rr_fy,rr_mu,rr_grip,rr_fcomb,rr_tlong,\
fl_surf,fr_surf,rl_surf,rr_surf";

impl RbrMemSample {
    /// Formats one CSV row matching [`FFB_CSV_HEADER`].
    pub fn write_csv_row(
        &self,
        out: &mut impl std::io::Write,
        timestamp_ms: u64,
        total_steps: u32,
    ) -> std::io::Result<()> {
        write!(
            out,
            "{timestamp_ms},{total_steps},{:.5},{:.3},{:.5}",
            self.ffb_torque_nm, self.ffb_sens, self.ffb_norm
        )?;
        for w in &self.wheels {
            write!(
                out,
                ",{:.4},{},{:.5},{:.5},{:.5},{:.4},{:.5},{:.4}",
                w.omega, w.in_contact, w.fx, w.fy, w.mu, w.grip, w.fcomb, w.tlong
            )?;
        }
        writeln!(
            out,
            ",{},{},{},{}",
            self.wheels[0].surface_type,
            self.wheels[1].surface_type,
            self.wheels[2].surface_type,
            self.wheels[3].surface_type
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RbrMemStatus {
    Disconnected,
    PermissionDenied,
    Attached(i32),
}

/// Active data source for RBR's internal raw FFB torque & continuous 4-wheel `omega`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RbrFfbSource {
    #[default]
    Disconnected,
    /// Passive `StagePulsePlugin.dll` streaming 44-byte `SPFB` packets over localhost UDP.
    PluginUdp(u16),
    /// Linux `process_vm_readv` fallback attached to `RichardBurnsRally_SSE.exe`.
    ProcessMemory(i32),
}

impl RbrFfbSource {
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Disconnected)
    }

    pub fn short_label(self) -> String {
        match self {
            Self::Disconnected => "RBR Bridge: Off".to_string(),
            Self::PluginUdp(p) => format!("RBR Plugin :{p}"),
            Self::ProcessMemory(pid) => format!("RBR MemTap ({pid})"),
        }
    }
}

/// Non-blocking UDP receiver for `StagePulsePlugin.dll` (`SPFB` v1 packets on port `6777`).
pub struct RbrFfbUdpReceiver {
    socket: UdpSocket,
    port: u16,
    rx_buf: [u8; 256],
    last_sample: Option<RbrMemSample>,
    last_packet_at: Option<Instant>,
    logged_connected: bool,
}

impl RbrFfbUdpReceiver {
    pub fn bind(port: u16) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(("0.0.0.0", port))?;
        socket.set_nonblocking(true)?;
        let actual_port = socket.local_addr().map(|a| a.port()).unwrap_or(port);
        Ok(Self {
            socket,
            port: actual_port,
            rx_buf: [0u8; 256],
            last_sample: None,
            last_packet_at: None,
            logged_connected: false,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Drains any queued `SPFB` UDP packets and returns the latest fresh sample (`<= 120 ms` old).
    pub fn poll_latest(&mut self) -> Option<RbrMemSample> {
        for _ in 0..64 {
            match self.socket.recv_from(&mut self.rx_buf) {
                Ok((n, _)) => {
                    if let Some(sample) = decode_spfb_packet(&self.rx_buf[..n]) {
                        if !self.logged_connected {
                            info!(
                                "Connected to StagePulsePlugin.dll UDP bridge on port {}",
                                self.port
                            );
                            self.logged_connected = true;
                        }
                        self.last_sample = Some(sample);
                        self.last_packet_at = Some(Instant::now());
                    }
                }
                Err(_) => break,
            }
        }
        if self
            .last_packet_at
            .is_some_and(|t| t.elapsed() <= Duration::from_millis(120))
        {
            self.last_sample
        } else {
            if self.logged_connected
                && self
                    .last_packet_at
                    .is_some_and(|t| t.elapsed() > Duration::from_secs(3))
            {
                self.logged_connected = false;
            }
            None
        }
    }
}

/// Unified RBR FFB & continuous wheel-`omega` bridge.
///
/// Prefers `StagePulsePlugin.dll` UDP (`:6777`), falling back transparently to Linux
/// `process_vm_readv` ([`RbrMemReader`]) only when no plugin packets are arriving.
pub struct RbrFfbBridge {
    udp: Option<RbrFfbUdpReceiver>,
    mem_fallback: RbrMemReader,
    source: RbrFfbSource,
}

impl RbrFfbBridge {
    pub fn new(port: u16) -> Self {
        let udp = RbrFfbUdpReceiver::bind(port).ok();
        Self {
            udp,
            mem_fallback: RbrMemReader::default(),
            source: RbrFfbSource::Disconnected,
        }
    }

    pub fn source(&self) -> RbrFfbSource {
        self.source
    }

    pub fn poll(&mut self) -> Option<RbrMemSample> {
        if let Some(rx) = self.udp.as_mut() {
            if let Some(sample) = rx.poll_latest() {
                self.source = RbrFfbSource::PluginUdp(rx.port());
                return Some(sample);
            }
        }
        if let Some(sample) = self.mem_fallback.sample() {
            if let RbrMemStatus::Attached(pid) = self.mem_fallback.status() {
                self.source = RbrFfbSource::ProcessMemory(pid);
            }
            return Some(sample);
        }
        self.source = RbrFfbSource::Disconnected;
        None
    }
}

/// Loads a recorded `.ffb.csv` sidecar as sorted `(total_steps, RbrMemSample)` entries for
/// synchronized offline `.simrec` playback and validation tests.
pub fn load_ffb_csv(path: impl AsRef<Path>) -> std::io::Result<Vec<(u32, RbrMemSample)>> {
    let file = std::fs::File::open(path)?;
    let reader = std::io::BufReader::new(file);
    let mut rows = Vec::new();
    for (idx, line) in reader.lines().enumerate() {
        let line = line?;
        if idx == 0 || line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split(',').collect();
        if cols.len() < 37 {
            continue;
        }
        let Ok(total_steps) = cols[1].trim().parse::<u32>() else {
            continue;
        };
        let p_f32 = |i: usize| cols[i].trim().parse::<f32>().unwrap_or(0.0);
        let p_u8 = |i: usize| cols[i].trim().parse::<u8>().unwrap_or(0);
        let mut wheels = [RbrWheelMemSample::default(); 4];
        for w in 0..4 {
            let b = 5 + w * 8;
            wheels[w] = RbrWheelMemSample {
                omega: p_f32(b),
                in_contact: p_u8(b + 1),
                surface_type: if cols.len() >= 41 {
                    cols[37 + w]
                        .trim()
                        .parse::<u8>()
                        .unwrap_or(RBR_SURFACE_UNKNOWN)
                } else {
                    RBR_SURFACE_UNKNOWN
                },
                fx: p_f32(b + 2),
                fy: p_f32(b + 3),
                mu: p_f32(b + 4),
                grip: p_f32(b + 5),
                fcomb: p_f32(b + 6),
                tlong: p_f32(b + 7),
            };
        }
        rows.push((
            total_steps,
            RbrMemSample {
                ffb_torque_nm: p_f32(2),
                ffb_sens: p_f32(3),
                ffb_norm: p_f32(4),
                wheels,
            },
        ));
    }
    Ok(rows)
}

/// Stateful, zero-allocation hot-path read-only memory reader for `RichardBurnsRally_SSE.exe`.
pub struct RbrMemReader {
    pid: Option<i32>,
    last_probe: Instant,
    eperm_logged: bool,
    status: RbrMemStatus,
}

impl Default for RbrMemReader {
    fn default() -> Self {
        Self {
            pid: None,
            last_probe: Instant::now() - Duration::from_secs(10),
            eperm_logged: false,
            status: RbrMemStatus::Disconnected,
        }
    }
}

impl RbrMemReader {
    pub fn status(&self) -> RbrMemStatus {
        self.status
    }

    /// Samples current car FFB + all 4 wheels if `RichardBurnsRally_SSE.exe` is running, readable,
    /// and currently on a stage (`*0x008EF660 != 0`). Returns `None` gracefully otherwise.
    #[cfg(target_os = "linux")]
    pub fn sample(&mut self) -> Option<RbrMemSample> {
        let pid = match self.pid {
            Some(p) => p,
            None => {
                if self.last_probe.elapsed() < Duration::from_secs(2) {
                    return None;
                }
                self.last_probe = Instant::now();
                match find_rbr_pid() {
                    Some(p) => {
                        self.pid = Some(p);
                        p
                    }
                    None => {
                        self.status = RbrMemStatus::Disconnected;
                        return None;
                    }
                }
            }
        };

        match read_rbr_sample_linux(pid) {
            Ok(Some(sample)) => {
                if self.status != RbrMemStatus::Attached(pid) {
                    info!("Attached read-only RBR FFB/wheel memory tap (pid={pid})");
                    self.status = RbrMemStatus::Attached(pid);
                    self.eperm_logged = false;
                }
                Some(sample)
            }
            Ok(None) => {
                // Process is readable, but car pointer is NULL (menus/loading screen).
                if self.status != RbrMemStatus::Attached(pid) {
                    info!(
                        "Attached read-only RBR FFB/wheel memory tap (pid={pid}, waiting for stage)"
                    );
                    self.status = RbrMemStatus::Attached(pid);
                    self.eperm_logged = false;
                }
                None
            }
            Err(errno) if errno == libc::EPERM => {
                self.status = RbrMemStatus::PermissionDenied;
                self.pid = None;
                self.last_probe = Instant::now();
                if !self.eperm_logged {
                    warn!(
                        "RBR memory FFB tap denied (EPERM). For testing, temporarily run \
                         `sudo sysctl kernel.yama.ptrace_scope=0` (or grant CAP_SYS_PTRACE) to record `.ffb.csv`."
                    );
                    self.eperm_logged = true;
                }
                None
            }
            Err(_) => {
                // Process exited (`ESRCH`) or transient address error: re-discover after cooldown.
                self.pid = None;
                self.status = RbrMemStatus::Disconnected;
                self.last_probe = Instant::now();
                None
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn sample(&mut self) -> Option<RbrMemSample> {
        let _ = (&self.pid, &self.last_probe, &self.eperm_logged);
        None
    }
}

#[cfg(target_os = "linux")]
#[inline]
fn valid_va(va: u32) -> bool {
    (0x0001_0000..=0x7FFF_0000).contains(&va)
}

#[cfg(target_os = "linux")]
#[inline]
fn sanitize(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

#[cfg(target_os = "linux")]
fn find_rbr_pid() -> Option<i32> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid) = fname.to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        let cmdline_path = entry.path().join("cmdline");
        let Ok(raw) = std::fs::read(&cmdline_path) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        // Wine/Proton exposes the Windows exe name in /proc/<pid>/cmdline (NUL-separated).
        let text = String::from_utf8_lossy(&raw);
        let lower = text.to_ascii_lowercase();
        if lower.contains("richardburnsrally_sse.exe") {
            return Some(pid);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn vm_readv(
    pid: i32,
    local: &[libc::iovec],
    remote: &[libc::iovec],
    expected_bytes: usize,
) -> Result<(), i32> {
    debug_assert_eq!(local.len(), remote.len());
    // SAFETY: `local` and `remote` point to valid stack buffers and 32-bit target addresses;
    // `process_vm_readv` never modifies the remote process and returns `-1` with errno on fault.
    let n = unsafe {
        libc::process_vm_readv(
            pid as libc::pid_t,
            local.as_ptr(),
            local.len() as libc::c_ulong,
            remote.as_ptr(),
            remote.len() as libc::c_ulong,
            0,
        )
    };
    if n < 0 {
        return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
    }
    if (n as usize) != expected_bytes {
        return Err(libc::EFAULT);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn read_rbr_sample_linux(pid: i32) -> Result<Option<RbrMemSample>, i32> {
    // 1. Read global `CCar*` at 0x008EF660
    let mut car_va: u32 = 0;
    vm_readv(
        pid,
        &[libc::iovec {
            iov_base: (&mut car_va as *mut u32).cast(),
            iov_len: 4,
        }],
        &[libc::iovec {
            iov_base: RBR_CAR_PTR_VA as *mut libc::c_void,
            iov_len: 4,
        }],
        4,
    )?;
    if !valid_va(car_va) {
        return Ok(None);
    }
    let car = car_va as usize;

    // 2. Scatter-gather `car_cfg_va`, 4 `wheel_vas`, and `ffb_torque_nm` in 1 syscall
    let mut cfg_va: u32 = 0;
    let mut wheel_vas = [0u32; 4];
    let mut ffb_torque_nm: f32 = 0.0;
    vm_readv(
        pid,
        &[
            libc::iovec {
                iov_base: (&mut cfg_va as *mut u32).cast(),
                iov_len: 4,
            },
            libc::iovec {
                iov_base: wheel_vas.as_mut_ptr().cast(),
                iov_len: 16,
            },
            libc::iovec {
                iov_base: (&mut ffb_torque_nm as *mut f32).cast(),
                iov_len: 4,
            },
        ],
        &[
            libc::iovec {
                iov_base: (car + OFF_CAR_CFG_PTR) as *mut libc::c_void,
                iov_len: 4,
            },
            libc::iovec {
                iov_base: (car + OFF_CAR_WHEEL_PTRS) as *mut libc::c_void,
                iov_len: 16,
            },
            libc::iovec {
                iov_base: (car + OFF_CAR_FFB_TORQUE_NM) as *mut libc::c_void,
                iov_len: 4,
            },
        ],
        24,
    )?;

    if !valid_va(cfg_va) || !wheel_vas.iter().all(|&va| valid_va(va)) {
        return Ok(None);
    }

    // 3. Scatter-gather `ffb_sens` + 4 wheels' `(tire_va, omega, in_contact)` in 1 syscall
    let mut ffb_sens: f32 = 100.0;
    let mut tire_vas = [0u32; 4];
    let mut omegas = [0.0f32; 4];
    let mut contacts = [0i32; 4];
    let mut loc3 = [libc::iovec {
        iov_base: std::ptr::null_mut(),
        iov_len: 0,
    }; 13];
    let mut rem3 = loc3;
    loc3[0] = libc::iovec {
        iov_base: (&mut ffb_sens as *mut f32).cast(),
        iov_len: 4,
    };
    rem3[0] = libc::iovec {
        iov_base: (cfg_va as usize + OFF_CFG_FFB_SENS) as *mut libc::c_void,
        iov_len: 4,
    };
    for i in 0..4 {
        let w = wheel_vas[i] as usize;
        let idx = 1 + i * 3;
        loc3[idx] = libc::iovec {
            iov_base: (&mut tire_vas[i] as *mut u32).cast(),
            iov_len: 4,
        };
        rem3[idx] = libc::iovec {
            iov_base: (w + OFF_WHEEL_TIRE_PTR) as *mut libc::c_void,
            iov_len: 4,
        };
        loc3[idx + 1] = libc::iovec {
            iov_base: (&mut omegas[i] as *mut f32).cast(),
            iov_len: 4,
        };
        rem3[idx + 1] = libc::iovec {
            iov_base: (w + OFF_WHEEL_OMEGA) as *mut libc::c_void,
            iov_len: 4,
        };
        loc3[idx + 2] = libc::iovec {
            iov_base: (&mut contacts[i] as *mut i32).cast(),
            iov_len: 4,
        };
        rem3[idx + 2] = libc::iovec {
            iov_base: (w + OFF_WHEEL_IN_CONTACT) as *mut libc::c_void,
            iov_len: 4,
        };
    }
    vm_readv(pid, &loc3, &rem3, 13 * 4)?;

    let ffb_torque_nm = sanitize(ffb_torque_nm);
    let ffb_sens = sanitize(ffb_sens);
    let mut sample = RbrMemSample {
        ffb_torque_nm,
        ffb_sens,
        ffb_norm: compute_ngp_ffb_norm(ffb_torque_nm, ffb_sens),
        wheels: [RbrWheelMemSample::default(); 4],
    };
    for i in 0..4 {
        sample.wheels[i].omega = sanitize(omegas[i]);
        sample.wheels[i].in_contact = u8::from(contacts[i] != 0);
    }

    // 3b. Resolve per-wheel exact RBR ground surface material Type (0..5) via `dword_1659B70`
    let mut phys_mgr_va: u32 = 0;
    if vm_readv(
        pid,
        &[libc::iovec {
            iov_base: (&mut phys_mgr_va as *mut u32).cast(),
            iov_len: 4,
        }],
        &[libc::iovec {
            iov_base: RBR_PHYS_MGR_PTR_VA as *mut libc::c_void,
            iov_len: 4,
        }],
        4,
    )
    .is_ok()
        && valid_va(phys_mgr_va)
    {
        let mut phys_sub_va: u32 = 0;
        let mut mat_raw = [[0u8; 12]; 4];
        let mut loc_m = [libc::iovec {
            iov_base: std::ptr::null_mut(),
            iov_len: 0,
        }; 5];
        let mut rem_m = loc_m;
        loc_m[0] = libc::iovec {
            iov_base: (&mut phys_sub_va as *mut u32).cast(),
            iov_len: 4,
        };
        rem_m[0] = libc::iovec {
            iov_base: (phys_mgr_va as usize + OFF_PHYS_MAT_TABLE) as *mut libc::c_void,
            iov_len: 4,
        };
        for i in 0..4 {
            loc_m[1 + i] = libc::iovec {
                iov_base: mat_raw[i].as_mut_ptr().cast(),
                iov_len: 12,
            };
            rem_m[1 + i] = libc::iovec {
                iov_base: (wheel_vas[i] as usize + OFF_WHEEL_MAT1_ID) as *mut libc::c_void,
                iov_len: 12,
            };
        }
        if vm_readv(pid, &loc_m, &rem_m, 4 + 48).is_ok() && valid_va(phys_sub_va) {
            let mat_table = phys_sub_va as usize + OFF_MAT_TABLE_BASE;
            for i in 0..4 {
                if sample.wheels[i].in_contact == 0 {
                    continue;
                }
                let mat1 = u32::from_le_bytes([
                    mat_raw[i][0],
                    mat_raw[i][1],
                    mat_raw[i][2],
                    mat_raw[i][3],
                ]);
                let mat2 = u32::from_le_bytes([
                    mat_raw[i][4],
                    mat_raw[i][5],
                    mat_raw[i][6],
                    mat_raw[i][7],
                ]);
                let blend = f32::from_le_bytes([
                    mat_raw[i][8],
                    mat_raw[i][9],
                    mat_raw[i][10],
                    mat_raw[i][11],
                ]);
                let dom_id = if mat1 != 0 && mat2 != 0 {
                    if blend >= 0.5 { mat1 } else { mat2 }
                } else if mat1 != 0 {
                    mat1
                } else {
                    mat2
                };
                if dom_id > 0 && dom_id < 256 {
                    let mut flag: u8 = 0;
                    let mut stype: u32 = 0xFF;
                    let entry = mat_table + MAT_ENTRY_STRIDE * (dom_id as usize);
                    if vm_readv(
                        pid,
                        &[
                            libc::iovec {
                                iov_base: (&mut flag as *mut u8).cast(),
                                iov_len: 1,
                            },
                            libc::iovec {
                                iov_base: (&mut stype as *mut u32).cast(),
                                iov_len: 4,
                            },
                        ],
                        &[
                            libc::iovec {
                                iov_base: (entry + OFF_MAT_ACTIVE_FLAG) as *mut libc::c_void,
                                iov_len: 1,
                            },
                            libc::iovec {
                                iov_base: (entry + OFF_MAT_DATA_BASE + OFF_MAT_SURFACE_TYPE)
                                    as *mut libc::c_void,
                                iov_len: 4,
                            },
                        ],
                        5,
                    )
                    .is_ok()
                        && (flag & 1) != 0
                        && stype <= 5
                    {
                        sample.wheels[i].surface_type = stype as u8;
                    }
                }
            }
        }
    }

    // 4. Scatter-gather 4 `Tire*` structs `(contact_out_va, grip, fcomb, tlong, mu)` in 1 syscall
    if tire_vas.iter().all(|&va| valid_va(va)) {
        let mut cout_vas = [0u32; 4];
        let mut grips = [0.0f32; 4];
        let mut fcombs = [0.0f32; 4];
        let mut tlongs = [0.0f32; 4];
        let mut mus = [0.0f32; 4];
        let mut loc4 = [libc::iovec {
            iov_base: std::ptr::null_mut(),
            iov_len: 0,
        }; 20];
        let mut rem4 = loc4;
        for i in 0..4 {
            let t = tire_vas[i] as usize;
            let idx = i * 5;
            loc4[idx] = libc::iovec {
                iov_base: (&mut cout_vas[i] as *mut u32).cast(),
                iov_len: 4,
            };
            rem4[idx] = libc::iovec {
                iov_base: (t + OFF_TIRE_CONTACT_OUT_PTR) as *mut libc::c_void,
                iov_len: 4,
            };
            loc4[idx + 1] = libc::iovec {
                iov_base: (&mut grips[i] as *mut f32).cast(),
                iov_len: 4,
            };
            rem4[idx + 1] = libc::iovec {
                iov_base: (t + OFF_TIRE_GRIP) as *mut libc::c_void,
                iov_len: 4,
            };
            loc4[idx + 2] = libc::iovec {
                iov_base: (&mut fcombs[i] as *mut f32).cast(),
                iov_len: 4,
            };
            rem4[idx + 2] = libc::iovec {
                iov_base: (t + OFF_TIRE_FCOMB) as *mut libc::c_void,
                iov_len: 4,
            };
            loc4[idx + 3] = libc::iovec {
                iov_base: (&mut tlongs[i] as *mut f32).cast(),
                iov_len: 4,
            };
            rem4[idx + 3] = libc::iovec {
                iov_base: (t + OFF_TIRE_TLONG) as *mut libc::c_void,
                iov_len: 4,
            };
            loc4[idx + 4] = libc::iovec {
                iov_base: (&mut mus[i] as *mut f32).cast(),
                iov_len: 4,
            };
            rem4[idx + 4] = libc::iovec {
                iov_base: (t + OFF_TIRE_MU) as *mut libc::c_void,
                iov_len: 4,
            };
        }
        if vm_readv(pid, &loc4, &rem4, 20 * 4).is_ok() {
            for i in 0..4 {
                sample.wheels[i].grip = sanitize(grips[i]);
                sample.wheels[i].fcomb = sanitize(fcombs[i]);
                sample.wheels[i].tlong = sanitize(tlongs[i]);
                sample.wheels[i].mu = sanitize(mus[i]);
            }

            // 5. Scatter-gather 4 `*(tire + 0x14)` contact outputs `(flag, fx, fy)` in 1 syscall
            if cout_vas.iter().all(|&va| valid_va(va)) {
                let mut cflags = [0i32; 4];
                let mut fxy = [[0.0f32; 2]; 4];
                let mut loc5 = [libc::iovec {
                    iov_base: std::ptr::null_mut(),
                    iov_len: 0,
                }; 8];
                let mut rem5 = loc5;
                for i in 0..4 {
                    let c = cout_vas[i] as usize;
                    let idx = i * 2;
                    loc5[idx] = libc::iovec {
                        iov_base: (&mut cflags[i] as *mut i32).cast(),
                        iov_len: 4,
                    };
                    rem5[idx] = libc::iovec {
                        iov_base: (c + OFF_CONTACT_OUT_FLAG) as *mut libc::c_void,
                        iov_len: 4,
                    };
                    loc5[idx + 1] = libc::iovec {
                        iov_base: fxy[i].as_mut_ptr().cast(),
                        iov_len: 8,
                    };
                    rem5[idx + 1] = libc::iovec {
                        iov_base: (c + OFF_CONTACT_OUT_FX) as *mut libc::c_void,
                        iov_len: 8,
                    };
                    let _ = OFF_CONTACT_OUT_FY; // contiguous right after OFF_CONTACT_OUT_FX
                }
                if vm_readv(pid, &loc5, &rem5, 4 * 12).is_ok() {
                    for i in 0..4 {
                        sample.wheels[i].in_contact |= u8::from(cflags[i] != 0);
                        sample.wheels[i].fx = sanitize(fxy[i][0]);
                        sample.wheels[i].fy = sanitize(fxy[i][1]);
                    }
                }
            }
        }
    }

    Ok(Some(sample))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ngp_ffb_curve_matches_binary_formula() {
        assert_eq!(compute_ngp_ffb_norm(0.0, 150.0), 0.0);
        // |tau| = 15 Nm, sens = 150 -> exp = 10 -> 1 - 0.975^10 = 0.22367
        let pos = compute_ngp_ffb_norm(15.0, 150.0);
        assert!((pos - 0.22367).abs() < 1e-3, "got {pos}");
        let neg = compute_ngp_ffb_norm(-15.0, 150.0);
        assert!((neg + pos).abs() < 1e-6);
        // Large torque saturates smoothly below 1.0
        let sat = compute_ngp_ffb_norm(500.0, 150.0);
        assert!(sat > 0.999 && sat <= 1.0);
    }

    #[test]
    fn ffb_csv_row_matches_header_column_count() {
        let mut buf = Vec::new();
        let sample = RbrMemSample::default();
        sample.write_csv_row(&mut buf, 1234, 5678).unwrap();
        let line = String::from_utf8(buf).unwrap();
        let hdr_cols = FFB_CSV_HEADER.split(',').count();
        let row_cols = line.trim().split(',').count();
        assert_eq!(hdr_cols, row_cols, "header={hdr_cols} vs row={row_cols}");
    }

    #[test]
    fn spfb_packet_roundtrip_and_udp_loopback() {
        let mut orig = RbrMemSample {
            ffb_torque_nm: -118.5,
            ffb_sens: 165.0,
            ffb_norm: compute_ngp_ffb_norm(-118.5, 165.0),
            wheels: [RbrWheelMemSample::default(); 4],
        };
        orig.wheels[0].omega = 71.25;
        orig.wheels[0].in_contact = 1;
        orig.wheels[0].surface_type = 2; // Tarmac
        orig.wheels[1].omega = -70.75;
        orig.wheels[1].in_contact = 1;
        orig.wheels[1].surface_type = 5; // Grass verge
        orig.wheels[2].omega = 72.0;
        orig.wheels[2].in_contact = 0;
        orig.wheels[2].surface_type = RBR_SURFACE_UNKNOWN;
        orig.wheels[3].omega = -72.1;
        orig.wheels[3].in_contact = 1;
        orig.wheels[3].surface_type = 1; // Gravel

        let wire = encode_spfb_packet(&orig, 99);
        assert_eq!(wire.len(), SPFB_PACKET_SIZE);
        assert_eq!(&wire[0..4], b"SPFB");
        let dec = decode_spfb_packet(&wire).expect("valid SPFB v2 packet");
        assert!((dec.ffb_torque_nm - orig.ffb_torque_nm).abs() < 1e-4);
        assert!((dec.ffb_sens - orig.ffb_sens).abs() < 1e-4);
        assert!((dec.ffb_norm - orig.ffb_norm).abs() < 1e-4);
        for i in 0..4 {
            assert!((dec.wheels[i].omega - orig.wheels[i].omega).abs() < 1e-4);
            assert_eq!(dec.wheels[i].in_contact, orig.wheels[i].in_contact);
            assert_eq!(dec.wheels[i].surface_type, orig.wheels[i].surface_type);
        }

        // Backward compatibility: legacy v1 44-byte packet still decodes with RBR_SURFACE_UNKNOWN
        let mut v1 = [0u8; SPFB_V1_PACKET_SIZE];
        v1.copy_from_slice(&wire[..SPFB_V1_PACKET_SIZE]);
        v1[4..8].copy_from_slice(&1u32.to_le_bytes());
        let dec_v1 = decode_spfb_packet(&v1).expect("valid SPFB v1 packet");
        assert_eq!(dec_v1.wheels[0].surface_type, RBR_SURFACE_UNKNOWN);

        // Loopback test through RbrFfbUdpReceiver
        let mut rx = RbrFfbUdpReceiver::bind(0).unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        tx.send_to(&wire, ("127.0.0.1", rx.port())).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let got = rx.poll_latest().expect("received SPFB over UDP");
        assert!((got.ffb_torque_nm - orig.ffb_torque_nm).abs() < 1e-4);
        assert!((got.wheels[1].omega - orig.wheels[1].omega).abs() < 1e-4);
    }
}
