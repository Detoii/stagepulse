//! 4-domain lock-free runtime connecting Telemetry, Audio DSP, Controller I/O, and UI/Overlay.

use crate::config::AppConfig;
use crossbeam_channel::{Receiver, Sender, bounded};
use haptics_dsp::{HapticConfig, SweepPoint, VcmSweepGenerator};
use platform_io::{
    AudioDeviceInfo, AudioEngine, AudioHealth, AudioMetersAtomic, ControllerConfig,
    ControllerRuntime, ControllerStatus,
};
use sim_telemetry::{
    BenchControl, BenchState, DEFAULT_RBR_PORT, GameId, RbrNgpReceiver, ReplayControl,
    ReplayUiState, SimRecPlayer, SimRecWriter, SyntheticBenchSource, TelemetrySnapshot,
    list_simrec_files,
};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    UpdateHapticConfig(HapticConfig),
    UpdateControllerConfig(ControllerConfig),
    ReconnectAudio(Option<String>),
    RefreshAudioDevices,
    StartSweep,
    CancelSweep,
    UpdateUdp { port: u16, relays: Vec<SocketAddr> },
    ToggleRecording,
    Shutdown,
}

#[derive(Clone)]
pub struct UiSharedSnapshot {
    pub hud: HudSnapshot,
    pub active_source: GameId,
    pub bench_state: BenchState,
    pub replay_state: ReplayUiState,
    pub replay_files: Vec<PathBuf>,
    pub controller: ControllerStatus,
    pub audio_health: AudioHealth,
    pub audio_devices: Vec<AudioDeviceInfo>,
    pub sweep_active: bool,
    pub sweep_progress: f32,
    pub sweep_results: Vec<SweepPoint>,
    pub sweep_suggestion: Option<((f32, f32), (f32, f32), f32)>,
    pub recording_active: bool,
}

impl Default for UiSharedSnapshot {
    fn default() -> Self {
        Self {
            hud: HudSnapshot::default(),
            active_source: GameId::SyntheticBench,
            bench_state: BenchState::default(),
            replay_state: ReplayUiState::default(),
            replay_files: Vec::new(),
            controller: ControllerStatus::default(),
            audio_health: AudioHealth::default(),
            audio_devices: Vec::new(),
            sweep_active: false,
            sweep_progress: 0.0,
            sweep_results: Vec::new(),
            sweep_suggestion: None,
            recording_active: false,
        }
    }
}

pub struct StagePulseRuntime {
    pub cmd_tx: Sender<RuntimeCommand>,
    pub ui_rx: triple_buffer::Output<UiSharedSnapshot>,
    pub hud_rx: Option<triple_buffer::Output<HudSnapshot>>,
    shutdown_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl StagePulseRuntime {
    pub fn spawn(initial: &AppConfig) -> Self {
        let (cmd_tx, cmd_rx) = bounded::<RuntimeCommand>(128);
        let (ui_tx, ui_rx) = triple_buffer::triple_buffer(&UiSharedSnapshot::default());
        let (hud_tx, hud_rx) = triple_buffer::triple_buffer(&HudSnapshot::default());
        let shutdown_flag = Arc::new(AtomicBool::new(false));

        let init_cfg = initial.clone();
        let stop_clone = Arc::clone(&shutdown_flag);

        let worker = thread::Builder::new()
            .name("stagepulse-engine".to_string())
            .spawn(move || {
                run_engine_loop(init_cfg, cmd_rx, ui_tx, hud_tx, stop_clone);
            })
            .expect("spawn stagepulse-engine thread");

        Self {
            cmd_tx,
            ui_rx,
            hud_rx: Some(hud_rx),
            shutdown_flag,
            worker: Some(worker),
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

fn run_engine_loop(
    init_cfg: AppConfig,
    cmd_rx: Receiver<RuntimeCommand>,
    mut ui_tx: triple_buffer::Input<UiSharedSnapshot>,
    mut hud_tx: triple_buffer::Input<HudSnapshot>,
    shutdown: Arc<AtomicBool>,
) {
    let mut haptic_cfg = init_cfg.haptics;
    let mut ctrl_cfg = init_cfg.controller;
    let mut active_source = GameId::SyntheticBench;
    let mut bench = SyntheticBenchSource::default();
    let mut replay = SimRecPlayer::default();
    let mut replay_files = list_simrec_files();
    let mut sweep = VcmSweepGenerator::default();

    // Audio DSP wait-free channels + engine
    let meters = Arc::new(AudioMetersAtomic::default());
    let mut audio_engine = AudioEngine::new(Arc::clone(&meters));
    let (mut dsp_telem_tx, dsp_telem_rx) = triple_buffer::triple_buffer(&TelemetrySnapshot::default());
    let (mut dsp_cfg_tx, dsp_cfg_rx) = triple_buffer::triple_buffer(&haptic_cfg);

    let pref_audio = if init_cfg.preferred_audio_device.is_empty() {
        None
    } else {
        Some(init_cfg.preferred_audio_device.as_str())
    };
    let _ = audio_engine.start(pref_audio, dsp_telem_rx, dsp_cfg_rx);
    let mut audio_devices = AudioEngine::enumerate_devices();

    // RBR NGP UDP receiver (best-effort bind; stays resilient if port busy)
    let relays = parse_relay_csv(&init_cfg.udp_relay_csv);
    let mut rbr_udp = RbrNgpReceiver::bind(init_cfg.rbr_udp_port, relays.clone()).ok();
    let mut recorder: Option<(SimRecWriter, Instant)> = None;

    // Controller I/O runtime (Auto -> DSX v3 if active, else Native HID)
    let mut controller = ControllerRuntime::default();

    let start_time = Instant::now();
    let mut last_tick = Instant::now();
    let mut last_audio_retry = Instant::now();

    info!("StagePulse engine thread started");

    while !shutdown.load(Ordering::Relaxed) {
        let now = Instant::now();
        let dt_s = (now - last_tick).as_secs_f64().clamp(0.001, 0.05);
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
                    if let Some(rx) = rbr_udp.as_mut() {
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
                    replay_files = list_simrec_files();
                }
                RuntimeCommand::UpdateHapticConfig(cfg) => {
                    haptic_cfg = cfg;
                }
                RuntimeCommand::UpdateControllerConfig(cfg) => {
                    ctrl_cfg = cfg;
                }
                RuntimeCommand::ReconnectAudio(pref) => {
                    let (t_tx, t_rx) = triple_buffer::triple_buffer(&TelemetrySnapshot::default());
                    let (c_tx, c_rx) = triple_buffer::triple_buffer(&haptic_cfg);
                    dsp_telem_tx = t_tx;
                    dsp_cfg_tx = c_tx;
                    let _ = audio_engine.start(pref.as_deref(), t_rx, c_rx);
                    audio_devices = AudioEngine::enumerate_devices();
                }
                RuntimeCommand::RefreshAudioDevices => {
                    audio_devices = AudioEngine::enumerate_devices();
                    audio_engine.refresh_loopback_status();
                }
                RuntimeCommand::StartSweep => {
                    sweep.start();
                }
                RuntimeCommand::CancelSweep => {
                    sweep.cancel();
                }
                RuntimeCommand::UpdateUdp { port, relays } => {
                    let p = if port == 0 { DEFAULT_RBR_PORT } else { port };
                    rbr_udp = RbrNgpReceiver::bind(p, relays).ok();
                }
                RuntimeCommand::ToggleRecording => {
                    if let Some((mut w, _)) = recorder.take() {
                        let _ = w.flush();
                        info!("Stopped .simrec recording");
                    } else {
                        let ts = start_time.elapsed().as_secs();
                        let fname = format!("stagepulse_session_{ts}.simrec");
                        match SimRecWriter::create(&fname) {
                            Ok(w) => {
                                info!("Started recording to {fname}");
                                recorder = Some((w, Instant::now()));
                            }
                            Err(e) => warn!("Failed to start recording: {e}"),
                        }
                    }
                }
            }
        }
        if shutdown.load(Ordering::Relaxed) {
            break;
        }

        // Periodic hotplug retry for 4-ch audio & DSX loopback health poll every 4 s
        if last_audio_retry.elapsed() >= Duration::from_secs(4) {
            last_audio_retry = Instant::now();
            if !audio_engine.health.connected {
                let (t_tx, t_rx) = triple_buffer::triple_buffer(&TelemetrySnapshot::default());
                let (c_tx, c_rx) = triple_buffer::triple_buffer(&haptic_cfg);
                if audio_engine.start(None, t_rx, c_rx).is_ok() {
                    dsp_telem_tx = t_tx;
                    dsp_cfg_tx = c_tx;
                    audio_devices = AudioEngine::enumerate_devices();
                }
            } else {
                audio_engine.refresh_loopback_status();
            }
        }

        // 2. Acquire latest telemetry frame (draining all buffered 720 Hz UDP packets!)
        let telem = match active_source {
            GameId::RbrNgp => {
                if let Some(rx) = rbr_udp.as_mut() {
                    let (snap, batch) = rx.poll_batch();
                    if let Some((writer, rec_start)) = recorder.as_mut() {
                        let ms = rec_start.elapsed().as_millis() as u64;
                        for raw in batch {
                            let _ = writer.write_frame(ms, &raw);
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
            sweep.tick(dt_s as f32, controller.status.latest_imu_mag);
            effective_haptic.sweep_override_hz = sweep.current_freq_hz();
        } else {
            effective_haptic.sweep_override_hz = None;
        }

        // 4. Publish wait-free snapshots into the real-time 4-ch Audio DSP callback
        dsp_telem_tx.write(telem);
        dsp_cfg_tx.write(effective_haptic);

        // 5. Tick Controller I/O (Native HID or DSX v3 / Legacy UDP)
        let elapsed_s = start_time.elapsed().as_secs_f64();
        let flash_on = ((elapsed_s * 12.0) as u64) % 2 == 0;
        controller.tick(
            &telem,
            &ctrl_cfg,
            &effective_haptic,
            audio_engine.health.connected,
            flash_on,
        );

        // 6. Publish UI & HUD snapshots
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

        ui_tx.write(UiSharedSnapshot {
            hud,
            active_source,
            bench_state: bench.state.clone(),
            replay_state: replay.state.clone(),
            replay_files: replay_files.clone(),
            controller: controller.status.clone(),
            audio_health: audio_engine.health.clone(),
            audio_devices: audio_devices.clone(),
            sweep_active: sweep.is_active(),
            sweep_progress: sweep.progress(),
            sweep_results: sweep.results.clone(),
            sweep_suggestion: sweep.suggest_calibration(),
            recording_active: recorder.is_some(),
        });

        // Target ~60 Hz engine tick when in synthetic bench mode (UDP poll already paces itself)
        if active_source != GameId::RbrNgp {
            thread::sleep(Duration::from_millis(16));
        }
    }

    info!("Shutting down StagePulse engine — restoring controller user settings");
    audio_engine.stop();
    controller.disconnect_cleanly();
    if let Some((mut w, _)) = recorder.take() {
        let _ = w.flush();
    }
}
