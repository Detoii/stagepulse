//! Game-agnostic sim-racing telemetry layer for StagePulse.
//!
//! Normalizes live game telemetry (starting with Richard Burns Rally NGP UDP `:6776`),
//! synthetic test bench patterns, and `.simrec` session recordings into a compact `Copy`
//! [`TelemetrySnapshot`] consumed lock-free by the DSP, Trigger, and HUD domains.

pub mod bench;
pub mod games;
pub mod recorder;
pub mod snapshot;

pub use bench::{
    BENCH_PATTERNS, BenchControl, BenchPattern, BenchScenario, BenchState, QuickPulseTarget,
    SlipPolarity, SyntheticBenchSource, eval_stepped_sine,
};
pub use games::rbr_mem::{
    DEFAULT_RBR_FFB_PORT, FFB_CSV_HEADER, RBR_CAR_PTR_VA, RBR_SURFACE_UNKNOWN, RbrFfbBridge,
    RbrFfbSource, RbrFfbUdpReceiver, RbrMemReader, RbrMemSample, RbrMemStatus, RbrWheelMemSample,
    SPFB_PACKET_SIZE, compute_ngp_ffb_norm, decode_spfb_packet, encode_spfb_packet, load_ffb_csv,
};
pub use games::rbr_ngp::{
    DEFAULT_RBR_PORT, NGP_PACKET_SIZE, NgpTelemetryState, RawTelemetryData, RbrNgpReceiver,
    decode_raw_ngp, parse_rbr_ngp_packet,
};
pub use recorder::{
    ReplayControl, ReplayUiState, SimRecPlayer, SimRecReader, SimRecWriter, list_simrec_files,
};
pub use snapshot::{GameId, SurfaceType, TelemetrySnapshot};
