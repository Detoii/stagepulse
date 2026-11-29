//! StagePulse — Cross-Platform Sim DualSense Haptics, Adaptive Triggers & Grip HUD.

mod config;
mod hil_lab;
mod overlay_viewport;
#[cfg(target_os = "linux")]
mod overlay_wayland;
mod rbr_window;
mod runtime;

use config::AppConfig;
use eframe::egui;
use runtime::{RuntimeCommand, StagePulseRuntime, parse_relay_csv};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use telemetry_ui::{AppAction, MainTab, PALETTE, UiRuntimeView, draw_main_panel};
use tracing::info;

const HISTORY_LEN: usize = 240;
const TOAST_LIFETIME: Duration = Duration::from_secs(3);
const TOAST_FADE: Duration = Duration::from_millis(400);

/// Short-lived floating status message (e.g. "Saved config.toml").
struct StatusToast {
    text: String,
    is_error: bool,
    expires_at: Instant,
}

impl StatusToast {
    fn new(text: String, is_error: bool) -> Self {
        Self {
            text,
            is_error,
            expires_at: Instant::now() + TOAST_LIFETIME,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_toast_schedules_fade_then_expires() {
        let ctx = egui::Context::default();
        let mut toast = Some(StatusToast::new("Saved config.toml".into(), false));
        let expires_at = toast.as_ref().unwrap().expires_at;
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {
            assert_eq!(draw_status_toast(&ctx, &mut toast, expires_at - TOAST_LIFETIME),
                Some(TOAST_LIFETIME - TOAST_FADE));
        });
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {
            assert_eq!(draw_status_toast(&ctx, &mut toast, expires_at - Duration::from_millis(200)),
                Some(Duration::from_millis(16)));
        });
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {
            assert_eq!(draw_status_toast(&ctx, &mut toast, expires_at - Duration::from_millis(1)),
                Some(Duration::from_millis(1)));
        });
        assert!(toast.is_some());
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {
            assert_eq!(draw_status_toast(&ctx, &mut toast, expires_at), None);
        });
        assert!(toast.is_none());
    }
}

struct StagePulseApp {
    cfg: AppConfig,
    runtime: StagePulseRuntime,
    #[cfg(target_os = "linux")]
    wl_overlay: overlay_wayland::WaylandLayerOverlay,
    viewport_hud: overlay_viewport::ViewportHudState,
    active_tab: MainTab,
    slip_history: VecDeque<[f64; 2]>,
    vcm_left_history: VecDeque<[f64; 2]>,
    vcm_right_history: VecDeque<[f64; 2]>,
    last_sent_haptics: haptics_dsp::HapticConfig,
    last_sent_ctrl: platform_io::ControllerConfig,
    saved_cfg_toml: String,
    status_toast: Option<StatusToast>,
}

impl StagePulseApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        telemetry_ui::theme::apply_theme(&cc.egui_ctx);
        let cfg = AppConfig::load();
        let saved_cfg_toml = toml::to_string(&cfg).unwrap_or_default();
        let mut runtime = StagePulseRuntime::spawn(&cfg);

        #[cfg(target_os = "linux")]
        let wl_overlay = overlay_wayland::WaylandLayerOverlay::try_spawn(
            cfg.hud.clone(),
            runtime.hud_rx.take().expect("hud triple_buffer"),
        );

        let last_sent_haptics = cfg.haptics;
        let last_sent_ctrl = cfg.controller.clone();

        Self {
            cfg,
            runtime,
            #[cfg(target_os = "linux")]
            wl_overlay,
            viewport_hud: overlay_viewport::ViewportHudState::default(),
            active_tab: MainTab::LiveTelemetry,
            slip_history: VecDeque::with_capacity(HISTORY_LEN),
            vcm_left_history: VecDeque::with_capacity(HISTORY_LEN),
            vcm_right_history: VecDeque::with_capacity(HISTORY_LEN),
            last_sent_haptics,
            last_sent_ctrl,
            saved_cfg_toml,
            status_toast: None,
        }
    }

    fn overlay_backend_label(&self) -> &'static str {
        #[cfg(target_os = "linux")]
        {
            if self.wl_overlay.available {
                return "Native Wayland wlr-layer-shell (Layer::Overlay Click-Through)";
            }
            return "eframe Secondary Viewport (X11 / GNOME Fallback)";
        }
        #[cfg(target_os = "windows")]
        {
            "Windows Transparent Always-On-Top Viewport (WS_EX_TRANSPARENT)"
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            "eframe Secondary Viewport"
        }
    }

    fn uses_wayland_layer_overlay(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.wl_overlay.available
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
}

impl eframe::App for StagePulseApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let snap = self.runtime.ui_rx.read().clone();

        // Append rolling trace history
        let t = snap.hud.time_s;
        let peak_signed_slip = snap
            .hud
            .telem
            .slip_pct
            .into_iter()
            .max_by(|a, b| a.abs().total_cmp(&b.abs()))
            .unwrap_or(0.0) as f64
            / 100.0;
        push_ring(&mut self.slip_history, [t, peak_signed_slip]);
        push_ring(&mut self.vcm_left_history, [t, snap.hud.left_vcm as f64]);
        push_ring(&mut self.vcm_right_history, [t, snap.hud.right_vcm as f64]);

        let slip_vec: Vec<[f64; 2]> = self.slip_history.iter().copied().collect();
        let lv_vec: Vec<[f64; 2]> = self.vcm_left_history.iter().copied().collect();
        let rv_vec: Vec<[f64; 2]> = self.vcm_right_history.iter().copied().collect();
        let overlay_label = self.overlay_backend_label();
        #[cfg(target_os = "linux")]
        let overlay_status = if self.wl_overlay.available {
            self.wl_overlay.status()
        } else {
            overlay_wayland::OverlayStatus::default()
        };
        #[cfg(not(target_os = "linux"))]
        let overlay_monitors: Vec<telemetry_ui::MonitorOption> = Vec::new();
        #[cfg(not(target_os = "linux"))]
        let overlay_active_monitor = "";
        let has_unsaved_changes =
            toml::to_string(&self.cfg).unwrap_or_default() != self.saved_cfg_toml;

        let actions = {
            let mut view = UiRuntimeView {
                hud_snap: &snap.hud,
                active_source: snap.active_source,
                bench_state: &snap.bench_state,
                replay_state: &snap.replay_state,
                replay_files: &snap.replay_files,
                controller: &snap.controller,
                audio_health: &snap.audio_health,
                audio_devices: &snap.audio_devices,
                selected_audio_device: &mut self.cfg.preferred_audio_device,
                slip_history: &slip_vec,
                vcm_left_history: &lv_vec,
                vcm_right_history: &rv_vec,
                sweep_active: snap.sweep_active,
                sweep_progress: snap.sweep_progress,
                sweep_results: &snap.sweep_results,
                sweep_suggestion: snap.sweep_suggestion,
                udp_port: &mut self.cfg.rbr_udp_port,
                udp_relay_csv: &mut self.cfg.udp_relay_csv,
                recording_active: snap.recording_active,
                auto_record_live: &mut self.cfg.auto_record_live,
                rbr_ffb_source: snap.rbr_ffb_source,
                has_unsaved_changes,
                overlay_backend_label: overlay_label,
                #[cfg(target_os = "linux")]
                hud_monitors: &overlay_status.monitors,
                #[cfg(target_os = "linux")]
                hud_active_monitor: &overlay_status.active_target,
                #[cfg(target_os = "linux")]
                hud_rbr_detected: if self.wl_overlay.available {
                    overlay_status.rbr_window_present
                } else {
                    self.viewport_hud.rbr_present
                },
                #[cfg(target_os = "linux")]
                hud_visible: if self.wl_overlay.available {
                    overlay_status.hud_visible
                } else {
                    self.viewport_hud.hud_visible
                },
                #[cfg(not(target_os = "linux"))]
                hud_monitors: &overlay_monitors,
                #[cfg(not(target_os = "linux"))]
                hud_active_monitor: overlay_active_monitor,
                #[cfg(not(target_os = "linux"))]
                hud_rbr_detected: self.viewport_hud.rbr_present,
                #[cfg(not(target_os = "linux"))]
                hud_visible: self.viewport_hud.hud_visible,
            };

            draw_main_panel(
                ui,
                &mut self.active_tab,
                &mut self.cfg.haptics,
                &mut self.cfg.controller,
                &mut self.cfg.hud,
                &mut view,
            )
        };

        // Push live config edits immediately to the engine
        if self.cfg.haptics != self.last_sent_haptics {
            let _ = self
                .runtime
                .cmd_tx
                .try_send(RuntimeCommand::UpdateHapticConfig(self.cfg.haptics));
            self.last_sent_haptics = self.cfg.haptics;
        }
        if self.cfg.controller != self.last_sent_ctrl {
            let _ = self
                .runtime
                .cmd_tx
                .try_send(RuntimeCommand::UpdateControllerConfig(
                    self.cfg.controller.clone(),
                ));
            self.last_sent_ctrl = self.cfg.controller.clone();
        }

        // Dispatch discrete UI actions
        for action in actions {
            match action {
                AppAction::Bench(b) => {
                    let _ = self.runtime.cmd_tx.try_send(RuntimeCommand::Bench(b));
                }
                AppAction::Replay(r) => {
                    let _ = self.runtime.cmd_tx.try_send(RuntimeCommand::Replay(r));
                }
                AppAction::RefreshRecordings => {
                    let _ = self
                        .runtime
                        .cmd_tx
                        .try_send(RuntimeCommand::RefreshRecordings);
                }
                AppAction::SelectGameSource(g) => {
                    let _ = self.runtime.cmd_tx.try_send(RuntimeCommand::SetSource(g));
                }
                AppAction::SetStageSurface(s) => {
                    let _ = self
                        .runtime
                        .cmd_tx
                        .try_send(RuntimeCommand::SetStageSurface(s));
                }
                AppAction::ReconnectAudio(pref) => {
                    let _ = self
                        .runtime
                        .cmd_tx
                        .try_send(RuntimeCommand::ReconnectAudio(pref));
                }
                AppAction::RefreshAudioDevices => {
                    let _ = self
                        .runtime
                        .cmd_tx
                        .try_send(RuntimeCommand::RefreshAudioDevices);
                }
                AppAction::StartImuSweep => {
                    let _ = self.runtime.cmd_tx.try_send(RuntimeCommand::StartSweep);
                }
                AppAction::CancelImuSweep => {
                    let _ = self.runtime.cmd_tx.try_send(RuntimeCommand::CancelSweep);
                }
                AppAction::ApplySweepSuggestion {
                    rear_hz,
                    front_hz,
                    rear_gain,
                } => {
                    self.cfg.haptics.rear_hz_range = rear_hz;
                    self.cfg.haptics.front_hz_range = front_hz;
                    self.cfg.haptics.rear_gain = rear_gain;
                }
                AppAction::SaveConfig => match self.cfg.save() {
                    Ok(p) => {
                        info!("Saved config to {}", p.display());
                        self.saved_cfg_toml = toml::to_string(&self.cfg).unwrap_or_default();
                        self.status_toast =
                            Some(StatusToast::new(format!("Saved {}", p.display()), false));
                    }
                    Err(e) => {
                        self.status_toast =
                            Some(StatusToast::new(format!("Save failed: {e}"), true));
                    }
                },
                AppAction::ApplyUdpSettings { port, relay_csv } => {
                    let relays = parse_relay_csv(&relay_csv);
                    let _ = self
                        .runtime
                        .cmd_tx
                        .try_send(RuntimeCommand::UpdateUdp { port, relays });
                }
                AppAction::ToggleRecording => {
                    let _ = self
                        .runtime
                        .cmd_tx
                        .try_send(RuntimeCommand::ToggleRecording);
                }
                AppAction::SetAutoRecord(enabled) => {
                    let _ = self
                        .runtime
                        .cmd_tx
                        .try_send(RuntimeCommand::SetAutoRecord(enabled));
                }
            }
        }

        let toast_repaint = draw_status_toast(&ctx, &mut self.status_toast, Instant::now());

        // Update Wayland wlr-layer-shell overlay OR show Windows/X11 secondary viewport
        #[cfg(target_os = "linux")]
        if self.wl_overlay.available {
            self.wl_overlay.update_config(self.cfg.hud.clone());
        }

        if !self.uses_wayland_layer_overlay() {
            overlay_viewport::show_viewport_overlay(
                &ctx,
                &snap.hud,
                &self.cfg.hud,
                &mut self.viewport_hud,
            );
        }

        // Adaptive repaint discipline: 60 Hz while focused or viewport HUD visible, 3–4 Hz in background
        // (a visible toast keeps repainting so it fades out and clears on time).
        let focused = ctx.input(|i| i.focused);
        let viewport_hud_active = !self.uses_wayland_layer_overlay() && self.viewport_hud.hud_visible;
        if focused || viewport_hud_active {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            let idle = if !self.uses_wayland_layer_overlay() && self.cfg.hud.enabled {
                Duration::from_millis(250)
            } else {
                Duration::from_millis(330)
            };
            ctx.request_repaint_after(toast_repaint.map_or(idle, |d| d.min(idle)));
        }
    }

    fn on_exit(&mut self) {
        let _ = self.cfg.save();
        #[cfg(target_os = "linux")]
        self.wl_overlay.shutdown();
        self.runtime.shutdown();
    }
}

fn push_ring(ring: &mut VecDeque<[f64; 2]>, pt: [f64; 2]) {
    if ring.len() >= HISTORY_LEN {
        ring.pop_front();
    }
    ring.push_back(pt);
}

fn draw_status_toast(
    ctx: &egui::Context,
    status_toast: &mut Option<StatusToast>,
    now: Instant,
) -> Option<Duration> {
    let toast = status_toast.as_ref()?;
    let remaining = toast.expires_at.saturating_duration_since(now);
    if remaining.is_zero() {
        *status_toast = None;
        return None;
    }

    let color = if toast.is_error {
        PALETTE.danger_text
    } else {
        PALETTE.text_primary
    };
    let opacity = (remaining.as_secs_f32() / TOAST_FADE.as_secs_f32()).min(1.0);
    egui::Area::new(egui::Id::unique("stagepulse_toast"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-14.0, -14.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_opacity(opacity);
            egui::Frame::NONE
                .fill(PALETTE.bg_elevated)
                .stroke(egui::Stroke::new(1.0, PALETTE.border_strong))
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| ui.label(egui::RichText::new(&toast.text).color(color)));
        });

    Some(if remaining > TOAST_FADE {
        remaining - TOAST_FADE
    } else {
        remaining.min(Duration::from_millis(16))
    })
}

fn run_self_check() {
    println!("StagePulse Hardware & Environment Self-Check");
    println!("============================================");

    // 1. DSX.Mod.v1 live probe (read-only GetDSXStatus)
    println!(
        "DSX Linux proxy active : {}",
        dsx_bridge::detect_dsx_proxy_active()
    );
    println!(
        "DSX Linux mod socket   : {:?}",
        dsx_bridge::detect_dsx_linux_socket()
    );
    match dsx_bridge::DsxV3Client::connect_default().and_then(|mut c| c.get_status()) {
        Ok(resp) => {
            println!(
                "DSX.Mod.v1 status      : OK (connected={}, battery={}%, devices={}, diagnostics={})",
                resp.is_controller_connected,
                resp.battery_level,
                resp.devices.len(),
                resp.diagnostics.len()
            );
            for d in &resp.devices {
                println!(
                    "  - Device #{}: type={} conn={} bat={}% AT={} LB={} Haptics={}",
                    d.index,
                    d.device_type,
                    d.connection_type,
                    d.battery_level,
                    d.is_support_at,
                    d.is_support_lightbar,
                    d.is_support_haptics
                );
            }
        }
        Err(e) => println!("DSX.Mod.v1 status      : not connected ({e})"),
    }

    // 2. Native PipeWire / WASAPI 4-ch sink discovery & DSX audio loopback check
    let devs = platform_io::AudioEngine::enumerate_devices();
    let dsx_loopback = platform_io::AudioEngine::detect_dsx_audio_loopback();
    println!(
        "DSX audio loopback     : {}",
        if dsx_loopback {
            "ACTIVE (WARNING: DSX Audio-to-Haptics is mixing desktop audio into DualSense haptics)"
        } else {
            "inactive"
        }
    );
    println!("Audio output sinks     : {} found", devs.len());
    for d in &devs {
        if d.is_likely_dualsense || d.supports_4ch_48k {
            println!(
                "  - {} [node={}] (ch={}, 4ch48k={}, dualsense={})",
                d.display_name, d.name, d.max_channels, d.supports_4ch_48k, d.is_likely_dualsense
            );
        }
    }

    // 3. Wayland wlr-layer-shell check (Linux)
    #[cfg(target_os = "linux")]
    {
        match overlay_wayland::probe_overlay_diagnostics() {
            Some(diag) => {
                println!(
                    "Wayland layer-shell    : SUPPORTED (Layer::Overlay click-through ready)"
                );
                println!("Wayland auto target    : {}", diag.active_target);
                println!(
                    "RBR game window        : {}",
                    if diag.rbr_window_present {
                        "detected"
                    } else {
                        "not detected"
                    }
                );
                for m in &diag.monitors {
                    println!("  - {}", m.label);
                }
            }
            None => {
                println!("Wayland layer-shell    : unavailable (will use viewport fallback)");
                println!(
                    "RBR game window        : {}",
                    if rbr_window::probe_now() {
                        "detected"
                    } else {
                        "not detected"
                    }
                );
            }
        }
    }
}

/// Headless Hardware-in-the-Loop replay benchmark: plays a `.simrec` slice through the live
/// 4-ch DualSense VCMs with Adaptive Triggers forced OFF and logs synced 1 kHz DualSense IMU
/// vibration data for objective before/after tuning on a stationary table-resting controller.
fn run_hil_replay(simrec_path: &str, start_s: f64, dur_s: f64, out_csv: &str) {
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::sync::Arc;
    use std::time::Instant;

    let mut cfg = AppConfig::load();
    cfg.controller.triggers.enabled = false; // Zero trigger-motor pollution!

    let mut player = sim_telemetry::SimRecPlayer::default();
    player
        .apply_control(sim_telemetry::ReplayControl::Load(simrec_path.into()))
        .expect("load simrec");
    player
        .apply_control(sim_telemetry::ReplayControl::SetLoop(false))
        .expect("set loop");
    player
        .apply_control(sim_telemetry::ReplayControl::Seek(start_s))
        .expect("seek");

    let meters = Arc::new(platform_io::AudioMetersAtomic::default());
    let mut audio = platform_io::AudioEngine::new(Arc::clone(&meters));
    let (mut dsp_telem_tx, dsp_telem_rx) =
        triple_buffer::triple_buffer(&sim_telemetry::TelemetrySnapshot::default());
    let (mut dsp_cfg_tx, dsp_cfg_rx) = triple_buffer::triple_buffer(&cfg.haptics);
    let pref = if cfg.preferred_audio_device.is_empty() {
        None
    } else {
        Some(cfg.preferred_audio_device.as_str())
    };
    audio
        .start(pref, dsp_telem_rx, dsp_cfg_rx)
        .expect("start 4ch PipeWire haptic sink");

    let mut controller = platform_io::ControllerRuntime::default();
    // Connect controller & force triggers OFF before starting playback
    let idle = sim_telemetry::TelemetrySnapshot::default();
    for _ in 0..5 {
        controller.tick(&idle, &cfg.controller, &cfg.haptics, true, false);
        std::thread::sleep(Duration::from_millis(50));
    }

    let f = File::create(out_csv).expect("create out csv");
    let mut bw = BufWriter::new(f);
    writeln!(
        bw,
        "sim_time_ms,gyro_x,gyro_y,gyro_z,accel_x,accel_y,accel_z,accel_mag,left_vcm,right_vcm,imp_fl,imp_fr,imp_rl,imp_rr"
    )
    .unwrap();

    println!(
        "HIL Replay: {} [{:.1}s..{:.1}s] -> {} (Triggers=OFF, backend={:?})",
        simrec_path,
        start_s,
        start_s + dur_s,
        out_csv,
        controller.status.backend
    );

    let mut imu_batch = Vec::with_capacity(32);
    // Drain stale HID queue
    controller.poll_imu_batch(&mut imu_batch);
    imu_batch.clear();

    let run_start = Instant::now();
    let mut last_step = Instant::now();
    let mut last_ctrl = Instant::now();
    let mut total_imu = 0usize;

    while run_start.elapsed().as_secs_f64() < dur_s {
        let now = Instant::now();
        let dt = (now - last_step).as_secs_f64().clamp(0.0005, 0.02);
        last_step = now;

        let telem = player.step(dt);
        meters.latch_impacts(telem.impact_intensity);
        meters.latch_chassis_crash(telem.chassis_crash);
        dsp_telem_tx.write(telem);
        dsp_cfg_tx.write(cfg.haptics);

        controller.pump_usb_audio_keepalive(true);
        if last_ctrl.elapsed() >= Duration::from_millis(100) {
            last_ctrl = now;
            controller.tick(&telem, &cfg.controller, &cfg.haptics, true, false);
        }

        imu_batch.clear();
        controller.poll_imu_batch(&mut imu_batch);
        if !imu_batch.is_empty() {
            let sim_ms = (player.state.position_s * 1000.0) as u64;
            let (lv, rv, _) = meters.load();
            for fb in &imu_batch {
                total_imu += 1;
                let _ = writeln!(
                    bw,
                    "{sim_ms},{},{},{},{},{},{},{:.2},{:.4},{:.4},{:.3},{:.3},{:.3},{:.3}",
                    fb.gyro[0],
                    fb.gyro[1],
                    fb.gyro[2],
                    fb.accel[0],
                    fb.accel[1],
                    fb.accel[2],
                    fb.accel_magnitude(),
                    lv,
                    rv,
                    telem.impact_intensity[0],
                    telem.impact_intensity[1],
                    telem.impact_intensity[2],
                    telem.impact_intensity[3],
                );
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    let _ = bw.flush();
    audio.stop();
    controller.disconnect_cleanly();
    println!("HIL Replay complete: logged {total_imu} IMU rows -> {out_csv}");
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "stagepulse=info,platform_io=info,dsx_bridge=info".into()),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--self-check") {
        run_self_check();
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-characterize") {
        let out_dir = args
            .get(pos + 1)
            .map(String::as_str)
            .unwrap_or("recordings/hil_lab");
        hil_lab::run_characterization_suite(out_dir);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-fifo-probe") {
        let opens: usize = args
            .get(pos + 1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        let out_csv = args
            .get(pos + 2)
            .map(String::as_str)
            .unwrap_or("recordings/hil_fifo_reopen.csv");
        hil_lab::run_fifo_reopen_probe(opens, out_csv);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-fifo-stability") {
        let trials: usize = args
            .get(pos + 1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(10);
        let sleep_ms: u64 = args
            .get(pos + 2)
            .and_then(|s| s.parse().ok())
            .unwrap_or(12);
        let out_csv = args
            .get(pos + 3)
            .map(String::as_str)
            .unwrap_or("recordings/hil_fifo_stability.csv");
        hil_lab::run_fifo_bounce_stability_test(trials, sleep_ms, out_csv);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--hil-replay") {
        if pos + 4 < args.len() {
            let simrec = &args[pos + 1];
            let start_s: f64 = args[pos + 2].parse().expect("start_s");
            let dur_s: f64 = args[pos + 3].parse().expect("dur_s");
            let out_csv = &args[pos + 4];
            run_hil_replay(simrec, start_s, dur_s, out_csv);
            return Ok(());
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("stagepulse")
            .with_title("StagePulse — DualSense Haptics & Grip HUD (Works with DSX)")
            .with_inner_size([1080.0, 740.0])
            .with_min_inner_size([880.0, 620.0])
            .with_max_inner_size([1360.0, 880.0])
            .with_maximize_button(false),
        ..Default::default()
    };

    eframe::run_native(
        "StagePulse",
        options,
        Box::new(|cc| Ok(Box::new(StagePulseApp::new(cc)))),
    )
}
