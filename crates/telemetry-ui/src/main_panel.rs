//! 4-tab StagePulse main control panel (pure `egui` + `egui_plot`).

use crate::chrome::{WindowChrome, draw_unified_csd_row};
use crate::hud::{
    HudAnchor, HudConfig, HudLayout, HudSnapshot, MonitorOption, draw_hud_in_ui, hud_logical_size,
};
use crate::theme::{METRICS, PALETTE, mono, semibold};
use crate::widgets::{ButtonVariant, CalloutKind, UiExt};
use egui::{RichText, Ui};
use egui_plot::{Legend, Line, Plot, PlotPoints};
use haptics_dsp::{HapticConfig, SweepPoint};
use platform_io::{
    ActiveBackend, AudioDeviceInfo, AudioHealth, BackendPreference, ControllerConfig,
    ControllerStatus, TriggerPhilosophy,
};
use serde::{Deserialize, Serialize};
use sim_telemetry::{
    BENCH_PATTERNS, BenchControl, BenchScenario, BenchState, GameId, QuickPulseTarget,
    RbrFfbSource, ReplayControl, ReplayUiState, SlipPolarity, SurfaceType,
};
use std::path::PathBuf;

/// Persistent system-tray & hide-to-taskbar/tray preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrayConfig {
    /// Show a StagePulse icon in the OS system tray / notification area.
    pub enabled: bool,
    /// Closing the main window hides it to the system tray instead of quitting.
    pub close_to_tray: bool,
    /// Minimizing the main window hides it to the system tray (Windows / X11).
    pub minimize_to_tray: bool,
    /// Start StagePulse hidden in the system tray on launch.
    pub start_in_tray: bool,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            close_to_tray: true,
            minimize_to_tray: true,
            start_in_tray: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MainTab {
    #[default]
    LiveTelemetry,
    TactileTuning,
    BenchCalibration,
    OverlayDiagnostics,
}

#[derive(Debug, Clone)]
pub enum AppAction {
    Bench(BenchControl),
    Replay(ReplayControl),
    RefreshRecordings,
    SetRecordingsDirectory(String),
    OpenRecordingsFolder,
    SelectGameSource(GameId),
    SetStageSurface(Option<SurfaceType>),
    ReconnectAudio(Option<String>),
    RefreshAudioDevices,
    StartImuSweep,
    CancelImuSweep,
    ApplySweepSuggestion {
        rear_hz: (f32, f32),
        front_hz: (f32, f32),
        rear_gain: f32,
    },
    SaveConfig,
    ApplyUdpSettings {
        port: u16,
        relay_csv: String,
    },
    ToggleRecording,
    SetAutoRecord(bool),
    HideToTray,
    QuitApp,
}

/// Read-only view of runtime telemetry/hardware state passed into `draw_main_panel` each frame.
pub struct UiRuntimeView<'a> {
    pub hud_snap: &'a HudSnapshot,
    pub active_source: GameId,
    pub bench_state: &'a BenchState,
    pub replay_state: &'a ReplayUiState,
    pub replay_files: &'a [PathBuf],
    pub controller: &'a ControllerStatus,
    pub audio_health: &'a AudioHealth,
    pub audio_devices: &'a [AudioDeviceInfo],
    pub selected_audio_device: &'a mut String,
    pub slip_history: &'a [[f64; 2]],
    pub vcm_left_history: &'a [[f64; 2]],
    pub vcm_right_history: &'a [[f64; 2]],
    pub sweep_active: bool,
    pub sweep_progress: f32,
    pub sweep_results: &'a [SweepPoint],
    pub sweep_suggestion: Option<((f32, f32), (f32, f32), f32)>,
    pub udp_port: &'a mut u16,
    pub udp_relay_csv: &'a mut String,
    pub rbr_udp_listen_port: Option<u16>,
    pub rbr_udp_error: Option<&'a str>,
    pub recording_active: bool,
    pub recording_error: Option<&'a str>,
    pub auto_record_live: &'a mut bool,
    pub recordings_dir_input: &'a mut String,
    pub recordings_dir_label: &'a str,
    pub rbr_ffb_source: RbrFfbSource,
    pub has_unsaved_changes: bool,
    pub overlay_backend_label: &'a str,
    pub hud_monitors: &'a [MonitorOption],
    pub hud_active_monitor: &'a str,
    pub hud_rbr_detected: bool,
    pub hud_visible: bool,
    pub tray_cfg: &'a mut TrayConfig,
    pub tray_available: bool,
    pub full_fps_when_unfocused: &'a mut bool,
    pub native_refresh_rate: &'a mut bool,
    pub chart_x_max: Option<f64>,
    pub window_chrome: Option<WindowChrome>,
}

pub fn draw_main_panel(
    ui: &mut egui::Ui,
    active_tab: &mut MainTab,
    haptic_cfg: &mut HapticConfig,
    ctrl_cfg: &mut ControllerConfig,
    hud_cfg: &mut HudConfig,
    view: &mut UiRuntimeView<'_>,
) -> Vec<AppAction> {
    let mut actions = Vec::new();

    // Top Header & Navigation Bar
    if let Some(chrome) = view.window_chrome {
        // Unified 2-row CSD header (Windows):
        // Row 1: [badge] StagePulse   [read-only hardware pills]  |  —  ×  (draggable)
        // Row 2: Tabs                                  Save Config  [HUD Overlay]
        let header_frame = egui::Frame::NONE
            .fill(PALETTE.bg_elevated)
            .inner_margin(egui::Margin::ZERO);
        egui::Panel::top("stagepulse_header")
            .frame(header_frame)
            .show_separator_line(true)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let hide_requested = draw_unified_csd_row(ui, &chrome, |ui, bar_width| {
                    draw_hardware_status_pills(ui, view, bar_width < 980.0);
                });
                if hide_requested {
                    actions.push(AppAction::HideToTray);
                }

                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: METRICS.pad_lg,
                        right: METRICS.pad_lg,
                        top: 2,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        let compact_actions = ui.available_width() < 930.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            draw_nav_tabs(ui, active_tab);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = METRICS.gap_sm;
                                let (hud_label, hud_variant) = match (hud_cfg.enabled, compact_actions) {
                                    (true, true) => ("HUD: ON", ButtonVariant::Primary),
                                    (false, true) => ("HUD: OFF", ButtonVariant::Secondary),
                                    (true, false) => ("HUD Overlay: ON", ButtonVariant::Primary),
                                    (false, false) => ("HUD Overlay: OFF", ButtonVariant::Secondary),
                                };
                                if ui
                                    .styled_button(hud_label, hud_variant)
                                    .on_hover_text("Toggle the in-game grip & telemetry HUD overlay")
                                    .clicked()
                                {
                                    hud_cfg.enabled = !hud_cfg.enabled;
                                }

                                let (save_label, save_variant) = if view.has_unsaved_changes {
                                    ("Save Config *", ButtonVariant::Warning)
                                } else {
                                    ("Save Config", ButtonVariant::Ghost)
                                };
                                if ui
                                    .styled_button(save_label, save_variant)
                                    .on_hover_text(
                                        "Persist current haptics, trigger, HUD, and UDP settings to config.toml",
                                    )
                                    .clicked()
                                {
                                    actions.push(AppAction::SaveConfig);
                                }

                                if !chrome.minimize_hides_to_tray
                                    && view.tray_available
                                    && view.tray_cfg.enabled
                                    && !compact_actions
                                    && ui
                                        .styled_button("Hide to Tray", ButtonVariant::Ghost)
                                        .on_hover_text(
                                            "Hide window from the taskbar while keeping haptics & HUD active in the system tray",
                                        )
                                        .clicked()
                                {
                                    actions.push(AppAction::HideToTray);
                                }
                            });
                        });
                    });
            });
    } else {
        // Standard 2-row header (Linux / compositor-decorated windows)
        let header_frame = egui::Frame::side_top_panel(ui.style())
            .fill(PALETTE.bg_elevated)
            .stroke(egui::Stroke::new(1.0, PALETTE.border_subtle))
            .inner_margin(egui::Margin {
                left: METRICS.pad_lg,
                right: METRICS.pad_lg,
                top: METRICS.pad_md,
                bottom: 0,
            });
        egui::Panel::top("stagepulse_header")
            .frame(header_frame)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("StagePulse")
                            .font(semibold(18.0))
                            .color(PALETTE.accent),
                    );
                    ui.label(
                        RichText::new("Works with DSX · Multi-Sim DualSense Haptics")
                            .small()
                            .color(PALETTE.text_muted),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (hud_label, hud_variant) = if hud_cfg.enabled {
                            ("HUD Overlay: ON", ButtonVariant::Primary)
                        } else {
                            ("HUD Overlay: OFF", ButtonVariant::Secondary)
                        };
                        if ui.styled_button(hud_label, hud_variant).clicked() {
                            hud_cfg.enabled = !hud_cfg.enabled;
                        }

                        draw_hardware_status_pills(ui, view, false);
                    });
                });

                ui.add_space(METRICS.gap_xs);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    draw_nav_tabs(ui, active_tab);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (save_label, save_variant) = if view.has_unsaved_changes {
                            ("Save Config *", ButtonVariant::Warning)
                        } else {
                            ("Save Config", ButtonVariant::Ghost)
                        };
                        if ui
                            .styled_button(save_label, save_variant)
                            .on_hover_text(
                                "Persist current haptics, trigger, HUD, and UDP settings to config.toml",
                            )
                            .clicked()
                        {
                            actions.push(AppAction::SaveConfig);
                        }
                        if view.tray_available
                            && view.tray_cfg.enabled
                            && ui
                                .styled_button("Hide to Tray", ButtonVariant::Ghost)
                                .on_hover_text(
                                    "Hide window from the taskbar while keeping haptics & HUD active in the system tray",
                                )
                                .clicked()
                        {
                            actions.push(AppAction::HideToTray);
                        }
                    });
                });
            });
    }

    let central_frame =
        egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin::same(METRICS.pad_lg));
    egui::CentralPanel::default()
        .frame(central_frame)
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| match active_tab {
                MainTab::LiveTelemetry => {
                    draw_live_telemetry_tab(ui, hud_cfg, view, &mut actions);
                }
                MainTab::TactileTuning => {
                    draw_tuning_tab(ui, haptic_cfg, ctrl_cfg, view.controller, &mut actions);
                }
                MainTab::BenchCalibration => {
                    draw_bench_tab(ui, view, &mut actions);
                }
                MainTab::OverlayDiagnostics => {
                    draw_diagnostics_tab(ui, ctrl_cfg, hud_cfg, view, &mut actions);
                }
            });
        });

    actions
}

fn draw_nav_tabs(ui: &mut Ui, active_tab: &mut MainTab) {
    for (tab, label) in [
        (MainTab::LiveTelemetry, "Live Telemetry"),
        (MainTab::TactileTuning, "Tactile Tuning & Profiles"),
        (MainTab::BenchCalibration, "Bench & IMU Calibration"),
        (MainTab::OverlayDiagnostics, "Overlay & Diagnostics"),
    ] {
        if ui.tab_button(*active_tab == tab, label).clicked() {
            *active_tab = tab;
        }
    }
}

fn draw_hardware_status_pills(ui: &mut Ui, view: &UiRuntimeView<'_>, compact: bool) {
    if view.recording_active {
        ui.status_pill("REC", PALETTE.danger);
    }

    if view.rbr_ffb_source.is_active() {
        let col = match view.rbr_ffb_source {
            RbrFfbSource::PluginUdp(_) => PALETTE.ok,
            RbrFfbSource::ProcessMemory(_) => PALETTE.accent,
            RbrFfbSource::Disconnected => PALETTE.text_muted,
        };
        ui.status_pill(&view.rbr_ffb_source.short_label(), col);
    }

    if view.controller.backend != ActiveBackend::Disconnected {
        ui.status_pill(&format!("Bat {}%", view.controller.battery_pct), PALETTE.ok);
    }

    let audio_label = match (view.audio_health.connected, compact) {
        (true, true) => "4-Ch PCM",
        (false, true) => "PCM Standby",
        (true, false) => "4-Ch PCM: Active",
        (false, false) => "4-Ch PCM: Standby",
    };
    ui.status_pill(
        audio_label,
        if view.audio_health.connected {
            PALETTE.accent
        } else {
            PALETTE.warn
        },
    );

    let ctrl_col = match view.controller.backend {
        ActiveBackend::Disconnected => PALETTE.danger,
        ActiveBackend::NativeBluetoothFallback => PALETTE.warn,
        _ => PALETTE.ok,
    };
    let ctrl_label = if compact {
        match view.controller.backend {
            ActiveBackend::Disconnected => "Disconnected",
            ActiveBackend::NativeUsb => "Native USB",
            ActiveBackend::NativeBluetoothFallback => "Native BT",
            ActiveBackend::DsxV3 => "DSX v3",
            ActiveBackend::DsxLegacyUdp => "DSX UDP",
        }
    } else {
        view.controller.backend.label()
    };
    ui.status_pill(ctrl_label, ctrl_col);
}

fn draw_live_telemetry_tab(
    ui: &mut Ui,
    hud_cfg: &HudConfig,
    view: &mut UiRuntimeView<'_>,
    actions: &mut Vec<AppAction>,
) {
    ui.card_plain(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Telemetry Source:")
                    .font(semibold(13.0))
                    .color(PALETTE.text_primary),
            );
            for src in [GameId::RbrNgp, GameId::ReplayFile, GameId::SyntheticBench] {
                if ui
                    .selectable_label(view.active_source == src, src.display_name())
                    .clicked()
                {
                    actions.push(AppAction::SelectGameSource(src));
                }
            }
        });
        ui.add_space(METRICS.gap_xs);
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "Surface ({}):",
                view.hud_snap.telem.hud_surface_badge()
            ));
            if ui.button("Auto").clicked() {
                actions.push(AppAction::SetStageSurface(None));
            }
            for s in [SurfaceType::Tarmac, SurfaceType::Gravel, SurfaceType::Snow] {
                if ui.button(s.badge()).clicked() {
                    actions.push(AppAction::SetStageSurface(Some(s)));
                }
            }
            ui.separator();
            ui.label("Ground Speed:");
            ui.label(
                RichText::new(format!("{:6.1} km/h", view.hud_snap.telem.ground_speed_kmh))
                    .font(mono(13.0))
                    .color(PALETTE.text_primary),
            );
        });
    });

    if view.active_source == GameId::ReplayFile {
        ui.space_group();
        ui.card("Session Replay (.simrec)", |ui| {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt("simrec_picker")
                    .selected_text(if view.replay_state.loaded_file.is_empty() {
                        "Select a recording..."
                    } else {
                        view.replay_state.loaded_file.as_str()
                    })
                    .show_ui(ui, |ui| {
                        for p in view.replay_files {
                            let name = p
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("recording.simrec");
                            if ui
                                .selectable_label(view.replay_state.loaded_file == name, name)
                                .clicked()
                            {
                                actions.push(AppAction::Replay(ReplayControl::Load(p.clone())));
                            }
                        }
                    });
                if ui.button("Refresh").clicked() {
                    actions.push(AppAction::RefreshRecordings);
                }
                if view.replay_state.playing {
                    if ui.button("Pause").clicked() {
                        actions.push(AppAction::Replay(ReplayControl::Pause));
                    }
                } else if ui.button("Play").clicked() {
                    actions.push(AppAction::Replay(ReplayControl::Play));
                }
                let mut looping = view.replay_state.looping;
                if ui.checkbox(&mut looping, "Loop").changed() {
                    actions.push(AppAction::Replay(ReplayControl::SetLoop(looping)));
                }
                if view.replay_state.duration_s > 0.0 {
                    let mut pos = view.replay_state.position_s;
                    let dur = view.replay_state.duration_s;
                    if ui
                        .add(egui::Slider::new(&mut pos, 0.0..=dur).text(format!(
                            "/ {:.1}s ({} pkts)",
                            dur, view.replay_state.frame_count
                        )))
                        .changed()
                    {
                        actions.push(AppAction::Replay(ReplayControl::Seek(pos)));
                    }
                }
            });
            if let Some(name) = &view.replay_state.loading_file {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Loading {name}…"));
                });
            }
            if let Some(error) = &view.replay_state.load_error {
                ui.colored_label(PALETTE.danger, error);
            }
        });
    }

    ui.space_group();
    ui.columns(2, |cols| {
        cols[0].card("Live Grip & Chassis HUD Preview", |ui| {
            let mut preview_cfg = hud_cfg.clone();
            preview_cfg.scale = 1.0;
            let base_width = hud_logical_size(&preview_cfg).x;
            preview_cfg.scale = (ui.available_width() / base_width).clamp(0.7, 1.25);
            draw_hud_in_ui(ui, view.hud_snap, &preview_cfg);
        });

        cols[1].card("Live DualSense Actuator Output", |ui| {
            let t = &view.hud_snap.telem;
            meter_row(
                ui,
                &format!("L2 Trigger · {}", view.hud_snap.l2_str()),
                view.hud_snap.l2_intensity,
                PALETTE.danger,
            );
            meter_row(
                ui,
                &format!("R2 Trigger · {}", view.hud_snap.r2_str()),
                view.hud_snap.r2_intensity,
                PALETTE.ok,
            );
            meter_row(
                ui,
                "Left Grip VCM (ch2)",
                view.hud_snap.left_vcm,
                PALETTE.accent,
            );
            meter_row(
                ui,
                "Right Grip VCM (ch3)",
                view.hud_snap.right_vcm,
                PALETTE.accent_secondary,
            );
            ui.space_group();
            ui.muted_label("Wheel Δ km/h");
            ui.label(
                RichText::new(format!(
                    "FL {:+6.1}  FR {:+6.1}  RL {:+6.1}  RR {:+6.1}",
                    t.wheel_delta_kmh[0],
                    t.wheel_delta_kmh[1],
                    t.wheel_delta_kmh[2],
                    t.wheel_delta_kmh[3]
                ))
                .font(mono(12.0))
                .color(PALETTE.text_primary),
            );
        });
    });

    ui.space_group();
    ui.card_plain(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.section_title("Rolling Slip & VCM Output Trace (6 s window)");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(view.full_fps_when_unfocused, "Full FPS when unfocused")
                    .on_hover_text(
                        "Keep animating at full speed even when another window (like RBR) is focused on your primary monitor.",
                    );
                ui.checkbox(view.native_refresh_rate, "Native refresh rate")
                    .on_hover_text(
                        "Sync chart rendering to your monitor's native VSync refresh rate (e.g. 75 Hz, 144 Hz, 280 Hz) instead of capping at 60 FPS.",
                    );
            });
        });
        ui.add_space(METRICS.gap_sm);
        let plot_h = (ui.available_height() - 12.0).clamp(180.0, 440.0);
        draw_live_trace_plot(ui, view, plot_h);
    });
}

fn draw_live_trace_plot(
    ui: &mut Ui,
    view: &UiRuntimeView<'_>,
    plot_h: f32,
) -> egui_plot::PlotResponse<()> {
    let data_x_max = view.slip_history.last().map(|p| p[0]).unwrap_or(0.0);
    let head_x = view.chart_x_max.unwrap_or(data_x_max).max(data_x_max);
    let x_max = head_x.max(6.0);
    let x_min = (x_max - 6.0).max(0.0);
    Plot::new("live_trace_plot")
        .height(plot_h)
        .allow_drag(false)
        .allow_zoom(false)
        .allow_scroll(false)
        .allow_boxed_zoom(false)
        .auto_bounds(false)
        .default_x_bounds(x_min, x_max)
        .default_y_bounds(-1.05, 1.05)
        .legend(Legend::default())
        .show(ui, |plot_ui| {
            plot_ui.set_plot_bounds_x(x_min..=x_max);
            plot_ui.set_plot_bounds_y(-1.05..=1.05);
            // Disable `egui_plot` band aggregation so dense (>60 Hz / sub-pixel) traces keep a
            // uniform perpendicular stroke width instead of thinning on steep slopes or forming
            // filled vertical-band wedges.
            for (label, pts, color) in [
                ("Peak Signed Slip (norm)", view.slip_history, PALETTE.warn),
                ("Left VCM (ch2)", view.vcm_left_history, PALETTE.accent),
                (
                    "Right VCM (ch3)",
                    view.vcm_right_history,
                    PALETTE.accent_secondary,
                ),
            ] {
                let mut series = pts.to_vec();
                if let Some(last) = series.last()
                    && head_x > last[0]
                {
                    series.push([head_x, last[1]]);
                }
                plot_ui.line(
                    Line::new(label, PlotPoints::from(series))
                        .color(color)
                        .width(1.75)
                        .allow_band(false),
                );
            }
        })
}

/// Labelled actuator meter: label left, tabular-figure percentage right, bar below.
fn meter_row(ui: &mut Ui, label: &str, frac: f32, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(PALETTE.text_secondary));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{:3.0}%", frac * 100.0))
                    .font(mono(12.0))
                    .color(PALETTE.text_primary),
            );
        });
    });
    ui.meter_bar(frac, color);
    ui.add_space(METRICS.gap_xs);
}

fn draw_tuning_tab(
    ui: &mut Ui,
    haptic_cfg: &mut HapticConfig,
    ctrl_cfg: &mut ControllerConfig,
    controller: &ControllerStatus,
    _actions: &mut Vec<AppAction>,
) {
    // Quick-load starting presets (clear live vs. saved semantics)
    ui.card_plain(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Load Starting Preset:")
                    .font(semibold(14.0))
                    .color(PALETTE.text_primary),
            );
            if ui
                .button("Tarmac")
                .on_hover_text("Copy Tarmac starting gains into the live VCM sliders below")
                .clicked()
            {
                *haptic_cfg = HapticConfig::preset_tarmac();
            }
            if ui
                .button("Gravel")
                .on_hover_text("Copy Gravel starting gains into the live VCM sliders below")
                .clicked()
            {
                *haptic_cfg = HapticConfig::preset_gravel();
            }
            if ui
                .button("Snow")
                .on_hover_text("Copy Snow starting gains into the live VCM sliders below")
                .clicked()
            {
                *haptic_cfg = HapticConfig::preset_snow();
            }
            if ui
                .styled_button("Reset Default", ButtonVariant::Ghost)
                .on_hover_text("Restore factory default VCM gains")
                .clicked()
            {
                *haptic_cfg = HapticConfig::default();
            }
        });
        ui.muted_label(
            "All changes apply live to your DualSense immediately. Presets load starting values into the sliders below; click 'Save Config' in the top bar to persist across restarts.",
        );
    });

    ui.space_group();
    ui.columns(2, |cols| {
        // Left: 3-Layer Orthogonal Procedural Haptics Mixer
        cols[0].card("3-Layer Procedural VCM Haptics", |ui| {
            ui.toggle_switch(&mut haptic_cfg.enabled, "Enable Procedural Haptics");
            ui.wide_slider("Master Gain", &mut haptic_cfg.master_gain, 0.0..=1.0, "");
            ui.wide_slider(
                "Slip Deadzone",
                &mut haptic_cfg.slip_threshold_pct,
                2.0..=25.0,
                "%",
            );
            ui.space_group();
            ui.subsection_title("Layer 1: Wheel-Speed Slip (Equal-Force Balance)");
            ui.wide_slider(
                "Front Axle Gain (100-138 Hz)",
                &mut haptic_cfg.front_gain,
                0.0..=1.2,
                "",
            );
            ui.wide_slider(
                "Rear Axle Gain (54-78 Hz, ~0.68 balanced)",
                &mut haptic_cfg.rear_gain,
                0.0..=1.2,
                "",
            );
            ui.wide_slider(
                "Right Grip Detune",
                &mut haptic_cfg.right_detune_hz,
                0.0..=8.0,
                " Hz",
            );
            ui.space_group();
            ui.subsection_title("Layers 2 & 3: Suspension & Road Surface");
            ui.wide_slider(
                "Suspension & Curb Impacts",
                &mut haptic_cfg.suspension_gain,
                0.0..=1.0,
                "",
            );
            ui.wide_slider(
                "Road Surface Texture Bed",
                &mut haptic_cfg.surface_gain,
                0.0..=1.0,
                "",
            );
            ui.wide_slider(
                "Slip Sidechain Ducking",
                &mut haptic_cfg.surface_duck_amount,
                0.0..=0.95,
                "",
            );
            ui.space_group();
            ui.toggle_switch(
                &mut haptic_cfg.airborne_droop_gate,
                "Airborne Droop Gating (weightless silence mid-jump)",
            );
        });

        // Right: 4 Adaptive Trigger Philosophies + Shift LEDs
        cols[1].card("Adaptive Triggers (L2 / R2)", |ui| {
            ui.toggle_switch(&mut ctrl_cfg.triggers.enabled, "Enable Adaptive Triggers");
            ui.space_group();
            for phil in TriggerPhilosophy::ALL {
                ui.radio_value(&mut ctrl_cfg.triggers.philosophy, phil, phil.display_name());
            }
            ui.muted_label(ctrl_cfg.triggers.philosophy.description());
            ui.wide_slider(
                "Trigger Intensity",
                &mut ctrl_cfg.triggers.strength,
                0.0..=1.0,
                "",
            );
            ui.wide_slider(
                "Trigger Slip Threshold",
                &mut ctrl_cfg.triggers.slip_threshold_pct,
                2.0..=30.0,
                "%",
            );
            ui.space_group();
            ui.checkbox(
                &mut ctrl_cfg.triggers.rev_limiter_pulse,
                "Subtle R2 Rev-Limiter Micro-Pulse",
            );
            ui.checkbox(
                &mut ctrl_cfg.triggers.soft_bite_point_enabled,
                "Optional L2 Soft Bite-Point Cue (off by default)",
            );
            if ctrl_cfg.triggers.soft_bite_point_enabled {
                ui.wide_slider(
                    "Bite Zone (2..7)",
                    &mut ctrl_cfg.triggers.soft_bite_point_pos,
                    2..=7,
                    "",
                );
                ui.wide_slider(
                    "Bite Cue Strength (1..3)",
                    &mut ctrl_cfg.triggers.soft_bite_point_strength,
                    1..=3,
                    "",
                );
            }
        });

        cols[1].space_group();
        cols[1].card("RPM Shift Lightbar & Player LEDs", |ui| {
            if controller.native_leds_yielded_to_dsx {
                ui.callout(
                    CalloutKind::Info,
                    "Yielded to DSX while Native backend is active (prevents LED bar & touchpad indicator flickering). Switch Backend to Auto / DSX v3 or close DSX for StagePulse shift lights.",
                );
            }
            ui.toggle_switch(&mut ctrl_cfg.leds.enabled, "Enable Lightbar Shift Lights");
            ui.toggle_switch(
                &mut ctrl_cfg.leds.player_leds_rpm_bar,
                "Progressive 5-LED Touchpad RPM Bar",
            );
            ui.checkbox(
                &mut ctrl_cfg.leds.yield_when_dsx_active,
                "Yield Native LEDs to DSX when DSX is open",
            )
            .on_hover_text(
                "Prevents lightbar and touchpad player-LED flickering when DSX and StagePulse Native Direct are open simultaneously.",
            );
            ui.wide_slider(
                "Yellow RPM Threshold",
                &mut ctrl_cfg.leds.yellow_rpm_pct,
                0.50..=0.90,
                "",
            );
            ui.wide_slider(
                "Red RPM Threshold",
                &mut ctrl_cfg.leds.red_rpm_pct,
                0.70..=0.98,
                "",
            );
        });
    });
}

fn draw_bench_tab(ui: &mut Ui, view: &UiRuntimeView<'_>, actions: &mut Vec<AppAction>) {
    ui.columns(2, |cols| {
        // Left: 7 Wheel Patterns + Stepped Sine + Quick Corner & Rally Scenario Pulses
        cols[0].card("Synthetic Telemetry Test Bench", |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Play").clicked() {
                    actions.push(AppAction::SelectGameSource(GameId::SyntheticBench));
                    actions.push(AppAction::Bench(BenchControl::Play));
                }
                if ui.button("Pause").clicked() {
                    actions.push(AppAction::Bench(BenchControl::Pause));
                }
                if ui.button("Restart").clicked() {
                    actions.push(AppAction::SelectGameSource(GameId::SyntheticBench));
                    actions.push(AppAction::Bench(BenchControl::Restart));
                }
                if ui.button("Stop").clicked() {
                    actions.push(AppAction::Bench(BenchControl::Stop));
                }
                let mut looping = view.bench_state.looping;
                if ui.checkbox(&mut looping, "Loop 60s").changed() {
                    actions.push(AppAction::Bench(BenchControl::SetLoop(looping)));
                }
            });

            let mut t = view.bench_state.elapsed_s;
            ui.space_group();
            ui.horizontal(|ui| {
                ui.label(format!("Phase: {}", view.bench_state.phase_label));
                ui.label(
                    RichText::new(format!("({t:4.1}s / 60.0s)"))
                        .font(mono(12.0))
                        .color(PALETTE.text_muted),
                );
            });
            if ui.wide_slider("Seek Timeline", &mut t, 0.0..=60.0, " s") {
                actions.push(AppAction::Bench(BenchControl::Seek(t)));
            }

            ui.horizontal_wrapped(|ui| {
                ui.label("Polarity:");
                for (lbl, p) in [
                    ("Alternating", SlipPolarity::Alternating),
                    ("Spin (+)", SlipPolarity::Spin),
                    ("Lockup (-)", SlipPolarity::Lockup),
                ] {
                    if ui
                        .selectable_label(view.bench_state.polarity == p, lbl)
                        .clicked()
                    {
                        actions.push(AppAction::Bench(BenchControl::SetPolarity(p)));
                    }
                }
            });

            ui.horizontal(|ui| {
                ui.label("Surface:");
                for s in [SurfaceType::Tarmac, SurfaceType::Gravel, SurfaceType::Snow] {
                    if ui
                        .selectable_label(view.bench_state.surface == s, s.badge())
                        .clicked()
                    {
                        actions.push(AppAction::Bench(BenchControl::SetSurface(s)));
                    }
                }
            });

            ui.space_group();
            ui.subsection_title("7 Wheel Patterns");
            for pat in BENCH_PATTERNS {
                let selected = view.bench_state.pattern_id == pat.id;
                if ui
                    .selectable_label(selected, format!("{}. {} ({})", pat.id, pat.name, pat.subtitle))
                    .clicked()
                {
                    actions.push(AppAction::SelectGameSource(GameId::SyntheticBench));
                    actions.push(AppAction::Bench(BenchControl::SetPattern(pat.id)));
                }
            }

            ui.space_group();
            ui.subsection_title("Instant Wheel-Slip Pulses (0.85 s)");
            ui.horizontal_wrapped(|ui| {
                for (lbl, tgt) in [
                    ("FL Lock", QuickPulseTarget::FL),
                    ("FR Lock", QuickPulseTarget::FR),
                    ("RL Spin", QuickPulseTarget::RL),
                    ("RR Spin", QuickPulseTarget::RR),
                    ("Left Slip", QuickPulseTarget::LeftSide),
                    ("Right Slip", QuickPulseTarget::RightSide),
                ] {
                    if ui.button(lbl).clicked() {
                        actions.push(AppAction::SelectGameSource(GameId::SyntheticBench));
                        actions.push(AppAction::Bench(BenchControl::QuickPulse(tgt)));
                    }
                }
            });

            ui.space_group();
            ui.subsection_title("Isolated Lateral Pulses (1.2 s · Understeer / Oversteer)");
            ui.horizontal_wrapped(|ui| {
                for (lbl, tgt, tip) in [
                    (
                        "Left Understeer",
                        QuickPulseTarget::UndersteerLeft,
                        "Pure front washout (92–130 Hz dry scrub) biased to Left grip (FL outside loaded, right turn)",
                    ),
                    (
                        "Right Understeer",
                        QuickPulseTarget::UndersteerRight,
                        "Pure front washout (92–130 Hz dry scrub) biased to Right grip (FR outside loaded, left turn)",
                    ),
                    (
                        "Ice Understeer",
                        QuickPulseTarget::UndersteerBoth,
                        "Symmetric front washout across both grips (straight-ahead black-ice plow)",
                    ),
                    (
                        "Left Oversteer",
                        QuickPulseTarget::OversteerLeft,
                        "Isolated rear-axle slide (50–70 Hz deep band) biased to Left grip (RL loaded, front silent)",
                    ),
                    (
                        "Right Oversteer",
                        QuickPulseTarget::OversteerRight,
                        "Isolated rear-axle slide (50–70 Hz deep band) biased to Right grip (RR loaded, front silent)",
                    ),
                ] {
                    if ui.button(lbl).on_hover_text(tip).clicked() {
                        actions.push(AppAction::SelectGameSource(GameId::SyntheticBench));
                        actions.push(AppAction::Bench(BenchControl::QuickPulse(tgt)));
                    }
                }
            });

            ui.space_group();
            ui.subsection_title("Instant Impact & Crash Pulses (Heavy Thump)");
            ui.horizontal_wrapped(|ui| {
                for (lbl, tgt) in [
                    ("FL Curb Hit", QuickPulseTarget::CurbHitFL),
                    ("Left Crash", QuickPulseTarget::CrashLeft),
                    ("Right Crash", QuickPulseTarget::CrashRight),
                    ("Head-On Crash", QuickPulseTarget::CrashHeadOn),
                    ("Crest + Landing", QuickPulseTarget::JumpLanding),
                ] {
                    if ui.button(lbl).clicked() {
                        actions.push(AppAction::SelectGameSource(GameId::SyntheticBench));
                        actions.push(AppAction::Bench(BenchControl::QuickPulse(tgt)));
                    }
                }
            });

            ui.space_group();
            ui.subsection_title("Interactive 4 s Rally Scenarios (HUD + Haptics)");
            ui.horizontal_wrapped(|ui| {
                for (lbl, sc) in [
                    ("Front Lockup", BenchScenario::FrontLockup),
                    ("Gravel Drift", BenchScenario::GravelDrift),
                    ("Crest Jump", BenchScenario::CrestJump),
                    ("FL Curb Hit", BenchScenario::FlCurbHit),
                    ("Clean Gravel", BenchScenario::CleanGravel),
                ] {
                    if ui.button(lbl).clicked() {
                        actions.push(AppAction::SelectGameSource(GameId::SyntheticBench));
                        actions.push(AppAction::Bench(BenchControl::TriggerScenario(sc)));
                    }
                }
            });
        });

        // Right: Automated 40-180 Hz IMU Resonance Sweep
        cols[1].card("Closed-Loop VCM Resonance Calibration (40–180 Hz)", |ui| {
            ui.muted_label(
                "Plays pure 0.85-amplitude tones on ch2 & ch3 while sampling the DualSense onboard IMU (Native USB mode) to measure your controller's exact mechanical peak.",
            );
            ui.space_group();
            ui.horizontal(|ui| {
                if !view.sweep_active {
                    if ui
                        .styled_button("Run 40–180 Hz Resonance Sweep", ButtonVariant::Primary)
                        .clicked()
                    {
                        actions.push(AppAction::StartImuSweep);
                    }
                } else if ui
                    .styled_button("Cancel Sweep", ButtonVariant::Danger)
                    .clicked()
                {
                    actions.push(AppAction::CancelImuSweep);
                }
                if let Some(imu) = view.controller.latest_imu_mag {
                    ui.label("Live IMU |a|:");
                    ui.label(
                        RichText::new(format!("{imu:6.0}"))
                            .font(mono(12.0))
                            .color(PALETTE.text_primary),
                    );
                }
            });

            if view.sweep_active {
                ui.add(egui::ProgressBar::new(view.sweep_progress).show_percentage());
            }

            let pts: Vec<[f64; 2]> = view
                .sweep_results
                .iter()
                .map(|p| [p.freq_hz as f64, p.accel_std as f64])
                .collect();

            ui.space_group();
            Plot::new("imu_sweep_plot")
                .height(220.0)
                .allow_drag(false)
                .allow_zoom(false)
                .allow_scroll(false)
                .allow_boxed_zoom(false)
                .reset()
                .include_x(40.0)
                .include_x(180.0)
                .include_y(0.0)
                .x_axis_label("Frequency (Hz)")
                .y_axis_label("IMU accelStd")
                .show(ui, |plot_ui| {
                    plot_ui.line(
                        Line::new("Measured Grip Resonance", PlotPoints::from(pts))
                            .color(PALETTE.accent),
                    );
                });

            if let Some((rear_hz, front_hz, rear_gain)) = view.sweep_suggestion {
                ui.space_group();
                ui.label(format!(
                    "Suggested: Rear {:.0}–{:.0} Hz (gain {:.2}) · Front {:.0}–{:.0} Hz",
                    rear_hz.0, rear_hz.1, rear_gain, front_hz.0, front_hz.1
                ));
                if ui
                    .styled_button("Apply Suggested Calibration", ButtonVariant::Primary)
                    .clicked()
                {
                    actions.push(AppAction::ApplySweepSuggestion {
                        rear_hz,
                        front_hz,
                        rear_gain,
                    });
                }
            }
        });
    });
}

fn draw_diagnostics_tab(
    ui: &mut Ui,
    ctrl_cfg: &mut ControllerConfig,
    hud_cfg: &mut HudConfig,
    view: &mut UiRuntimeView<'_>,
    actions: &mut Vec<AppAction>,
) {
    ui.columns(2, |cols| {
        // Left: In-Game HUD Overlay Controls
        cols[0].card("In-Game Click-Through HUD Overlay", |ui| {
            ui.muted_label(&format!("Active Overlay Host: {}", view.overlay_backend_label));
            if !view.hud_active_monitor.is_empty() {
                ui.label(
                    RichText::new(format!("Resolved Output: {}", view.hud_active_monitor))
                        .small()
                        .color(PALETTE.accent),
                );
            }
            if hud_cfg.enabled {
                let (vis_text, vis_col) = if view.hud_visible {
                    ("HUD Visibility: Visible", PALETTE.ok)
                } else if hud_cfg.hide_when_no_rbr && !view.hud_rbr_detected {
                    ("HUD Visibility: Hidden (no RBR / ReRBR game window)", PALETTE.warn)
                } else {
                    ("HUD Visibility: Starting…", PALETTE.text_muted)
                };
                ui.label(RichText::new(vis_text).small().color(vis_col));
            }
            ui.space_group();
            ui.toggle_switch(&mut hud_cfg.enabled, "Show In-Game HUD Overlay");
            ui.space_group();
            if !view.hud_monitors.is_empty() || !hud_cfg.target_monitor.is_empty() {
                let selected_label = if hud_cfg.target_monitor.is_empty() {
                    "Auto (Follow RBR / ReRBR)".to_string()
                } else {
                    view.hud_monitors
                        .iter()
                        .find(|m| m.name == hud_cfg.target_monitor)
                        .map(|m| m.label.clone())
                        .unwrap_or_else(|| format!("{} (disconnected)", hud_cfg.target_monitor))
                };
                egui::ComboBox::from_label("Target Monitor")
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut hud_cfg.target_monitor,
                            String::new(),
                            "Auto (Follow RBR / ReRBR)",
                        );
                        for mon in view.hud_monitors {
                            ui.selectable_value(
                                &mut hud_cfg.target_monitor,
                                mon.name.clone(),
                                mon.label.as_str(),
                            );
                        }
                    });
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Layout:");
                for l in [
                    HudLayout::FourCornerChassis,
                    HudLayout::HorizontalSlipStrip,
                    HudLayout::TuningExpanded,
                ] {
                    ui.selectable_value(&mut hud_cfg.layout, l, l.display_name());
                }
            });
            egui::ComboBox::from_label("Screen Anchor")
                .selected_text(hud_cfg.anchor.display_name())
                .show_ui(ui, |ui| {
                    for a in HudAnchor::ALL {
                        ui.selectable_value(&mut hud_cfg.anchor, a, a.display_name());
                    }
                });
            ui.wide_slider("Offset X", &mut hud_cfg.margin_x, -400..=400, " px");
            ui.wide_slider("Margin Y", &mut hud_cfg.margin_y, 0..=400, " px");
            ui.wide_slider("HUD Scale", &mut hud_cfg.scale, 0.7..=2.0, "x");
            ui.wide_slider("Opacity", &mut hud_cfg.opacity, 0.30..=1.0, "");
            ui.space_group();
            ui.subsection_title("HUD Elements");
            ui.toggle_switch(
                &mut hud_cfg.show_suspension_rails,
                "Show Suspension Travel Rails",
            );
            ui.toggle_switch(&mut hud_cfg.show_actuator_mirror, "Show Actuator Mirror Strip");
            ui.toggle_switch(&mut hud_cfg.show_numbers, "Show Signed Slip % Numbers");
            ui.toggle_switch(
                &mut hud_cfg.click_through_locked,
                "Click-Through Locked (uncheck on Win/X11 to drag)",
            );
            ui.toggle_switch(
                &mut hud_cfg.hide_when_no_rbr,
                "Auto-Hide When No RBR / ReRBR Game Window",
            );
            ui.toggle_switch(
                &mut hud_cfg.blink_on_show,
                "Blink Briefly When HUD Opens",
            );
        });

        cols[0].space_group();
        cols[0].card("Window & System Tray", |ui| {
            let (tray_status, tray_col) = if !view.tray_cfg.enabled {
                ("System Tray: Disabled", PALETTE.text_muted)
            } else if view.tray_available {
                (
                    "System Tray: Active (click icon to toggle, right-click for menu)",
                    PALETTE.ok,
                )
            } else {
                (
                    "System Tray: Unavailable in this desktop session",
                    PALETTE.warn,
                )
            };
            ui.label(RichText::new(tray_status).small().color(tray_col));
            ui.space_group();
            ui.toggle_switch(
                view.full_fps_when_unfocused,
                "Animate at Full Speed When Unfocused (Secondary Monitor)",
            )
            .on_hover_text(
                "Keep the main window updating at 60 Hz even when another window (like RBR) has focus, instead of throttling to 3 Hz.",
            );
            ui.toggle_switch(&mut view.tray_cfg.enabled, "Enable System Tray Icon");
            ui.toggle_switch(
                &mut view.tray_cfg.close_to_tray,
                "Close Button Hides to Tray (Quit via Tray Menu)",
            );
            ui.toggle_switch(
                &mut view.tray_cfg.minimize_to_tray,
                "Minimize Hides to Tray (Windows / X11)",
            );
            ui.toggle_switch(
                &mut view.tray_cfg.start_in_tray,
                "Start Hidden in System Tray",
            );
            ui.space_group();
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(view.tray_available && view.tray_cfg.enabled, |ui| {
                    if ui
                        .styled_button("Hide to Tray", ButtonVariant::Secondary)
                        .clicked()
                    {
                        actions.push(AppAction::HideToTray);
                    }
                });
                if ui
                    .styled_button("Quit StagePulse", ButtonVariant::Danger)
                    .clicked()
                {
                    actions.push(AppAction::QuitApp);
                }
            });
        });

        // Right: Backend, 4-Ch Audio Doctor, UDP Relay & Diagnostics
        let right = &mut cols[1];
        right.card("Controller Backend & DSX Integration", |ui| {
            for pref in [
                BackendPreference::Auto,
                BackendPreference::NativeDirect,
                BackendPreference::DsxV3,
                BackendPreference::DsxLegacyUdp,
            ] {
                ui.radio_value(&mut ctrl_cfg.preference, pref, pref.display_name());
            }
            ui.checkbox(
                &mut ctrl_cfg.dsx_mod_haptics_fallback,
                "Use DSX Type=10 Haptics when 4-ch USB audio is unavailable (BT)",
            );
            if matches!(
                view.controller.backend,
                ActiveBackend::NativeUsb | ActiveBackend::NativeBluetoothFallback
            ) && view.controller.dsx_active()
            {
                if view.controller.native_leds_yielded_to_dsx {
                    ui.callout(
                        CalloutKind::Info,
                        "DSX is open alongside Native Direct — StagePulse is yielding LED bar & touchpad indicators to DSX to prevent flickering. Switch Backend to Auto / DSX v3 or close DSX for native shift lights.",
                    );
                } else {
                    ui.callout(
                        CalloutKind::Warning,
                        "DSX is open alongside Native Direct with LED yielding disabled — both apps may write controller LEDs and cause flickering.",
                    );
                }
            }
            #[cfg(target_os = "windows")]
            ui.muted_label(&format!(
                "DSX Running: {} · DSX Mod Pipe (DSX.Mod.v1): {}",
                if view.controller.dsx_active() { "Yes" } else { "No" },
                if view.controller.dsx_socket_detected { "Yes" } else { "No" }
            ));
            #[cfg(not(target_os = "windows"))]
            ui.muted_label(&format!(
                "DSX Running: {} · DSX Linux Socket: {} · DSX Proxy Active: {}",
                if view.controller.dsx_active() { "Yes" } else { "No" },
                if view.controller.dsx_socket_detected { "Yes" } else { "No" },
                if view.controller.dsx_proxy_detected { "Yes" } else { "No" }
            ));
        });

        right.space_group();
        right.card("4-Channel Procedural Audio Output", |ui| {
            if view.audio_health.connected {
                ui.label(format!(
                    "Active: {} ({} Hz, {} ch, {})",
                    view.audio_health.device_name,
                    view.audio_health.sample_rate,
                    view.audio_health.channels,
                    view.audio_health.format_label
                ));
            }
            if view.audio_health.dsx_audio_loopback_active {
                ui.callout(
                    CalloutKind::Warning,
                    "Warning: DSX Audio-to-Haptics loopback (DSX_Persistent input stream) is active — desktop audio (music/browser) is mixing into DualSense haptics. Disable Audio-to-Haptics in your DSX profile for clean StagePulse feedback.",
                );
            }
            if let Some(hint) = &view.audio_health.diagnostic_hint {
                ui.callout(CalloutKind::Warning, hint);
            }
            egui::ComboBox::from_label("Audio Device")
                .selected_text(if view.selected_audio_device.is_empty() {
                    "Auto (DualSense / DSX 4-ch)"
                } else {
                    view.selected_audio_device.as_str()
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        view.selected_audio_device,
                        String::new(),
                        "Auto (DualSense / DSX 4-ch)",
                    );
                    for dev in view.audio_devices {
                        let tag = if dev.supports_4ch_48k { " [4ch 48k]" } else { "" };
                        ui.selectable_value(
                            view.selected_audio_device,
                            dev.name.clone(),
                            format!("{}{}", dev.display_name, tag),
                        );
                    }
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Apply / Reconnect Audio").clicked() {
                    let pref = if view.selected_audio_device.is_empty() {
                        None
                    } else {
                        Some(view.selected_audio_device.clone())
                    };
                    actions.push(AppAction::ReconnectAudio(pref));
                }
                if ui.button("Refresh Devices").clicked() {
                    actions.push(AppAction::RefreshAudioDevices);
                }
            });
        });

        right.space_group();
        right.card("RBR / ReRBR UDP & Relay", |ui| {
            if let Some(error) = view.rbr_udp_error {
                ui.callout(CalloutKind::Warning, error);
            }
            ui.muted_label(&match view.rbr_udp_listen_port {
                Some(port) => format!("Listening on UDP port {port}"),
                None => "UDP receiver unavailable".to_string(),
            });
            if let Some(port) = view.rbr_udp_listen_port {
                ui.muted_label(&format!(
                    "ReRBR Settings → Telemetry → Send NGP telemetry to 127.0.0.1:{port}. Start a live drive."
                ));
            }
            ui.horizontal(|ui| {
                ui.label("Listen Port:");
                ui.add(egui::DragValue::new(view.udp_port).range(1024..=65535));
            });
            ui.horizontal(|ui| {
                ui.label("Relay Targets (CSV):");
                ui.text_edit_singleline(view.udp_relay_csv);
            });
            ui.horizontal_wrapped(|ui| {
                if ui
                    .styled_button("Apply UDP / Relay", ButtonVariant::Secondary)
                    .clicked()
                {
                    actions.push(AppAction::ApplyUdpSettings {
                        port: *view.udp_port,
                        relay_csv: view.udp_relay_csv.clone(),
                    });
                }
            });
            ui.muted_label(&format!(
                "FFB / Wheel-Omega Bridge: {}. Original RBR only. ReRBR uses UDP estimates without the plugin.",
                view.rbr_ffb_source.short_label()
            ));
        });

        right.space_group();
        right.card("Recording & Replay", |ui| {
            if let Some(error) = view.recording_error {
                ui.colored_label(PALETTE.danger_text, error);
                ui.muted_label("Check storage, then record manually, re-enable auto-record, or apply a folder to retry.");
                ui.space_group();
            }
            ui.label("Recordings directory");
            ui.add(
                egui::TextEdit::singleline(view.recordings_dir_input)
                    .hint_text("Default (leave empty), or enter an absolute folder path")
                    .desired_width(f32::INFINITY),
            );
            ui.muted_label(&format!("Current folder: {}", view.recordings_dir_label));
            ui.horizontal_wrapped(|ui| {
                if ui.styled_button("Apply Folder", ButtonVariant::Secondary).clicked() {
                    actions.push(AppAction::SetRecordingsDirectory(
                        view.recordings_dir_input.clone(),
                    ));
                }
                if ui.button("Use Default").clicked() {
                    actions.push(AppAction::SetRecordingsDirectory(String::new()));
                }
                if ui.button("Open recordings folder").clicked() {
                    actions.push(AppAction::OpenRecordingsFolder);
                }
            });
            ui.muted_label("Apply changes, then Save Config to keep them. Active recordings finish in their original folder.");
            ui.space_group();
            ui.horizontal_wrapped(|ui| {
                let (rec_label, rec_variant) = if view.recording_active {
                    ("Stop .simrec Recording", ButtonVariant::Danger)
                } else {
                    ("Record .simrec Session", ButtonVariant::Secondary)
                };
                if ui.styled_button(rec_label, rec_variant).clicked() {
                    actions.push(AppAction::ToggleRecording);
                }
            });
            ui.space_group();
            if ui
                .toggle_switch(
                    view.auto_record_live,
                    "Auto-record live runs (splits on stage change / 5s idle)",
                )
                .changed()
            {
                actions.push(AppAction::SetAutoRecord(*view.auto_record_live));
            }
        });

        if !view.controller.diagnostics.is_empty() {
            right.space_group();
            right.card("Diagnostics Log", |ui| {
                for msg in &view.controller.diagnostics {
                    ui.label(
                        RichText::new(format!("• {msg}"))
                            .font(mono(12.0))
                            .color(PALETTE.danger_text),
                    );
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_trace_plot_locks_bounds_even_with_out_of_range_points() {
        let hud_snap = HudSnapshot::default();
        let bench = BenchState::default();
        let replay = ReplayUiState::default();
        let controller = ControllerStatus::default();
        let audio = AudioHealth::default();
        let ctx = egui::Context::default();
        let mut selected_audio = String::new();
        let mut udp_port = 6776;
        let mut udp_relay_csv = String::new();
        let mut auto_record = false;
        let mut tray_cfg = TrayConfig::default();
        let mut full_fps = true;
        let slip_history = [[10.0, 0.2], [95.0, 2.5], [100.0, -0.4]];
        let vcm_left = [[10.0, 0.0], [95.0, 0.5], [100.0, 0.8]];
        let vcm_right = [[10.0, 0.0], [95.0, 0.3], [100.0, 0.6]];

        let view = UiRuntimeView {
            hud_snap: &hud_snap,
            active_source: GameId::RbrNgp,
            bench_state: &bench,
            replay_state: &replay,
            replay_files: &[],
            controller: &controller,
            audio_health: &audio,
            audio_devices: &[],
            selected_audio_device: &mut selected_audio,
            slip_history: &slip_history,
            vcm_left_history: &vcm_left,
            vcm_right_history: &vcm_right,
            sweep_active: false,
            sweep_progress: 0.0,
            sweep_results: &[],
            sweep_suggestion: None,
            udp_port: &mut udp_port,
            udp_relay_csv: &mut udp_relay_csv,
            rbr_udp_listen_port: Some(6776),
            rbr_udp_error: None,
            recording_active: false,
            recording_error: None,
            auto_record_live: &mut auto_record,
            recordings_dir_input: &mut String::new(),
            recordings_dir_label: "Default recordings folder",
            rbr_ffb_source: RbrFfbSource::Disconnected,
            has_unsaved_changes: false,
            overlay_backend_label: "test",
            hud_monitors: &[],
            hud_active_monitor: "",
            hud_rbr_detected: false,
            hud_visible: false,
            tray_cfg: &mut tray_cfg,
            tray_available: true,
            full_fps_when_unfocused: &mut full_fps,
            native_refresh_rate: &mut false,
            chart_x_max: None,
            window_chrome: None,
        };

        let mut bounds_opt = None;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 320.0),
                )),
                ..Default::default()
            },
            |ui| {
                let resp = draw_live_trace_plot(ui, &view, 240.0);
                bounds_opt = Some(*resp.transform.bounds());
            },
        );
        // egui panics under `debug_assertions` if a TexturesDelta is dropped unapplied.
        out.textures_delta.clear();
        let bounds = bounds_opt.expect("plot bounds");
        assert!(
            (bounds.min()[0] - 94.0).abs() < 1e-6,
            "x_min={}",
            bounds.min()[0]
        );
        assert!(
            (bounds.max()[0] - 100.0).abs() < 1e-6,
            "x_max={}",
            bounds.max()[0]
        );
        assert!(
            (bounds.min()[1] - (-1.05)).abs() < 1e-6,
            "y_min={}",
            bounds.min()[1]
        );
        assert!(
            (bounds.max()[1] - 1.05).abs() < 1e-6,
            "y_max={}",
            bounds.max()[1]
        );
    }

    #[test]
    fn live_trace_plot_renders_uniform_paths_without_band_shapes_for_dense_points() {
        let hud_snap = HudSnapshot::default();
        let bench = BenchState::default();
        let replay = ReplayUiState::default();
        let controller = ControllerStatus::default();
        let audio = AudioHealth::default();
        let ctx = egui::Context::default();
        let mut selected_audio = String::new();
        let mut udp_port = 6776;
        let mut udp_relay_csv = String::new();
        let mut auto_record = false;
        let mut tray_cfg = TrayConfig::default();
        let mut full_fps = true;
        // 1,200 points over 6s (~200 Hz, <1 px apart horizontally at 640 px width)
        let mut slip_history = Vec::with_capacity(1200);
        let mut vcm_left = Vec::with_capacity(1200);
        let mut vcm_right = Vec::with_capacity(1200);
        for i in 0..1200 {
            let t = 10.0 + (i as f64) * 0.005;
            let osc = ((i as f64) * 0.6).sin() * 0.5;
            slip_history.push([t, (t * 0.3).sin() * 0.8]);
            vcm_left.push([t, osc.abs()]);
            vcm_right.push([t, (-osc).abs()]);
        }

        let view = UiRuntimeView {
            hud_snap: &hud_snap,
            active_source: GameId::RbrNgp,
            bench_state: &bench,
            replay_state: &replay,
            replay_files: &[],
            controller: &controller,
            audio_health: &audio,
            audio_devices: &[],
            selected_audio_device: &mut selected_audio,
            slip_history: &slip_history,
            vcm_left_history: &vcm_left,
            vcm_right_history: &vcm_right,
            sweep_active: false,
            sweep_progress: 0.0,
            sweep_results: &[],
            sweep_suggestion: None,
            udp_port: &mut udp_port,
            udp_relay_csv: &mut udp_relay_csv,
            rbr_udp_listen_port: Some(6776),
            rbr_udp_error: None,
            recording_active: false,
            recording_error: None,
            auto_record_live: &mut auto_record,
            recordings_dir_input: &mut String::new(),
            recordings_dir_label: "Default recordings folder",
            rbr_ffb_source: RbrFfbSource::Disconnected,
            has_unsaved_changes: false,
            overlay_backend_label: "test",
            hud_monitors: &[],
            hud_active_monitor: "",
            hud_rbr_detected: false,
            hud_visible: false,
            tray_cfg: &mut tray_cfg,
            tray_available: true,
            full_fps_when_unfocused: &mut full_fps,
            native_refresh_rate: &mut false,
            chart_x_max: None,
            window_chrome: None,
        };

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 320.0),
                )),
                ..Default::default()
            },
            |ui| {
                let _ = draw_live_trace_plot(ui, &view, 240.0);
            },
        );
        // egui panics under `debug_assertions` if a TexturesDelta is dropped unapplied.
        out.textures_delta.clear();

        fn has_band(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::Band(_) => true,
                egui::Shape::Vec(v) => v.iter().any(has_band),
                _ => false,
            }
        }
        fn count_paths(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Path(_) => 1,
                egui::Shape::Vec(v) => v.iter().map(count_paths).sum(),
                _ => 0,
            }
        }

        assert!(
            !out.shapes.iter().any(|s| has_band(&s.shape)),
            "dense live trace should never collapse into BandShape ribbons"
        );
        let path_count: usize = out.shapes.iter().map(|s| count_paths(&s.shape)).sum();
        assert!(
            path_count >= 3,
            "expected >=3 Path shapes for the 3 trace lines, got {path_count}"
        );
    }
}
