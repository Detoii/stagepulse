//! Cross-platform client for the DSX Mod System (`DSX.Mod.v1` + Legacy v2 UDP).
//!
//! Works with DSX by Paliverse (Windows Named Pipe `\\.\pipe\DSX.Mod.v1` and
//! DSX Linux beta Unix Domain Socket `$XDG_RUNTIME_DIR/dsx-linux/DSX.Mod.v1.sock`).

pub mod models;
pub mod pipe_client;
pub mod udp_client;

pub use models::{
    Diagnostic, DsxDevice, DsxHapticPreset, HapticsWaveform, Instruction, InstructionType, Packet,
    PlayerLedMode, ServerResponse, TriggerMode, TriggerSide, build_haptics_preset,
    build_haptics_stop, build_player_led, build_reset, build_rgb, build_rumble, build_status,
    build_trigger_effect,
};
pub use pipe_client::{
    DsxV3Client, detect_dsx_endpoint_available, detect_dsx_linux_socket,
    detect_dsx_process_running, detect_dsx_proxy_active, detect_dsx_running,
    detect_dsx_windows_pipe,
};
pub use udp_client::{
    DEFAULT_DSX_UDP_PORT, DsxLegacyUdpClient, candidate_dsx_udp_ports,
    candidate_dsx_udp_ports_with_override, dsx_udp_port_file_path, parse_dsx_udp_port,
    read_dsx_udp_port_file,
};

use thiserror::Error;

pub const DEFAULT_MOD_ID: &str = "stagepulse.app";
pub const MAX_PAYLOAD_LEN: usize = 65_507;

#[derive(Debug, Error)]
pub enum DsxError {
    #[error("DSX transport I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("DSX JSON serialization/parsing error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("DSX frame length {0} out of valid range (1..={MAX_PAYLOAD_LEN})")]
    InvalidFrameLength(usize),
    #[error("DSX endpoint not available: {0}")]
    Unavailable(String),
    #[error("DSX peer authentication failed: {0}")]
    AuthenticationFailed(String),
}
