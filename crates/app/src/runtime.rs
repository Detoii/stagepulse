//! 4-domain lock-free runtime connecting Telemetry, Audio DSP, Controller I/O, and UI/Overlay.

use crate::config::AppConfig;
use crossbeam_channel::{Receiver, Sender, bounded};
use haptics_dsp::{HapticConfig, SweepPoint, VcmSweepGenerator};
use platform_io::{
    AudioDeviceInfo, AudioEngine, AudioHealth, AudioMetersAtomic, ControllerConfig,
    ControllerRuntime, ControllerStatus, InputFeedback,
};
use sim_telemetry::{
    BenchControl, BenchState, DEFAULT_RBR_FFB_PORT, DEFAULT_RBR_PORT, FFB_CSV_HEADER, GameId,
    RbrFfbBridge, RbrFfbSource, RbrMemSample, RbrNgpReceiver, ReplayControl, ReplayUiState,
    SimRecPlayer, SimRecWriter, SyntheticBenchSource, TelemetrySnapshot, list_simrec_files,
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
const CTRL_TICK_INTERVAL: Duration = Duration::from_millis(14);
const NON_RBR_LOOP_SLEEP: Duration = Duration::from_millis(4);
const AUDIO_HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(500);
const AUDIO_RETRY_INTERVAL: Duration = Duration::from_secs(3);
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
                run_engine_loop(
                    init_cfg,
                    cmd_rx,
                    ui_tx,
                    hud_tx,
                    trace_clone,
                    start_time,
                    stop_clone,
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
            let active = unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR;
            Self { active }
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self {}
        }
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

fn run_engine_loop(
    init_cfg: AppConfig,
    cmd_rx: Receiver<RuntimeCommand>,
    mut ui_tx: triple_buffer::Input<UiSharedSnapshot>,
    mut hud_tx: triple_buffer::Input<HudSnapshot>,
    trace_ring: Arc<Mutex<VecDeque<TraceSample>>>,
    start_time: Instant,
    shutdown: Arc<AtomicBool>,
) {
    let _timer_guard = HighResTimerGuard::acquire_1ms();
    let mut recordings_dir = init_cfg.recordings_dir()
        .inspect_err(|e| warn!("Recording unavailable: {e}"))
        .ok();
    let mut haptic_cfg = init_cfg.haptics;
    let mut ctrl_cfg = init_cfg.controller;
    let mut active_source = GameId::RbrNgp;
    let mut auto_record_live = init_cfg.auto_record_live;
    let mut bench = SyntheticBenchSource::default();
    let mut replay = SimRecPlayer::default();
    let mut replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
    let mut sweep = VcmSweepGenerator::default();
    let mut sweep_results = Arc::new(sweep.results.clone());

    // Audio DSP wait-free channels + engine
    let meters = Arc::new(AudioMetersAtomic::default());
    let mut audio_engine = AudioEngine::new(Arc::clone(&meters));
    let mut preferred_audio: Option<String> =
        (!init_cfg.preferred_audio_device.is_empty()).then(|| init_cfg.preferred_audio_device.clone());
    let (mut dsp_telem_tx, dsp_telem_rx) = triple_buffer::triple_buffer(&TelemetrySnapshot::default());
    let (mut dsp_cfg_tx, dsp_cfg_rx) = triple_buffer::triple_buffer(&haptic_cfg);
    let _ = audio_engine.start(preferred_audio.as_deref(), dsp_telem_rx, dsp_cfg_rx);
    let mut audio_devices = Arc::new(AudioEngine::enumerate_devices());

    // RBR NGP UDP receiver + StagePulsePlugin.dll (:6777) / Linux memory fallback bridge
    let relays = parse_relay_csv(&init_cfg.udp_relay_csv);
    let mut rbr_udp = RbrUdpInput::default();
    rbr_udp.configure(init_cfg.rbr_udp_port, relays);
    let mut rbr_ffb = RbrFfbBridge::new(DEFAULT_RBR_FFB_PORT);
    struct ActiveRecording {
        writer: SimRecWriter,
        imu_writer: Option<BufWriter<File>>,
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
            let directory = directory.ok_or(
                "Recordings directory unavailable; set an absolute path in Diagnostics",
            )?;
            std::fs::create_dir_all(directory)
                .map_err(|e| format!("Cannot create {}: {e}", directory.display()))?;
            let simrec_path = directory.join(filename);
            let writer = SimRecWriter::create(&simrec_path).map_err(|e| e.to_string())?;
            let imu_path = simrec_path.with_extension("imu.csv");
            let ffb_path = simrec_path.with_extension("ffb.csv");
            let imu_writer = File::create(&imu_path).ok().map(|f| {
                let mut bw = BufWriter::new(f);
                let _ = writeln!(
                    bw,
                    "timestamp_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,l2_raw,r2_raw,left_vcm,right_vcm"
                );
                bw
            });
            Ok(Self {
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

        fn write_imu(&mut self, fb: &InputFeedback, left_vcm: f32, right_vcm: f32) {
            if let Some(w) = self.imu_writer.as_mut() {
                let ms = self.started_at.elapsed().as_millis() as u64;
                let _ = writeln!(
                    w,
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
                    left_vcm,
                    right_vcm
                );
            }
        }

        fn write_ffb(&mut self, sample: &RbrMemSample, total_steps: u32) {
            if self.ffb_writer.is_none() {
                self.ffb_writer = File::create(&self.ffb_path).ok().map(|f| {
                    let mut bw = BufWriter::new(f);
                    let _ = writeln!(bw, "{FFB_CSV_HEADER}");
                    info!(
                        "Recording synced RBR FFB/wheel sidecar to {}",
                        self.ffb_path.display()
                    );
                    bw
                });
            }
            if let Some(w) = self.ffb_writer.as_mut() {
                let ms = self.started_at.elapsed().as_millis() as u64;
                let _ = sample.write_csv_row(w, ms, total_steps);
            }
        }

        fn flush(&mut self) {
            let _ = self.writer.flush();
            if let Some(w) = self.imu_writer.as_mut() {
                let _ = w.flush();
            }
            if let Some(w) = self.ffb_writer.as_mut() {
                let _ = w.flush();
            }
        }
    }
    let mut recorder: Option<ActiveRecording> = None;
    let mut imu_batch: Vec<InputFeedback> = Vec::with_capacity(16);

    // Controller I/O runtime (Auto -> DSX v3 if active, else Native HID)
    let mut controller = ControllerRuntime::default();

    let mut last_tick = Instant::now();
    let mut last_audio_health_check = Instant::now();
    let mut last_audio_retry = Instant::now();
    let mut last_ctrl_tick = Instant::now() - Duration::from_secs(1);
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
                    replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                }
                RuntimeCommand::UpdateHapticConfig(cfg) => {
                    haptic_cfg = cfg;
                }
                RuntimeCommand::UpdateControllerConfig(cfg) => {
                    ctrl_cfg = cfg;
                }
                RuntimeCommand::ReconnectAudio(pref) => {
                    preferred_audio = pref.filter(|s| !s.is_empty());
                    reconnect_audio_stream(
                        &mut audio_engine,
                        preferred_audio.as_deref(),
                        &haptic_cfg,
                        &mut dsp_telem_tx,
                        &mut dsp_cfg_tx,
                        &mut audio_devices,
                    );
                }
                RuntimeCommand::RefreshAudioDevices => {
                    audio_devices = Arc::new(AudioEngine::enumerate_devices());
                    audio_engine.refresh_loopback_status();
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
                    if let Some(mut rec) = recorder.take() {
                        rec.flush();
                        replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                        info!("Stopped .simrec + .imu.csv recording");
                    } else {
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or_else(|_| start_time.elapsed().as_secs());
                        let fname = format!("stagepulse_session_{ts}.simrec");
                        match ActiveRecording::open(
                            recordings_dir.as_deref(),
                            &fname,
                            Instant::now(),
                            None,
                            false,
                        ) {
                            Ok(rec) => {
                                info!("Started manual recording to {fname} (+ .imu.csv)");
                                recorder = Some(rec);
                            }
                            Err(e) => warn!("Failed to start recording: {e}"),
                        }
                    }
                }
                RuntimeCommand::SetAutoRecord(enabled) => {
                    auto_record_live = enabled;
                    if !enabled && recorder.as_ref().is_some_and(|r| r.is_auto) {
                        if let Some(mut rec) = recorder.take() {
                            rec.flush();
                            replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                            info!("Stopped auto .simrec + .imu.csv recording");
                        }
                    }
                }
            }
        }
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        // Fast 500 ms audio stream watchdog so PipeWire/WirePlumber suspensions or target drops
        // (e.g. udev/ALSA reload on game launch) are detected immediately instead of stalling flat.
        if last_audio_health_check.elapsed() >= AUDIO_HEALTH_POLL_INTERVAL {
            let check_now = Instant::now();
            last_audio_health_check = check_now;
            if audio_engine.health.connected && !audio_engine.check_health() {
                // Schedule first reconnect attempt in ~1 s (gives WirePlumber time to finish
                // recreating the DualSense ALSA sink after udev reload).
                last_audio_retry = check_now
                    .checked_sub(AUDIO_RETRY_INTERVAL - Duration::from_secs(1))
                    .unwrap_or(check_now);
            }
        }

        // Periodic hotplug retry for 4-ch audio & DSX loopback health poll every 3 s
        if last_audio_retry.elapsed() >= AUDIO_RETRY_INTERVAL {
            last_audio_retry = Instant::now();
            if !audio_engine.health.connected {
                reconnect_audio_stream(
                    &mut audio_engine,
                    preferred_audio.as_deref(),
                    &haptic_cfg,
                    &mut dsp_telem_tx,
                    &mut dsp_cfg_tx,
                    &mut audio_devices,
                );
            } else {
                audio_engine.refresh_loopback_status();
            }
        }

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
                                let car_id = i32::from_le_bytes([raw[56], raw[57], raw[58], raw[59]]);
                                let need_new = match &recorder {
                                    None => true,
                                    Some(rec) => rec.is_auto && rec.stage_car != Some((stage_id, car_id)),
                                };
                                if need_new {
                                    if let Some(mut old) = recorder.take() {
                                        old.flush();
                                        replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                                        info!("Auto-split .simrec + .imu.csv recording on stage/car change");
                                    }
                                    let ts = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_secs())
                                        .unwrap_or_else(|_| start_time.elapsed().as_secs());
                                    let fname = format!("rbr_stage{stage_id}_car{car_id}_{ts}.simrec");
                                    match ActiveRecording::open(
                                        recordings_dir.as_deref(),
                                        &fname,
                                        now,
                                        Some((stage_id, car_id)),
                                        true,
                                    ) {
                                        Ok(rec) => {
                                            info!("Auto-recording live stage to {fname} (+ .imu.csv)");
                                            recorder = Some(rec);
                                        }
                                        Err(e) => warn!("Failed to auto-create recording {fname}: {e}"),
                                    }
                                }
                            }
                            if let Some(rec) = recorder.as_mut() {
                                let ms = rec.started_at.elapsed().as_millis() as u64;
                                let _ = rec.writer.write_frame(ms, raw);
                                rec.last_pkt_at = now;
                            }
                        }
                        if let Some(rec) = recorder.as_mut() {
                            let latest_steps = batch
                                .last()
                                .filter(|raw| raw.len() >= 4)
                                .map(|raw| u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
                                .unwrap_or(0);
                            if let Some(mem_sample) = ffb_sample.as_ref() {
                                rec.write_ffb(mem_sample, latest_steps);
                            }
                        }
                    } else if recorder
                        .as_ref()
                        .is_some_and(|r| r.is_auto && r.last_pkt_at.elapsed() > Duration::from_secs(5))
                    {
                        if let Some(mut rec) = recorder.take() {
                            rec.flush();
                            replay_files = Arc::new(list_recordings(recordings_dir.as_deref()));
                            info!("Auto-saved .simrec + .imu.csv recording after 5s idle");
                        }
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
            sweep.tick(dt_s as f32, controller.status.latest_imu_mag);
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
        dsp_telem_tx.write(telem);
        dsp_cfg_tx.write(effective_haptic);

        // 4b. Drain full-rate (~250 Hz USB) DualSense IMU reports synced to `.simrec` clock
        if let Some(rec) = recorder.as_mut() {
            imu_batch.clear();
            controller.poll_imu_batch(&mut imu_batch);
            if !imu_batch.is_empty() {
                let (lv, rv, _) = meters.load();
                for fb in &imu_batch {
                    rec.write_imu(fb, lv, rv);
                }
            }
        }

        // 4c. Fast 8 ms lightweight USB audio-haptics keepalive (valid_flag0 = 0x00) to
        //     immediately defeat Proton/Wine `winedevice.exe` legacy-rumble mute writes
        //     without disturbing adaptive triggers or LEDs.
        controller.pump_usb_audio_keepalive(audio_engine.health.connected);

        // 5. Pace Controller HID/DSX writes cleanly to ~60-70 Hz (never flood USB HID
        //    triggers at 720 Hz during live RBR telemetry).
        let pub_now = Instant::now();
        if pub_now.duration_since(last_ctrl_tick) >= CTRL_TICK_INTERVAL {
            last_ctrl_tick = pub_now;
            let elapsed_s = start_time.elapsed().as_secs_f64();
            let flash_on = ((elapsed_s * 12.0) as u64) % 2 == 0;
            controller.tick(
                &telem,
                &ctrl_cfg,
                &effective_haptic,
                audio_engine.health.connected,
                flash_on,
            );
        }

        // 6. Publish UI & HUD snapshots at ~240-250 Hz (decoupled from controller HID tick
        //    and 4 ms idle/batch intervals so 60-144 FPS redraws never reuse stale chart timestamps).
        if should_publish_ui_hud(last_ui_pub, pub_now) {
            last_ui_pub = pub_now;
            let elapsed_s = pub_now.duration_since(start_time).as_secs_f64();
            let (left_vcm, right_vcm, _duck) = meters.load();
            let mut hud = HudSnapshot {
                telem,
                l2_intensity: controller.status.left_trigger.visual_intensity(),
                r2_intensity: controller.status.right_trigger.visual_intensity(),
                left_vcm,
                right_vcm,
                l2_code: [0; 12],
                r2_code: [0; 12],
                time_s: elapsed_s,
            };
            hud.set_trigger_labels(
                &controller.status.left_trigger.short_label(),
                &controller.status.right_trigger.short_label(),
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
                replay_state: replay.state.clone(),
                replay_files: Arc::clone(&replay_files),
                controller: controller.status.clone(),
                audio_health: audio_engine.health.clone(),
                audio_devices: Arc::clone(&audio_devices),
                rbr_udp_listen_port: rbr_udp.listen_port,
                rbr_udp_error: rbr_udp.error.clone(),
                sweep_active: sweep.is_active(),
                sweep_progress: sweep.progress(),
                sweep_results: Arc::clone(&sweep_results),
                sweep_suggestion: sweep.suggest_calibration(),
                recording_active: recorder.is_some(),
                rbr_ffb_source: rbr_ffb.source(),
            });
        }

        // Target ~250 Hz engine tick in bench/replay mode or when UDP is unavailable (keeps 8 ms USB keepalive and
        // ~240-250 Hz UI chart snapshots locked; live RBR UDP poll paces itself at ~720 Hz
        // with a 4 ms idle timeout).
        if active_source != GameId::RbrNgp || rbr_udp.receiver.is_none() {
            thread::sleep(NON_RBR_LOOP_SLEEP);
        }
    }

    info!("Shutting down StagePulse engine — restoring controller user settings");
    audio_engine.stop();
    controller.disconnect_cleanly();
    if let Some(mut rec) = recorder.take() {
        rec.flush();
    }
}

#[inline]
fn reconnect_audio_stream(
    audio_engine: &mut AudioEngine,
    preferred_audio: Option<&str>,
    haptic_cfg: &HapticConfig,
    dsp_telem_tx: &mut triple_buffer::Input<TelemetrySnapshot>,
    dsp_cfg_tx: &mut triple_buffer::Input<haptics_dsp::HapticConfig>,
    audio_devices: &mut Arc<Vec<AudioDeviceInfo>>,
) {
    let (t_tx, t_rx) = triple_buffer::triple_buffer(&TelemetrySnapshot::default());
    let (c_tx, c_rx) = triple_buffer::triple_buffer(haptic_cfg);
    if audio_engine.start(preferred_audio, t_rx, c_rx).is_ok() {
        *dsp_telem_tx = t_tx;
        *dsp_cfg_tx = c_tx;
        *audio_devices = Arc::new(AudioEngine::enumerate_devices());
    }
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
            && (cutoff - first.time_s > 1.0 || ring.get(1).is_some_and(|second| second.time_s < cutoff))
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
        assert!(total_redraws >= 10, "expected >=10 UI frames, got {total_redraws}");
        (published_ts, packets_processed, stale_redraws)
    }

    #[test]
    fn non_rbr_sleep_period_always_exceeds_publish_threshold() {
        assert!(NON_RBR_LOOP_SLEEP > UI_HUD_PUBLISH_INTERVAL);
        let t0 = Instant::now();
        assert!(!should_publish_ui_hud(
            t0,
            t0 + Duration::from_millis(2)
        ));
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
