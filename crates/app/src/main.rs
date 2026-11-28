//! StagePulse — Cross-Platform Sim DualSense Haptics, Adaptive Triggers & Grip HUD.

mod config;
mod overlay_viewport;
#[cfg(target_os = "linux")]
mod overlay_wayland;
mod runtime;

use config::AppConfig;
use eframe::egui;
use runtime::{RuntimeCommand, StagePulseRuntime, parse_relay_csv};
use std::collections::VecDeque;
use std::time::Duration;
use telemetry_ui::{AppAction, MainTab, UiRuntimeView, draw_main_panel};
use tracing::info;

const HISTORY_LEN: usize = 240;

struct StagePulseApp {
    cfg: AppConfig,
    runtime: StagePulseRuntime,
    #[cfg(target_os = "linux")]
    wl_overlay: overlay_wayland::WaylandLayerOverlay,
    active_tab: MainTab,
    slip_history: VecDeque<[f64; 2]>,
    vcm_left_history: VecDeque<[f64; 2]>,
    vcm_right_history: VecDeque<[f64; 2]>,
    last_sent_haptics: haptics_dsp::HapticConfig,
    last_sent_ctrl: platform_io::ControllerConfig,
    saved_cfg_toml: String,
    status_toast: Option<String>,
}

impl StagePulseApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_dark_motorsport_theme(&cc.egui_ctx);
        let cfg = AppConfig::load();
        let saved_cfg_toml = toml::to_string(&cfg).unwrap_or_default();
        let mut runtime = StagePulseRuntime::spawn(&cfg);

        #[cfg(target_os = "linux")]
        let wl_overlay = overlay_wayland::WaylandLayerOverlay::try_spawn(
            cfg.hud,
            runtime.hud_rx.take().expect("hud triple_buffer"),
        );

        let last_sent_haptics = cfg.haptics;
        let last_sent_ctrl = cfg.controller.clone();

        Self {
            cfg,
            runtime,
            #[cfg(target_os = "linux")]
            wl_overlay,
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
                has_unsaved_changes,
                overlay_backend_label: overlay_label,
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
                        self.status_toast = Some(format!("Saved {}", p.display()));
                    }
                    Err(e) => {
                        self.status_toast = Some(format!("Save failed: {e}"));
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

        if let Some(toast) = &self.status_toast {
            egui::Panel::bottom("toast_bar").show(ui, |ui| {
                ui.label(egui::RichText::new(toast).small().weak());
            });
        }

        // Update Wayland wlr-layer-shell overlay OR show Windows/X11 secondary viewport
        #[cfg(target_os = "linux")]
        if self.wl_overlay.available {
            self.wl_overlay.update_config(self.cfg.hud);
        }

        if !self.uses_wayland_layer_overlay() {
            overlay_viewport::show_viewport_overlay(&ctx, &snap.hud, &self.cfg.hud);
        }

        // Adaptive repaint discipline: 60 Hz while focused or viewport HUD active, 3 Hz in background
        let focused = ctx.input(|i| i.focused);
        if focused || (self.cfg.hud.enabled && !self.uses_wayland_layer_overlay()) {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(330));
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

fn apply_dark_motorsport_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = egui::Color32::from_rgb(11, 14, 20);
    visuals.window_fill = egui::Color32::from_rgb(15, 20, 29);
    visuals.extreme_bg_color = egui::Color32::from_rgb(9, 12, 18);
    visuals.selection.bg_fill = egui::Color32::from_rgb(14, 116, 144);
    ctx.set_visuals(visuals);

    ctx.style_mut_of(egui::Theme::Dark, |style| {
        use egui::{FontFamily, FontId, TextStyle};
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(18.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Body,
            FontId::new(14.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new(14.0, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new(12.5, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new(13.5, FontFamily::Monospace),
        );
    });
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
        let (_, hud_rx) = triple_buffer::triple_buffer(&telemetry_ui::HudSnapshot::default());
        let mut wl = overlay_wayland::WaylandLayerOverlay::try_spawn(
            telemetry_ui::HudConfig::default(),
            hud_rx,
        );
        println!("Wayland layer-shell    : {}", if wl.available { "SUPPORTED (Layer::Overlay click-through ready)" } else { "unavailable (will use viewport fallback)" });
        wl.shutdown();
    }
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "stagepulse=info,platform_io=info,dsx_bridge=info".into()),
        )
        .init();

    if std::env::args().any(|a| a == "--self-check") {
        run_self_check();
        return Ok(());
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
