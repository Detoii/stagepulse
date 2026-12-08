//! Runtime connecting telemetry, audio DSP, independent device workers, and UI/overlay.

use crate::config::AppConfig;
use crossbeam_channel::{Receiver, Sender, bounded};
use haptics_dsp::{HapticConfig, SweepPoint, VcmSweepGenerator};
use platform_io::{AudioDeviceInfo, AudioHealth, ControllerConfig, ControllerStatus};
use sim_telemetry::recorder::RecorderError;
use sim_telemetry::{
    BenchControl, BenchState, DEFAULT_RBR_FFB_PORT, DEFAULT_RBR_PORT, FFB_CSV_HEADER, GameId,
    RbrFfbBridge, RbrFfbSource, RbrMemSample, RbrNgpReceiver, ReplayControl, ReplayUiState,
    SimRecWriter, SyntheticBenchSource, TelemetrySnapshot, list_simrec_files,
};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use telemetry_ui::HudSnapshot;
use tracing::{info, warn};

mod device_io;
mod recording;
mod replay;
use device_io::{AudioRequest, ControllerFrame, DeviceIo, ImuSample};
use recording::Recorder;
use replay::Replay;

pub enum RuntimeCommand {
    SetSource(GameId),
    SetStageSurface(Option<sim_telemetry::SurfaceType>),
    Bench(BenchControl),
    Replay(ReplayControl),
    RefreshRecordings,
    SetRecordingsDirectory(PathBuf),
    UpdateHapticConfig(HapticConfig),
    UpdateControllerConfig(ControllerConfig),
    ReconnectAudio(Option<String>),
    RefreshAudioDevices,
    StartSweep,
    CancelSweep,
    UpdateUdp { port: u16, relays: Vec<SocketAddr> },
    ToggleRecording,
    SetAutoRecord(bool),
    Shutdown,
}

const UI_HUD_PUBLISH_INTERVAL: Duration = Duration::from_micros(3500);
const NON_RBR_LOOP_SLEEP: Duration = Duration::from_millis(4);
const TRACE_RING_WINDOW_S: f64 = 6.5;
const TRACE_RING_MAX_LEN: usize = 4096;

/// Single 240–250 Hz chart trace point published by the engine thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceSample {
    pub time_s: f64,
    pub peak_signed_slip: f64,
    pub left_vcm: f64,
    pub right_vcm: f64,
}

#[derive(Clone)]
pub struct UiSharedSnapshot {
    pub hud: HudSnapshot,
    pub active_source: GameId,
    pub bench_state: BenchState,
    pub replay_state: ReplayUiState,
    pub replay_files: Arc<Vec<PathBuf>>,
    pub controller: ControllerStatus,
    pub audio_health: AudioHealth,
    pub audio_devices: Arc<Vec<AudioDeviceInfo>>,
    pub rbr_udp_listen_port: Option<u16>,
    pub rbr_udp_error: Option<String>,
    pub sweep_active: bool,
    pub sweep_progress: f32,
    pub sweep_results: Arc<Vec<SweepPoint>>,
    pub sweep_suggestion: Option<((f32, f32), (f32, f32), f32)>,
    pub recording_active: bool,
    pub recording_error: Option<String>,
    pub rbr_ffb_source: RbrFfbSource,
}

impl Default for UiSharedSnapshot {
    fn default() -> Self {
        Self {
            hud: HudSnapshot::default(),
            active_source: GameId::SyntheticBench,
            bench_state: BenchState::default(),
            replay_state: ReplayUiState::default(),
            replay_files: Arc::new(Vec::new()),
            controller: ControllerStatus::default(),
            audio_health: AudioHealth::default(),
            audio_devices: Arc::new(Vec::new()),
            rbr_udp_listen_port: None,
            rbr_udp_error: None,
            sweep_active: false,
            sweep_progress: 0.0,
            sweep_results: Arc::new(Vec::new()),
            sweep_suggestion: None,
            recording_active: false,
            recording_error: None,
            rbr_ffb_source: RbrFfbSource::Disconnected,
        }
    }
}

pub struct StagePulseRuntime {
    pub cmd_tx: Sender<RuntimeCommand>,
    pub ui_rx: triple_buffer::Output<UiSharedSnapshot>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub hud_rx: Option<triple_buffer::Output<HudSnapshot>>,
    pub start_time: Instant,
    trace_ring: Arc<Mutex<VecDeque<TraceSample>>>,
    shutdown_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl StagePulseRuntime {
    pub fn spawn(initial: &AppConfig) -> Self {
        let (cmd_tx, cmd_rx) = bounded::<RuntimeCommand>(128);
        let (ui_tx, ui_rx) = triple_buffer::triple_buffer(&UiSharedSnapshot::default());
        let (hud_tx, hud_rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let start_time = Instant::now();
        let trace_ring = Arc::new(Mutex::new(VecDeque::with_capacity(2048)));

        let init_cfg = initial.clone();
        let stop_clone = Arc::clone(&shutdown_flag);
        let trace_clone = Arc::clone(&trace_ring);

        let worker = thread::Builder::new()
            .name("stagepulse-engine".to_string())
            .spawn(move || {
                let devices = DeviceIo::spawn(&init_cfg, Arc::clone(&stop_clone), start_time);
                run_engine_loop(
                    init_cfg,
                    cmd_rx,
                    ui_tx,
                    hud_tx,
                    trace_clone,
                    start_time,
                    stop_clone,
                    devices,
                );
            })
            .expect("spawn stagepulse-engine thread");

        Self {
            cmd_tx,
            ui_rx,
            hud_rx: Some(hud_rx),
            start_time,
            trace_ring,
            shutdown_flag,
            worker: Some(worker),
        }
    }

    /// Copies all engine trace samples newer than `after_t` in chronological order.
    pub fn drain_trace_samples_since(&self, after_t: f64, out: &mut Vec<TraceSample>) {
        out.clear();
        if let Ok(ring) = self.trace_ring.lock() {
            let idx = ring.partition_point(|s| s.time_s <= after_t);
            out.extend(ring.iter().skip(idx).copied());
        }
    }

    pub fn shutdown(&mut self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        let _ = self.cmd_tx.try_send(RuntimeCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for StagePulseRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn parse_relay_csv(csv: &str) -> Vec<SocketAddr> {
    csv.split(',')
        .filter_map(|part| part.trim().parse::<SocketAddr>().ok())
        .collect()
}

/// Keeps the current receiver alive until a replacement has bound successfully.
#[derive(Default)]
struct RbrUdpInput {
    receiver: Option<RbrNgpReceiver>,
    listen_port: Option<u16>,
    error: Option<String>,
}

impl RbrUdpInput {
    fn configure(&mut self, port: u16, relays: Vec<SocketAddr>) {
        let port = if port == 0 { DEFAULT_RBR_PORT } else { port };
        if self.listen_port == Some(port)
            && let Some(receiver) = self.receiver.as_mut()
        {
            receiver.set_relay_targets(relays);
            self.error = None;
            return;
        }

        match RbrNgpReceiver::bind(port, relays) {
            Ok(receiver) => {
                self.receiver = Some(receiver);
                self.listen_port = Some(port);
                self.error = None;
                info!("Listening for RBR telemetry on UDP port {port}");
            }
            Err(e) => {
                let recovery = match self.listen_port {
                    Some(active) => format!(" Still listening on port {active}."),
                    None => " Free the port, then click Apply UDP / Relay to retry.".to_string(),
                };
                let message = format!("Cannot listen on UDP port {port}: {e}.{recovery}");
                warn!("{message}");
                self.error = Some(message);
            }
        }
    }
}

/// RAII guard raising Windows timer resolution to 1 ms (`timeBeginPeriod(1)`) so
/// `NON_RBR_LOOP_SLEEP` (4 ms) and `RbrNgpReceiver`'s 4 ms `SO_RCVTIMEO` wake at
/// ~250 Hz instead of quantizing to the default 15.6 ms (64 Hz) Windows tick.
///
/// Since Windows 10 2004 / Server 2022+ `timeBeginPeriod` is per-process and is
/// silently ignored for processes without a foreground/visible window (e.g. CI
/// runners, minimized or occluded HUD hosts), so the guard also opts the process
/// out of `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`.
/// No-op on non-Windows targets.
struct HighResTimerGuard {
    #[cfg(target_os = "windows")]
    active: bool,
}

impl HighResTimerGuard {
    fn acquire_1ms() -> Self {
        #[cfg(target_os = "windows")]
        {
            #[link(name = "winmm")]
            unsafe extern "system" {
                fn timeBeginPeriod(u_period: u32) -> u32;
            }
            const TIMERR_NOERROR: u32 = 0;
            honor_timer_resolution_requests();
            let active = unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR;
            Self { active }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self {}
        }
    }
}

/// Opt the current process out of Windows' "ignore timer resolution" power
/// throttling so `timeBeginPeriod(1)` is honored even when the process owns no
/// visible window. Best-effort: failure (e.g. pre-Windows 8) is harmless.
#[cfg(target_os = "windows")]
fn honor_timer_resolution_requests() {
    #[repr(C)]
    struct ProcessPowerThrottlingState {
        version: u32,
        control_mask: u32,
        state_mask: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn SetProcessInformation(
            process: *mut core::ffi::c_void,
            information_class: i32,
            information: *const core::ffi::c_void,
            information_size: u32,
        ) -> i32;
    }
    const PROCESS_POWER_THROTTLING: i32 = 4; // ProcessPowerThrottling
    const PROCESS_POWER_THROTTLING_CURRENT_VERSION: u32 = 1;
    const PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION: u32 = 0x4;
    // ControlMask bit set + StateMask bit clear = explicitly do NOT ignore timer resolution.
    let state = ProcessPowerThrottlingState {
        version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        control_mask: PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
        state_mask: 0,
    };
    let ok = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            PROCESS_POWER_THROTTLING,
            &state as *const _ as *const core::ffi::c_void,
            core::mem::size_of::<ProcessPowerThrottlingState>() as u32,
        )
    };
    if ok == 0 {
        warn!(
            "SetProcessInformation(ProcessPowerThrottling) failed; timer resolution may be coarse"
        );
    }
}

impl Drop for HighResTimerGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        if self.active {
            #[link(name = "winmm")]
            unsafe extern "system" {
                fn timeEndPeriod(u_period: u32) -> u32;
            }
            unsafe {
                timeEndPeriod(1);
            }
        }
    }
}

/// No directory means recording was disabled because path resolution failed.
fn list_recordings(directory: Option<&Path>) -> Vec<PathBuf> {
    directory.map(list_simrec_files).unwrap_or_default()
}

struct ActiveRecording {
    path: PathBuf,
    writer: SimRecWriter,
    imu_writer: BufWriter<File>,
    ffb_path: PathBuf,
    ffb_writer: Option<BufWriter<File>>,
    started_at: Instant,
    last_pkt_at: Instant,
    stage_car: Option<(i32, i32)>,
    is_auto: bool,
}
impl ActiveRecording {
    fn open(
        directory: Option<&Path>,
        filename: &str,
        now: Instant,
        stage_car: Option<(i32, i32)>,
        is_auto: bool,
    ) -> Result<Self, String> {
        let directory = directory
            .ok_or("Recordings directory unavailable; set an absolute path in Diagnostics")?;
        std::fs::create_dir_all(directory)
            .map_err(|e| format!("Cannot create {}: {e}", directory.display()))?;
        let stem = Path::new(filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("Invalid recording filename")?;
        let mut simrec_path = directory.join(filename);
        let mut suffix = 0_u64;
        let writer = loop {
            // The primary file reserves the basename across simultaneous starts. Also skip
            // orphan sidecars so a new recording never picks up data from an older capture.
            let sidecar_exists = simrec_path
                .with_extension("imu.csv")
                .try_exists()
                .map_err(|e| e.to_string())?
                || simrec_path
                    .with_extension("ffb.csv")
                    .try_exists()
                    .map_err(|e| e.to_string())?;
            if !sidecar_exists {
                match SimRecWriter::create(&simrec_path) {
                    Ok(writer) => break writer,
                    Err(RecorderError::Io(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(format!("Cannot create {}: {e}", simrec_path.display())),
                }
            }
            suffix += 1;
            simrec_path = directory.join(format!("{stem}_{suffix}.simrec"));
        };
        let imu_path = simrec_path.with_extension("imu.csv");
        let ffb_path = simrec_path.with_extension("ffb.csv");
        let mut imu_writer = BufWriter::new(
            File::create_new(&imu_path)
                .map_err(|e| format!("Cannot create {}: {e}", imu_path.display()))?,
        );
        writeln!(
            imu_writer,
            "timestamp_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,l2_raw,r2_raw,left_vcm,right_vcm"
        ).map_err(|e| format!("Cannot write {}: {e}", imu_path.display()))?;
        Ok(Self {
            path: simrec_path,
            writer,
            imu_writer,
            ffb_path,
            ffb_writer: None,
            started_at: now,
            last_pkt_at: now,
            stage_car,
            is_auto,
        })
    }

    fn write_imu(&mut self, sample: &ImuSample) -> Result<(), String> {
        let Some(elapsed) = sample.captured_at.checked_duration_since(self.started_at) else {
            return Ok(());
        };
        let ms = elapsed.as_millis() as u64;
        let fb = &sample.feedback;
        writeln!(
            self.imu_writer,
            "{ms},{},{},{},{},{},{},{:.2},{},{},{:.4},{:.4}",
            fb.gyro[0],
            fb.gyro[1],
            fb.gyro[2],
            fb.accel[0],
            fb.accel[1],
            fb.accel[2],
            fb.accel_magnitude(),
            fb.l2_analog,
            fb.r2_analog,
            sample.left_vcm,
            sample.right_vcm
        )
        .map_err(|e| {
            format!(
                "Cannot write {}: {e}",
                self.path.with_extension("imu.csv").display()
            )
        })
    }

    fn write_ffb(&mut self, sample: &RbrMemSample, total_steps: u32) -> Result<(), String> {
        if self.ffb_writer.is_none() {
            let mut bw = BufWriter::new(
                File::create_new(&self.ffb_path)
                    .map_err(|e| format!("Cannot create {}: {e}", self.ffb_path.display()))?,
            );
            writeln!(bw, "{FFB_CSV_HEADER}")
                .map_err(|e| format!("Cannot write {}: {e}", self.ffb_path.display()))?;
            info!(
                "Recording synced RBR FFB/wheel sidecar to {}",
                self.ffb_path.display()
            );
            self.ffb_writer = Some(bw);
        }
        if let Some(w) = self.ffb_writer.as_mut() {
            let ms = self.started_at.elapsed().as_millis() as u64;
            sample
                .write_csv_row(w, ms, total_steps)
                .map_err(|e| format!("Cannot write {}: {e}", self.ffb_path.display()))?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        // Attempt every stream even when an earlier flush fails.
        let mut errors = Vec::new();
        if let Err(e) = self.writer.flush() {
            errors.push(format!("Cannot flush {}: {e}", self.path.display()));
        }
        if let Err(e) = self.imu_writer.flush() {
            errors.push(format!(
                "Cannot flush {}: {e}",
                self.path.with_extension("imu.csv").display()
            ));
        }
        if let Some(w) = self.ffb_writer.as_mut()
            && let Err(e) = w.flush()
        {
            errors.push(format!("Cannot flush {}: {e}", self.ffb_path.display()));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn run_engine_loop(
    init_cfg: AppConfig,
    cmd_rx: Receiver<RuntimeCommand>,
    mut ui_tx: triple_buffer::Input<UiSharedSnapshot>,
    mut hud_tx: triple_buffer::Input<HudSnapshot>,
    trace_ring: Arc<Mutex<VecDeque<TraceSample>>>,
    start_time: Instant,
    shutdown: Arc<AtomicBool>,
    mut devices: DeviceIo,
) {
    let _timer_guard = HighResTimerGuard::acquire_1ms();
    let mut recordings_dir = init_cfg
        .recordings_dir()
        .inspect_err(|e| warn!("Recording unavailable: {e}"))
        .ok();
    let mut haptic_cfg = init_cfg.haptics;
    let mut ctrl_cfg = Arc::new(init_cfg.controller);
    let mut active_source = GameId::RbrNgp;
    let mut auto_record_live = init_cfg.auto_record_live;
    let mut bench = SyntheticBenchSource::default();
    let mut replay = Replay::default();
    let mut replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
    let mut sweep = VcmSweepGenerator::default();
    let mut sweep_results = Arc::new(sweep.results.clone());

    let meters = Arc::clone(&devices.meters);
    let mut dsp_inputs: Option<device_io::AudioDspInputs> = None;
    let mut audio_request = AudioRequest {
        preferred: (!init_cfg.preferred_audio_device.is_empty())
            .then(|| init_cfg.preferred_audio_device.clone()),
        reconnect: 0,
        refresh: 0,
        haptics: haptic_cfg,
    };

    // RBR NGP UDP receiver + StagePulsePlugin.dll (:6777) / Linux memory fallback bridge
    let relays = parse_relay_csv(&init_cfg.udp_relay_csv);
    let mut rbr_udp = RbrUdpInput::default();
    rbr_udp.configure(init_cfg.rbr_udp_port, relays);
    let mut rbr_ffb = RbrFfbBridge::new(DEFAULT_RBR_FFB_PORT);
    let mut recorder = Recorder::default();

    let mut last_tick = Instant::now();
    let mut last_ui_pub = Instant::now() - Duration::from_secs(1);

    info!("StagePulse engine thread started");

    while !shutdown.load(Ordering::Relaxed) {
        let now = Instant::now();
        let dt_s = (now - last_tick).as_secs_f64().min(0.05);
        last_tick = now;

        // 1. Drain UI commands
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                RuntimeCommand::Shutdown => {
                    shutdown.store(true, Ordering::SeqCst);
                }
                RuntimeCommand::SetSource(src) => {
                    active_source = src;
                }
                RuntimeCommand::SetStageSurface(surface) => {
                    if let Some(s) = surface {
                        bench.apply_control(BenchControl::SetSurface(s));
                    }
                    replay.set_surface(surface);
                    if let Some(rx) = rbr_udp.receiver.as_mut() {
                        rx.set_stage_surface(surface);
                    }
                }
                RuntimeCommand::Bench(c) => {
                    bench.apply_control(c);
                }
                RuntimeCommand::Replay(c) => {
                    if let Err(e) = replay.apply_control(c) {
                        warn!("Replay control error: {e}");
                    }
                }
                RuntimeCommand::RefreshRecordings => {
                    replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                }
                RuntimeCommand::SetRecordingsDirectory(path) => {
                    // Open writers retain their original paths until the session ends.
                    recordings_dir = Some(path);
                    recorder.error = None;
                    replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                }
                RuntimeCommand::UpdateHapticConfig(cfg) => {
                    haptic_cfg = cfg;
                }
                RuntimeCommand::UpdateControllerConfig(cfg) => {
                    ctrl_cfg = Arc::new(cfg);
                }
                RuntimeCommand::ReconnectAudio(pref) => {
                    audio_request.preferred = pref.filter(|s| !s.is_empty());
                    audio_request.reconnect = audio_request.reconnect.wrapping_add(1);
                    devices.audio_tx.write(audio_request.clone());
                }
                RuntimeCommand::RefreshAudioDevices => {
                    audio_request.refresh = audio_request.refresh.wrapping_add(1);
                    devices.audio_tx.write(audio_request.clone());
                }
                RuntimeCommand::StartSweep => {
                    sweep.start();
                    sweep_results = Arc::new(sweep.results.clone());
                }
                RuntimeCommand::CancelSweep => {
                    sweep.cancel();
                }
                RuntimeCommand::UpdateUdp { port, relays } => {
                    rbr_udp.configure(port, relays);
                }
                RuntimeCommand::ToggleRecording => {
                    if recorder.is_active() {
                        if recorder.stop() {
                            info!("Stopped .simrec + .imu.csv recording");
                        }
                        replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                    } else {
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or_else(|_| start_time.elapsed().as_secs());
                        let fname = format!("stagepulse_session_{ts}.simrec");
                        recorder.start(
                            recordings_dir.as_deref(),
                            &fname,
                            Instant::now(),
                            None,
                            false,
                        );
                    }
                }
                RuntimeCommand::SetAutoRecord(enabled) => {
                    auto_record_live = enabled;
                    if enabled {
                        recorder.error = None;
                    } else if recorder.is_auto() {
                        if recorder.stop() {
                            info!("Stopped auto .simrec + .imu.csv recording");
                        }
                        replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                    }
                }
            }
        }
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        replay.poll_load();

        // Device workers can block; all engine-side exchanges remain non-blocking.
        while let Ok(inputs) = devices.sessions.try_recv() {
            dsp_inputs = Some(inputs);
        }
        let controller_status = devices.controller_rx.read().clone();
        let audio_status = devices.audio_rx.read().clone();

        // 2. Acquire latest telemetry frame (draining all buffered 720 Hz UDP packets!)
        let telem = match active_source {
            GameId::RbrNgp => {
                if let Some(rx) = rbr_udp.receiver.as_mut() {
                    let ffb_sample = rbr_ffb.poll();
                    let (snap, batch) = rx.poll_batch_with_mem(ffb_sample.as_ref());
                    if !batch.is_empty() {
                        let now = Instant::now();
                        for raw in &batch {
                            if auto_record_live && raw.len() >= 60 {
                                let stage_id = i32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
                                let car_id =
                                    i32::from_le_bytes([raw[56], raw[57], raw[58], raw[59]]);
                                if recorder.needs_auto_start((stage_id, car_id)) {
                                    if recorder.is_active() {
                                        let saved = recorder.stop();
                                        replay_files =
                                            Arc::new(list_recordings(recordings_dir.as_deref()));
                                        if !saved {
                                            continue;
                                        }
                                        info!(
                                            "Auto-split .simrec + .imu.csv recording on stage/car change"
                                        );
                                    }
                                    let ts = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_secs())
                                        .unwrap_or_else(|_| start_time.elapsed().as_secs());
                                    let fname =
                                        format!("rbr_stage{stage_id}_car{car_id}_{ts}.simrec");
                                    recorder.start(
                                        recordings_dir.as_deref(),
                                        &fname,
                                        now,
                                        Some((stage_id, car_id)),
                                        true,
                                    );
                                }
                            }
                            recorder.write_frame(now, raw);
                        }
                        if recorder.is_active() {
                            let latest_steps = batch
                                .last()
                                .filter(|raw| raw.len() >= 4)
                                .map(|raw| u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
                                .unwrap_or(0);
                            if let Some(mem_sample) = ffb_sample.as_ref() {
                                recorder.write_ffb(mem_sample, latest_steps);
                            }
                        }
                    } else if recorder.is_idle(Instant::now()) {
                        if recorder.stop() {
                            info!("Auto-saved .simrec + .imu.csv recording after 5s idle");
                        }
                        replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                    }
                    snap
                } else {
                    TelemetrySnapshot {
                        game_id: GameId::RbrNgp,
                        ..Default::default()
                    }
                }
            }
            GameId::ReplayFile => replay.step(dt_s),
            GameId::SyntheticBench => bench.step(dt_s),
        };

        // 3. Advance IMU sweep if running
        let mut effective_haptic = haptic_cfg;
        if sweep.is_active() {
            let prev_len = sweep.results.len();
            sweep.tick(dt_s as f32, controller_status.latest_imu_mag);
            if sweep.results.len() != prev_len {
                sweep_results = Arc::new(sweep.results.clone());
            }
            effective_haptic.sweep_override_hz = sweep.current_freq_hz();
        } else {
            effective_haptic.sweep_override_hz = None;
        }

        // 4. Publish wait-free snapshots into the real-time 4-ch Audio DSP callback (full 720 Hz!)
        meters.latch_impacts(telem.impact_intensity);
        meters.latch_chassis_crash(telem.chassis_crash);
        if let Some(inputs) = dsp_inputs.as_mut() {
            inputs.telemetry.write(telem);
            inputs.config.write(effective_haptic);
        }
        // Only republish audio settings when changed; no request queue can accumulate.
        if audio_request.haptics != effective_haptic {
            audio_request.haptics = effective_haptic;
            devices.audio_tx.write(audio_request.clone());
        }

        // IMU samples retain their acquisition time and meter values across worker handoff.
        while let Ok(sample) = devices.imu.try_recv() {
            recorder.write_imu(&sample);
        }
        devices.controller_tx.write(ControllerFrame {
            telemetry: telem,
            config: Arc::clone(&ctrl_cfg),
            haptics: effective_haptic,
            audio_connected: audio_status.health.connected,
            record_imu: recorder.is_active(),
        });

        let pub_now = Instant::now();
        // 6. Publish UI & HUD snapshots at ~240-250 Hz (decoupled from controller HID tick
        //    and 4 ms idle/batch intervals so 60-144 FPS redraws never reuse stale chart timestamps).
        if should_publish_ui_hud(last_ui_pub, pub_now) {
            last_ui_pub = pub_now;
            let elapsed_s = pub_now.duration_since(start_time).as_secs_f64();
            let (left_vcm, right_vcm, _duck) = meters.load();
            let mut hud = HudSnapshot {
                telem,
                l2_intensity: controller_status.left_trigger.visual_intensity(),
                r2_intensity: controller_status.right_trigger.visual_intensity(),
                left_vcm,
                right_vcm,
                l2_code: [0; 12],
                r2_code: [0; 12],
                time_s: elapsed_s,
            };
            hud.set_trigger_labels(
                &controller_status.left_trigger.short_label(),
                &controller_status.right_trigger.short_label(),
            );
            hud_tx.write(hud);

            let peak_signed_slip = telem
                .slip_pct
                .into_iter()
                .max_by(|a, b| a.abs().total_cmp(&b.abs()))
                .unwrap_or(0.0) as f64
                / 100.0;
            if let Ok(mut ring) = trace_ring.lock() {
                push_trace_sample(
                    &mut ring,
                    TraceSample {
                        time_s: elapsed_s,
                        peak_signed_slip,
                        left_vcm: left_vcm as f64,
                        right_vcm: right_vcm as f64,
                    },
                );
            }

            ui_tx.write(UiSharedSnapshot {
                hud,
                active_source,
                bench_state: bench.state.clone(),
                replay_state: replay.state().clone(),
                replay_files: Arc::clone(&replay_files),
                controller: controller_status,
                audio_health: audio_status.health,
                audio_devices: audio_status.devices,
                rbr_udp_listen_port: rbr_udp.listen_port,
                rbr_udp_error: rbr_udp.error.clone(),
                sweep_active: sweep.is_active(),
                sweep_progress: sweep.progress(),
                sweep_results: Arc::clone(&sweep_results),
                sweep_suggestion: sweep.suggest_calibration(),
                recording_active: recorder.is_active(),
                recording_error: recorder.error.clone(),
                rbr_ffb_source: rbr_ffb.source(),
            });
        }

        // Target ~250 Hz engine tick in bench/replay mode or when UDP is unavailable
        // (keeps ~240-250 Hz UI chart snapshots; live RBR UDP poll paces itself at ~720 Hz
        // with a 4 ms idle timeout).
        if active_source != GameId::RbrNgp || rbr_udp.receiver.is_none() {
            thread::sleep(NON_RBR_LOOP_SLEEP);
        }
    }

    info!("Shutting down StagePulse engine — stopping device workers");
    recorder.stop();
    // Preserve shutdown flush failures for the final snapshot as well as the log.
    let final_snapshot = ui_tx.input_buffer_mut();
    final_snapshot.recording_active = false;
    final_snapshot.recording_error = recorder.error;
    ui_tx.publish();
}

#[inline]
fn should_publish_ui_hud(last_ui_pub: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last_ui_pub) >= UI_HUD_PUBLISH_INTERVAL
}

fn push_trace_sample(ring: &mut VecDeque<TraceSample>, sample: TraceSample) {
    if !sample.time_s.is_finite() {
        return;
    }
    if let Some(last) = ring.back_mut() {
        if sample.time_s < last.time_s {
            ring.clear();
        } else if (sample.time_s - last.time_s).abs() < 1e-9 {
            *last = sample;
            return;
        }
    }
    ring.push_back(sample);
    let cutoff = sample.time_s - TRACE_RING_WINDOW_S;
    while ring.front().is_some_and(|first| {
        first.time_s < cutoff
            && (cutoff - first.time_s > 1.0
                || ring.get(1).is_some_and(|second| second.time_s < cutoff))
    }) {
        ring.pop_front();
    }
    while ring.len() > TRACE_RING_MAX_LEN {
        ring.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_telemetry::NGP_PACKET_SIZE;
    use std::net::UdpSocket;

    struct RecordingTestDirectory(PathBuf);

    impl RecordingTestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "stagepulse-recording-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for RecordingTestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recording_errors_reach_ui_and_clear_after_successful_retry() {
        let directory = RecordingTestDirectory::new();
        let blocked_path = directory.0.join("file-instead-of-directory");
        std::fs::write(&blocked_path, b"occupied").unwrap();
        let config = AppConfig {
            rbr_udp_port: 0,
            recordings_dir: Some(blocked_path),
            auto_record_live: false,
            ..Default::default()
        };
        let start = Instant::now();
        let shutdown = Arc::new(AtomicBool::new(false));
        let devices = DeviceIo::spawn_with(&config, Arc::clone(&shutdown), start, |_| {}, |_| {});
        let (cmd_tx, cmd_rx) = bounded(128);
        let (ui_tx, ui_rx) = triple_buffer::triple_buffer(&UiSharedSnapshot::default());
        let (hud_tx, hud_rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let trace_ring = Arc::new(Mutex::new(VecDeque::new()));
        let trace = Arc::clone(&trace_ring);
        let stop = Arc::clone(&shutdown);
        let worker = thread::spawn(move || {
            run_engine_loop(config, cmd_rx, ui_tx, hud_tx, trace, start, stop, devices);
        });
        let mut runtime = StagePulseRuntime {
            cmd_tx,
            ui_rx,
            hud_rx: Some(hud_rx),
            start_time: start,
            trace_ring,
            shutdown_flag: shutdown,
            worker: Some(worker),
        };
        runtime
            .cmd_tx
            .send(RuntimeCommand::ToggleRecording)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let snapshot = runtime.ui_rx.read();
            if let Some(error) = &snapshot.recording_error {
                assert!(error.contains("file-instead-of-directory"), "{error}");
                assert!(!snapshot.recording_active);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "recording error never reached UI"
            );
            thread::sleep(Duration::from_millis(2));
        }
        runtime
            .cmd_tx
            .send(RuntimeCommand::SetRecordingsDirectory(directory.0.clone()))
            .unwrap();
        runtime
            .cmd_tx
            .send(RuntimeCommand::ToggleRecording)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !runtime.ui_rx.read().recording_active {
            assert!(Instant::now() < deadline, "recording retry never started");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(runtime.ui_rx.read().recording_error.is_none());
        runtime.shutdown();
        assert!(!runtime.ui_rx.read().recording_active);
        assert!(runtime.ui_rx.read().recording_error.is_none());
    }

    #[test]
    fn same_second_recordings_preserve_captures_and_matching_sidecars() {
        let directory = RecordingTestDirectory::new();
        let mut captures = Vec::new();
        for (stem, stage_car) in [
            ("stagepulse_session_1234567890", None),
            ("rbr_stage1_car2_1234567890", Some((1, 2))),
        ] {
            for index in 0..3 {
                let now = Instant::now();
                let mut rec = ActiveRecording::open(
                    Some(&directory.0),
                    &format!("{stem}.simrec"),
                    now,
                    stage_car,
                    stage_car.is_some(),
                )
                .unwrap();
                let expected_stem = if index == 0 {
                    stem.to_owned()
                } else {
                    format!("{stem}_{index}")
                };
                assert_eq!(
                    rec.path,
                    directory.0.join(format!("{expected_stem}.simrec"))
                );
                assert!(!rec.ffb_path.exists(), "FFB sidecars should remain lazy");
                rec.writer.write_frame(0, &[index]).unwrap();
                rec.write_imu(&ImuSample {
                    captured_at: now,
                    feedback: platform_io::InputFeedback::default(),
                    left_vcm: f32::from(index),
                    right_vcm: 0.0,
                })
                .unwrap();
                rec.write_ffb(&RbrMemSample::default(), u32::from(index))
                    .unwrap();
                rec.flush().unwrap();
                let paths = [
                    rec.path.clone(),
                    rec.path.with_extension("imu.csv"),
                    rec.path.with_extension("ffb.csv"),
                ];
                let contents = paths.each_ref().map(|p| std::fs::read(p).unwrap());
                assert_eq!(String::from_utf8_lossy(&contents[1]).lines().count(), 2);
                assert_eq!(String::from_utf8_lossy(&contents[2]).lines().count(), 2);
                captures.push((paths, contents, index));
            }
        }
        assert_eq!(list_simrec_files(&directory.0).len(), 6);
        for (paths, contents, index) in captures {
            for (path, original) in paths.iter().zip(contents) {
                assert_eq!(std::fs::read(path).unwrap(), original);
            }
            let frames = sim_telemetry::SimRecReader::open(&paths[0])
                .unwrap()
                .read_all()
                .unwrap();
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].payload, vec![index]);
        }
    }

    #[test]
    fn recording_skips_orphan_sidecars_and_never_replaces_late_ffb_files() {
        let directory = RecordingTestDirectory::new();
        let existing = [
            directory.0.join("session.imu.csv"),
            directory.0.join("session_1.ffb.csv"),
            directory.0.join("session_2.simrec"),
        ];
        for path in &existing {
            std::fs::write(path, b"previous capture").unwrap();
        }
        let mut rec = ActiveRecording::open(
            Some(&directory.0),
            "session.simrec",
            Instant::now(),
            None,
            false,
        )
        .unwrap();
        assert_eq!(rec.path, directory.0.join("session_3.simrec"));
        assert!(!directory.0.join("session.simrec").exists());
        assert!(!directory.0.join("session_1.simrec").exists());
        // A sidecar introduced after reserving the basename must also remain untouched.
        std::fs::write(&rec.ffb_path, b"late sidecar").unwrap();
        assert!(rec.write_ffb(&RbrMemSample::default(), 0).is_err());
        rec.flush().unwrap();
        assert_eq!(std::fs::read(&rec.ffb_path).unwrap(), b"late sidecar");
        for path in existing {
            assert_eq!(std::fs::read(path).unwrap(), b"previous capture");
        }
    }

    #[test]
    fn simultaneous_recordings_reserve_distinct_basenames() {
        let directory = RecordingTestDirectory::new();
        let barrier = std::sync::Barrier::new(4);
        let mut paths = thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        let mut rec = ActiveRecording::open(
                            Some(&directory.0),
                            "session.simrec",
                            Instant::now(),
                            None,
                            false,
                        )
                        .unwrap();
                        rec.flush().unwrap();
                        rec.path.clone()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), 4);
        for path in paths {
            sim_telemetry::SimRecReader::open(&path).unwrap();
            assert!(path.with_extension("imu.csv").is_file());
        }
    }

    #[test]
    fn stalled_devices_do_not_stop_live_hud_or_lose_recorded_udp_frames() {
        // Block both workers explicitly, reproducing DSX reply waits and audio reconnect sleeps
        // without opening hardware. Dropping the release senders also unblocks on assertion failure.
        let (release_controller, controller_wait) = bounded::<()>(0);
        let (release_audio, audio_wait) = bounded::<()>(0);
        let (controller_observed, controller_frame) = bounded(1);
        let (audio_observed, audio_request) = bounded(1);
        let (dsp_outputs, dsp_receivers) = bounded(1);
        let start = Instant::now();
        let directory = std::env::temp_dir().join(format!(
            "stagepulse-device-stall-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(directory.clone());
        let reserved_port = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = reserved_port.local_addr().unwrap().port();
        let config = AppConfig {
            rbr_udp_port: port,
            recordings_dir: Some(directory.clone()),
            auto_record_live: true,
            ..Default::default()
        };
        let shutdown = Arc::new(AtomicBool::new(false));
        let devices = DeviceIo::spawn_with(
            &config,
            Arc::clone(&shutdown),
            start,
            move |mut worker| {
                let _ = controller_wait.recv();
                let _ = controller_observed.send(worker.frames.read().clone());
            },
            move |mut worker| {
                let _ = audio_wait.recv();
                let _ = audio_observed.send(worker.requests.read().clone());
                let (telemetry, telem_rx) =
                    triple_buffer::triple_buffer(&TelemetrySnapshot::default());
                let (config, cfg_rx) = triple_buffer::triple_buffer(&HapticConfig::default());
                let _ = worker
                    .sessions
                    .send(device_io::AudioDspInputs { telemetry, config });
                let _ = dsp_outputs.send((telem_rx, cfg_rx));
            },
        );
        let (cmd_tx, cmd_rx) = bounded(128);
        let (ui_tx, ui_rx) = triple_buffer::triple_buffer(&UiSharedSnapshot::default());
        let (hud_tx, hud_rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let trace_ring = Arc::new(Mutex::new(VecDeque::new()));
        let trace = Arc::clone(&trace_ring);
        let stop = Arc::clone(&shutdown);
        drop(reserved_port);
        let worker = thread::spawn(move || {
            run_engine_loop(config, cmd_rx, ui_tx, hud_tx, trace, start, stop, devices);
        });
        let mut runtime = StagePulseRuntime {
            cmd_tx,
            ui_rx,
            hud_rx: Some(hud_rx),
            start_time: start,
            trace_ring,
            shutdown_flag: shutdown,
            worker: Some(worker),
        };
        // Unblock before runtime's joining Drop, including when an assertion panics.
        let release_workers = (release_controller, release_audio);

        let deadline = Instant::now() + Duration::from_secs(3);
        while runtime.ui_rx.read().rbr_udp_listen_port != Some(port) {
            assert!(
                Instant::now() < deadline,
                "engine failed to bind UDP while devices stalled"
            );
            thread::sleep(Duration::from_millis(2));
        }
        let haptics = HapticConfig {
            master_gain: 0.37,
            ..Default::default()
        };
        runtime
            .cmd_tx
            .send(RuntimeCommand::UpdateHapticConfig(haptics))
            .unwrap();
        runtime
            .cmd_tx
            .send(RuntimeCommand::ReconnectAudio(Some("old".into())))
            .unwrap();
        runtime
            .cmd_tx
            .send(RuntimeCommand::ReconnectAudio(Some("latest".into())))
            .unwrap();
        runtime
            .cmd_tx
            .send(RuntimeCommand::RefreshAudioDevices)
            .unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut packet = [0u8; NGP_PACKET_SIZE];
        let mut sent = 0u32;
        let mut hud_updates = 0;
        let mut last_hud_time = 0.0;
        let stalled_until = Instant::now() + Duration::from_millis(820);
        while Instant::now() < stalled_until {
            // Match RBR's ~720 Hz delivery in 10-packet batches.
            for _ in 0..10 {
                sent += 1;
                packet[..4].copy_from_slice(&sent.to_le_bytes());
                sender.send_to(&packet, ("127.0.0.1", port)).unwrap();
            }
            thread::sleep(Duration::from_millis(14));
            let hud = runtime.ui_rx.read().hud;
            if hud.time_s > last_hud_time {
                hud_updates += 1;
                last_hud_time = hud.time_s;
            }
        }
        assert!(
            hud_updates >= 30,
            "HUD froze during device stalls: {hud_updates} updates"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while runtime.ui_rx.read().hud.telem.frame_counter < sent as u64 {
            assert!(
                Instant::now() < deadline,
                "engine stopped draining live UDP"
            );
            thread::sleep(Duration::from_millis(2));
        }
        // Resuming devices consumes current state, rather than replaying stale telemetry/actions.
        drop(release_workers);
        let observed = controller_frame
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(observed.telemetry.frame_counter, sent as u64);
        assert_eq!(observed.haptics, haptics);
        let request = audio_request.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(request.preferred.as_deref(), Some("latest"));
        assert_eq!(request.reconnect, 2);
        assert_eq!(request.refresh, 1);
        let (mut telem_rx, mut cfg_rx) =
            dsp_receivers.recv_timeout(Duration::from_secs(2)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while telem_rx.read().frame_counter != sent as u64 {
            assert!(
                Instant::now() < deadline,
                "reconnected DSP did not receive telemetry"
            );
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(*cfg_rx.read(), haptics);
        runtime.shutdown();

        let files = list_simrec_files(&directory);
        assert_eq!(files.len(), 1);
        let frames = sim_telemetry::SimRecReader::open(&files[0])
            .unwrap()
            .read_all()
            .unwrap();
        let steps: Vec<_> = frames
            .iter()
            .map(|frame| u32::from_le_bytes(frame.payload[..4].try_into().unwrap()))
            .collect();
        assert_eq!(
            steps,
            (1..=sent).collect::<Vec<_>>(),
            "recording lost UDP frames during device stalls"
        );
    }

    fn udp_input_on_free_port() -> RbrUdpInput {
        let receiver = RbrNgpReceiver::bind(0, Vec::new()).unwrap();
        let listen_port = Some(receiver.local_addr().unwrap().port());
        RbrUdpInput {
            receiver: Some(receiver),
            listen_port,
            error: None,
        }
    }

    fn send_and_poll(input: &mut RbrUdpInput) -> Vec<u8> {
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        let packet = vec![0; NGP_PACKET_SIZE];
        sender
            .send_to(&packet, ("127.0.0.1", input.listen_port.unwrap()))
            .unwrap();
        let (_, batch) = input.receiver.as_mut().unwrap().poll_batch();
        assert_eq!(batch, vec![packet.clone()]);
        packet
    }

    #[test]
    fn udp_reapply_same_port_keeps_telemetry_and_updates_relays() {
        let mut input = udp_input_on_free_port();
        let port = input.listen_port.unwrap();
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        relay
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();

        send_and_poll(&mut input);
        input.configure(port, vec![relay.local_addr().unwrap()]);
        assert!(input.error.is_none());
        assert_eq!(input.listen_port, Some(port));
        let packet = send_and_poll(&mut input);
        let mut buffer = [0; NGP_PACKET_SIZE];
        let (n, _) = relay.recv_from(&mut buffer).unwrap();
        assert_eq!(&buffer[..n], packet.as_slice());

        // An empty relay list also applies without reopening the socket.
        input.configure(port, Vec::new());
        send_and_poll(&mut input);
        relay.set_nonblocking(true).unwrap();
        assert_eq!(
            relay.recv_from(&mut buffer).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn udp_busy_replacement_preserves_receiver_and_existing_relays() {
        let mut input = udp_input_on_free_port();
        let original_port = input.listen_port.unwrap();
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        relay
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        input.configure(original_port, vec![relay.local_addr().unwrap()]);
        let occupied = UdpSocket::bind("127.0.0.1:0").unwrap();

        input.configure(occupied.local_addr().unwrap().port(), Vec::new());
        assert_eq!(input.listen_port, Some(original_port));
        assert!(
            input
                .error
                .as_ref()
                .unwrap()
                .contains(&format!("Still listening on port {original_port}"))
        );
        let packet = send_and_poll(&mut input);
        let mut buffer = [0; NGP_PACKET_SIZE];
        let (n, _) = relay.recv_from(&mut buffer).unwrap();
        assert_eq!(&buffer[..n], packet.as_slice());

        input.configure(original_port, Vec::new());
        assert!(input.error.is_none());
    }

    #[test]
    fn udp_initial_bind_failure_is_visible_and_can_be_retried() {
        let occupied = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let mut input = RbrUdpInput::default();
        input.configure(port, Vec::new());
        assert!(input.receiver.is_none());
        assert!(input.listen_port.is_none());
        assert!(
            input
                .error
                .as_ref()
                .unwrap()
                .contains("Apply UDP / Relay to retry")
        );

        drop(occupied);
        input.configure(port, Vec::new());
        assert!(input.error.is_none());
        assert_eq!(input.listen_port, Some(port));
        send_and_poll(&mut input);
    }

    fn collect_publish_timestamps_and_ui_samples(
        rx: &mut RbrNgpReceiver,
        duration: Duration,
    ) -> (Vec<f64>, usize, usize) {
        let _timer_guard = HighResTimerGuard::acquire_1ms();
        let (mut hud_tx, mut hud_rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let start = Instant::now();
        let mut last_ui_pub = start - Duration::from_secs(1);
        let mut published_ts = Vec::new();
        let mut packets_processed = 0usize;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_ui = Arc::clone(&stop);

        // Simulate a steady ~62.5 FPS (16 ms) UI consumer reading the triple buffer.
        let ui_handle = thread::spawn(move || {
            let mut last_t = -1.0f64;
            let mut stale_redraws = 0usize;
            let mut total_redraws = 0usize;
            // Give the publisher one tick to publish the initial timestamp.
            thread::sleep(Duration::from_millis(8));
            while !stop_ui.load(Ordering::Relaxed) {
                let t = hud_rx.read().time_s;
                if total_redraws > 0 && (t - last_t).abs() < 1e-9 {
                    stale_redraws += 1;
                }
                last_t = t;
                total_redraws += 1;
                thread::sleep(Duration::from_millis(16));
            }
            (total_redraws, stale_redraws)
        });

        while start.elapsed() < duration {
            let (snap, batch) = rx.poll_batch_with_mem(None);
            packets_processed += batch.len();
            let pub_now = Instant::now();
            if should_publish_ui_hud(last_ui_pub, pub_now) {
                last_ui_pub = pub_now;
                let elapsed_s = pub_now.duration_since(start).as_secs_f64();
                hud_tx.write(HudSnapshot {
                    telem: snap,
                    time_s: elapsed_s,
                    ..Default::default()
                });
                published_ts.push(elapsed_s);
            }
        }

        stop.store(true, Ordering::Relaxed);
        let (total_redraws, stale_redraws) = ui_handle.join().unwrap();
        assert!(
            total_redraws >= 10,
            "expected >=10 UI frames, got {total_redraws}"
        );
        (published_ts, packets_processed, stale_redraws)
    }

    #[test]
    fn non_rbr_sleep_period_always_exceeds_publish_threshold() {
        assert!(NON_RBR_LOOP_SLEEP > UI_HUD_PUBLISH_INTERVAL);
        let t0 = Instant::now();
        assert!(!should_publish_ui_hud(t0, t0 + Duration::from_millis(2)));
        assert!(should_publish_ui_hud(t0, t0 + NON_RBR_LOOP_SLEEP));
    }

    #[test]
    fn rbr_ngp_idle_publishes_smoothly_without_stale_62fps_redraws() {
        let mut rx = RbrNgpReceiver::bind(0, Vec::new()).unwrap();
        let (ts, packets, stale_redraws) =
            collect_publish_timestamps_and_ui_samples(&mut rx, Duration::from_millis(260));

        assert_eq!(packets, 0);
        assert!(
            ts.len() >= 35,
            "expected >=135 Hz idle snapshot rate (~250 Hz target), got {} over 260ms",
            ts.len()
        );
        let max_gap_ms = ts
            .windows(2)
            .map(|w| (w[1] - w[0]) * 1000.0)
            .fold(0.0f64, f64::max);
        assert!(
            max_gap_ms < 12.0,
            "idle snapshot gap exceeded 12ms (max={max_gap_ms:.2}ms)"
        );
        assert_eq!(
            stale_redraws, 0,
            "62 FPS UI reused previous chart timestamp {stale_redraws} times while idle"
        );
    }

    #[test]
    fn rbr_ngp_batched_720hz_stream_publishes_smoothly_without_stale_62fps_redraws() {
        let mut rx = RbrNgpReceiver::bind(0, Vec::new()).unwrap();
        let rx_port = rx.local_addr().unwrap().port();
        let rx_addr = std::net::SocketAddr::from(([127, 0, 0, 1], rx_port));

        let tx_done = Arc::new(AtomicBool::new(false));
        let tx_stop = Arc::clone(&tx_done);

        // Send ~720 packets/sec in 10-packet batches every ~14 ms (reproducing batched .simrec UDP).
        let sender = thread::spawn(move || {
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut pkt = [0u8; NGP_PACKET_SIZE];
            let mut step = 1u32;
            while !tx_stop.load(Ordering::Relaxed) {
                for _ in 0..10 {
                    pkt[0..4].copy_from_slice(&step.to_le_bytes());
                    step += 1;
                    let _ = sock.send_to(&pkt, rx_addr);
                }
                thread::sleep(Duration::from_millis(14));
            }
        });

        let (ts, packets, stale_redraws) =
            collect_publish_timestamps_and_ui_samples(&mut rx, Duration::from_millis(280));
        tx_done.store(true, Ordering::Relaxed);
        sender.join().unwrap();

        assert!(
            packets >= 120,
            "expected batched 720 Hz UDP packets to be processed, got {packets}"
        );
        assert!(
            ts.len() >= 38,
            "expected >=135 Hz snapshot rate during batched telemetry, got {} over 280ms",
            ts.len()
        );
        let max_gap_ms = ts
            .windows(2)
            .map(|w| (w[1] - w[0]) * 1000.0)
            .fold(0.0f64, f64::max);
        assert!(
            max_gap_ms < 12.0,
            "batched telemetry snapshot gap exceeded 12ms (max={max_gap_ms:.2}ms)"
        );
        assert_eq!(
            stale_redraws, 0,
            "62 FPS UI reused previous chart timestamp {stale_redraws} times during batched telemetry"
        );
    }
}
