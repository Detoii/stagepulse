//! 4-tab StagePulse main control panel (pure `egui` + `egui_plot`).

use crate::hud::{HudAnchor, HudConfig, HudLayout, HudSnapshot, draw_hud_in_ui};
use egui::{Color32, RichText, Ui};
use egui_plot::{Legend, Line, Plot, PlotPoints};
use haptics_dsp::{HapticConfig, SweepPoint};
use platform_io::{
    ActiveBackend, AudioDeviceInfo, AudioHealth, BackendPreference, ControllerConfig,
    ControllerStatus, TriggerPhilosophy,
};
use sim_telemetry::{
    BENCH_PATTERNS, BenchControl, BenchScenario, BenchState, GameId, QuickPulseTarget,
    ReplayControl, ReplayUiState, SlipPolarity, SurfaceType,
};
use std::path::PathBuf;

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
    pub recording_active: bool,
    pub auto_record_live: &'a mut bool,
    pub has_unsaved_changes: bool,
    pub overlay_backend_label: &'a str,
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
    egui::Panel::top("stagepulse_header").show(ui, |ui| {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("StagePulse")
                    .strong()
                    .size(18.0)
                    .color(Color32::from_rgb(56, 189, 248)),
            );
            ui.label(
                RichText::new("Works with DSX · Multi-Sim DualSense Haptics")
                    .small()
                    .weak(),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let hud_btn = egui::Button::new(if hud_cfg.enabled {
                    "HUD Overlay: ON"
                } else {
                    "HUD Overlay: OFF"
                })
                .fill(if hud_cfg.enabled {
                    Color32::from_rgb(14, 116, 144)
                } else {
                    Color32::from_rgb(30, 41, 59)
                });
                if ui.add(hud_btn).clicked() {
                    hud_cfg.enabled = !hud_cfg.enabled;
                }

                if view.recording_active {
                    status_pill(ui, "REC", Color32::from_rgb(239, 68, 68));
                }

                // Battery pill
                if view.controller.backend != ActiveBackend::Disconnected {
                    status_pill(
                        ui,
                        &format!("Bat {}%", view.controller.battery_pct),
                        Color32::from_rgb(34, 197, 94),
                    );
                }

                // 4-ch Audio status pill
                let audio_col = if view.audio_health.connected {
                    Color32::from_rgb(56, 189, 248)
                } else {
                    Color32::from_rgb(234, 179, 8)
                };
                status_pill(
                    ui,
                    if view.audio_health.connected {
                        "4-Ch PCM: Active"
                    } else {
                        "4-Ch PCM: Standby"
                    },
                    audio_col,
                );

                // Controller backend pill
                let ctrl_col = match view.controller.backend {
                    ActiveBackend::Disconnected => Color32::from_rgb(239, 68, 68),
                    ActiveBackend::NativeBluetoothFallback => Color32::from_rgb(234, 179, 8),
                    _ => Color32::from_rgb(34, 197, 94),
                };
                status_pill(ui, view.controller.backend.label(), ctrl_col);
            });
        });

        ui.separator();
        ui.horizontal(|ui| {
            ui.selectable_value(active_tab, MainTab::LiveTelemetry, "Live Telemetry");
            ui.selectable_value(active_tab, MainTab::TactileTuning, "Tactile Tuning & Profiles");
            ui.selectable_value(active_tab, MainTab::BenchCalibration, "Bench & IMU Calibration");
            ui.selectable_value(active_tab, MainTab::OverlayDiagnostics, "Overlay & Diagnostics");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let save_btn = if view.has_unsaved_changes {
                    egui::Button::new(
                        RichText::new("Save Config *")
                            .strong()
                            .color(Color32::from_rgb(15, 23, 42)),
                    )
                    .fill(Color32::from_rgb(250, 204, 21))
                } else {
                    egui::Button::new("Save Config")
                };
                if ui
                    .add(save_btn)
                    .on_hover_text("Persist current haptics, trigger, HUD, and UDP settings to config.toml")
                    .clicked()
                {
                    actions.push(AppAction::SaveConfig);
                }
            });
        });
        ui.add_space(2.0);
    });

    egui::CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| match active_tab {
            MainTab::LiveTelemetry => {
                draw_live_telemetry_tab(ui, hud_cfg, view, &mut actions);
            }
            MainTab::TactileTuning => {
                draw_tuning_tab(ui, haptic_cfg, ctrl_cfg, &mut actions);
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

fn status_pill(ui: &mut Ui, text: &str, dot_color: Color32) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(22, 29, 43))
        .stroke(egui::Stroke::new(1.0, Color32::from_rgb(42, 54, 76)))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, dot_color);
                ui.label(RichText::new(text).size(11.0));
            });
        });
}

fn draw_live_telemetry_tab(
    ui: &mut Ui,
    hud_cfg: &HudConfig,
    view: &UiRuntimeView<'_>,
    actions: &mut Vec<AppAction>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Telemetry Source:").strong());
        for src in [GameId::RbrNgp, GameId::ReplayFile, GameId::SyntheticBench] {
            if ui
                .selectable_label(view.active_source == src, src.display_name())
                .clicked()
            {
                actions.push(AppAction::SelectGameSource(src));
            }
        }
        ui.separator();
        ui.label(format!("Surface ({}):", view.hud_snap.telem.hud_surface_badge()));
        if ui.button("Auto").clicked() {
            actions.push(AppAction::SetStageSurface(None));
        }
        for s in [SurfaceType::Tarmac, SurfaceType::Gravel, SurfaceType::Snow] {
            if ui.button(s.badge()).clicked() {
                actions.push(AppAction::SetStageSurface(Some(s)));
            }
        }
        ui.separator();
        ui.label(format!(
            "Ground Speed: {:.1} km/h",
            view.hud_snap.telem.ground_speed_kmh
        ));
    });

    if view.active_source == GameId::ReplayFile {
        ui.add_space(6.0);
        ui.group(|ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Session Replay (.simrec):").strong());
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
                        .add(
                            egui::Slider::new(&mut pos, 0.0..=dur)
                                .text(format!("/ {:.1}s ({} pkts)", dur, view.replay_state.frame_count)),
                        )
                        .changed()
                    {
                        actions.push(AppAction::Replay(ReplayControl::Seek(pos)));
                    }
                }
            });
        });
    }

    ui.add_space(8.0);
    ui.columns(2, |cols| {
        cols[0].group(|ui| {
            ui.label(RichText::new("Live Grip & Chassis HUD Preview").strong());
            ui.add_space(6.0);
            let mut preview_cfg = *hud_cfg;
            preview_cfg.scale = 1.25;
            draw_hud_in_ui(ui, view.hud_snap, &preview_cfg);
        });

        cols[1].group(|ui| {
            ui.label(RichText::new("Live DualSense Actuator Output").strong());
            ui.add_space(4.0);
            let t = &view.hud_snap.telem;
            ui.label(format!(
                "L2 Trigger: {} ({:.0}%)",
                view.hud_snap.l2_str(),
                view.hud_snap.l2_intensity * 100.0
            ));
            draw_meter_bar(ui, view.hud_snap.l2_intensity, Color32::from_rgb(248, 113, 113));
            ui.label(format!(
                "R2 Trigger: {} ({:.0}%)",
                view.hud_snap.r2_str(),
                view.hud_snap.r2_intensity * 100.0
            ));
            draw_meter_bar(ui, view.hud_snap.r2_intensity, Color32::from_rgb(250, 204, 21));
            ui.label(format!(
                "Left Grip VCM (ch2): {:.0}%",
                view.hud_snap.left_vcm * 100.0
            ));
            draw_meter_bar(ui, view.hud_snap.left_vcm, Color32::from_rgb(56, 189, 248));
            ui.label(format!(
                "Right Grip VCM (ch3): {:.0}%",
                view.hud_snap.right_vcm * 100.0
            ));
            draw_meter_bar(ui, view.hud_snap.right_vcm, Color32::from_rgb(129, 140, 248));
            ui.add_space(4.0);
            ui.label(format!(
                "Wheel Δ km/h: FL {:+.1} | FR {:+.1} | RL {:+.1} | RR {:+.1}",
                t.wheel_delta_kmh[0],
                t.wheel_delta_kmh[1],
                t.wheel_delta_kmh[2],
                t.wheel_delta_kmh[3]
            ));
        });
    });

    ui.add_space(8.0);
    ui.group(|ui| {
        ui.label(RichText::new("Rolling Slip & VCM Output Trace (6 s window)").strong());
        let plot_h = (ui.available_height() - 12.0).clamp(180.0, 440.0);
        let x_max = view
            .slip_history
            .last()
            .map(|p| p[0])
            .unwrap_or(6.0)
            .max(6.0);
        let x_min = (x_max - 6.0).max(0.0);
        Plot::new("live_trace_plot")
            .height(plot_h)
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .allow_boxed_zoom(false)
            .reset()
            .include_x(x_min)
            .include_x(x_max)
            .include_y(-1.05)
            .include_y(1.05)
            .legend(Legend::default())
            .show(ui, |plot_ui| {
                plot_ui.line(
                    Line::new(
                        "Peak Signed Slip (norm)",
                        PlotPoints::from(view.slip_history.to_vec()),
                    )
                    .color(Color32::from_rgb(250, 204, 21)),
                );
                plot_ui.line(
                    Line::new(
                        "Left VCM (ch2)",
                        PlotPoints::from(view.vcm_left_history.to_vec()),
                    )
                    .color(Color32::from_rgb(56, 189, 248)),
                );
                plot_ui.line(
                    Line::new(
                        "Right VCM (ch3)",
                        PlotPoints::from(view.vcm_right_history.to_vec()),
                    )
                    .color(Color32::from_rgb(129, 140, 248)),
                );
            });
    });
}

fn draw_tuning_tab(
    ui: &mut Ui,
    haptic_cfg: &mut HapticConfig,
    ctrl_cfg: &mut ControllerConfig,
    _actions: &mut Vec<AppAction>,
) {
    // Quick-load starting presets (clear live vs. saved semantics)
    ui.group(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Load Starting Preset:").strong());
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
                .button("Reset Default")
                .on_hover_text("Restore factory default VCM gains")
                .clicked()
            {
                *haptic_cfg = HapticConfig::default();
            }
        });
        ui.label(
            RichText::new(
                "All changes apply live to your DualSense immediately. Presets load starting values into the sliders below; click 'Save Config' in the top bar to persist across restarts.",
            )
            .small()
            .weak(),
        );
    });

    ui.add_space(8.0);
    ui.columns(2, |cols| {
        // Left: 3-Layer Orthogonal Procedural Haptics Mixer
        cols[0].group(|ui| {
            ui.label(RichText::new("3-Layer Procedural VCM Haptics").strong());
            ui.checkbox(&mut haptic_cfg.enabled, "Enable Procedural Haptics");
            wide_slider(ui, "Master Gain", &mut haptic_cfg.master_gain, 0.0..=1.0, "");
            wide_slider(
                ui,
                "Slip Deadzone",
                &mut haptic_cfg.slip_threshold_pct,
                2.0..=25.0,
                "%",
            );
            ui.separator();
            ui.label(RichText::new("Layer 1: Wheel-Speed Slip (Equal-Force Balance)").weak());
            wide_slider(
                ui,
                "Front Axle Gain (100-138 Hz)",
                &mut haptic_cfg.front_gain,
                0.0..=1.2,
                "",
            );
            wide_slider(
                ui,
                "Rear Axle Gain (54-78 Hz, ~0.68 balanced)",
                &mut haptic_cfg.rear_gain,
                0.0..=1.2,
                "",
            );
            wide_slider(
                ui,
                "Right Grip Detune",
                &mut haptic_cfg.right_detune_hz,
                0.0..=8.0,
                " Hz",
            );
            ui.separator();
            ui.label(RichText::new("Layers 2 & 3: Suspension & Road Surface").weak());
            wide_slider(
                ui,
                "Suspension & Curb Impacts",
                &mut haptic_cfg.suspension_gain,
                0.0..=1.0,
                "",
            );
            wide_slider(
                ui,
                "Road Surface Texture Bed",
                &mut haptic_cfg.surface_gain,
                0.0..=1.0,
                "",
            );
            wide_slider(
                ui,
                "Slip Sidechain Ducking",
                &mut haptic_cfg.surface_duck_amount,
                0.0..=0.95,
                "",
            );
            ui.add_space(2.0);
            ui.checkbox(
                &mut haptic_cfg.airborne_droop_gate,
                "Airborne Droop Gating (weightless silence mid-jump)",
            );
        });

        // Right: 4 Adaptive Trigger Philosophies + Shift LEDs
        cols[1].group(|ui| {
            ui.label(RichText::new("Adaptive Triggers (L2 / R2)").strong());
            ui.checkbox(&mut ctrl_cfg.triggers.enabled, "Enable Adaptive Triggers");
            for phil in TriggerPhilosophy::ALL {
                ui.radio_value(
                    &mut ctrl_cfg.triggers.philosophy,
                    phil,
                    phil.display_name(),
                );
            }
            ui.label(
                RichText::new(ctrl_cfg.triggers.philosophy.description())
                    .small()
                    .weak(),
            );
            ui.add_space(4.0);
            wide_slider(
                ui,
                "Trigger Intensity",
                &mut ctrl_cfg.triggers.strength,
                0.0..=1.0,
                "",
            );
            wide_slider(
                ui,
                "Trigger Slip Threshold",
                &mut ctrl_cfg.triggers.slip_threshold_pct,
                2.0..=30.0,
                "%",
            );
            ui.checkbox(
                &mut ctrl_cfg.triggers.rev_limiter_pulse,
                "Subtle R2 Rev-Limiter Micro-Pulse",
            );
            ui.checkbox(
                &mut ctrl_cfg.triggers.soft_bite_point_enabled,
                "Optional L2 Soft Bite-Point Cue (off by default)",
            );
            if ctrl_cfg.triggers.soft_bite_point_enabled {
                wide_slider(
                    ui,
                    "Bite Zone (2..7)",
                    &mut ctrl_cfg.triggers.soft_bite_point_pos,
                    2..=7,
                    "",
                );
                wide_slider(
                    ui,
                    "Bite Cue Strength (1..3)",
                    &mut ctrl_cfg.triggers.soft_bite_point_strength,
                    1..=3,
                    "",
                );
            }

            ui.separator();
            ui.label(RichText::new("RPM Shift Lightbar & Player LEDs").strong());
            ui.checkbox(&mut ctrl_cfg.leds.enabled, "Enable Lightbar Shift Lights");
            ui.checkbox(
                &mut ctrl_cfg.leds.player_leds_rpm_bar,
                "Progressive 5-LED Touchpad RPM Bar",
            );
            wide_slider(
                ui,
                "Yellow RPM Threshold",
                &mut ctrl_cfg.leds.yellow_rpm_pct,
                0.50..=0.90,
                "",
            );
            wide_slider(
                ui,
                "Red RPM Threshold",
                &mut ctrl_cfg.leds.red_rpm_pct,
                0.70..=0.98,
                "",
            );
        });
    });
}

fn draw_bench_tab(
    ui: &mut Ui,
    view: &UiRuntimeView<'_>,
    actions: &mut Vec<AppAction>,
) {
    ui.columns(2, |cols| {
        // Left: 7 Wheel Patterns + Stepped Sine + Quick Corner & Rally Scenario Pulses
        cols[0].group(|ui| {
            ui.label(RichText::new("Synthetic Telemetry Test Bench").strong());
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
            ui.label(format!(
                "Phase: {} ({:.1}s / 60.0s)",
                view.bench_state.phase_label, t
            ));
            if wide_slider(ui, "Seek Timeline", &mut t, 0.0..=60.0, " s") {
                actions.push(AppAction::Bench(BenchControl::Seek(t)));
            }

            ui.horizontal(|ui| {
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

            ui.separator();
            ui.label(RichText::new("7 Wheel Patterns").strong());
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

            ui.separator();
            ui.label(RichText::new("Instant Wheel-Slip Pulses (0.85 s)").strong());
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

            ui.add_space(4.0);
            ui.label(RichText::new("Instant Impact & Crash Pulses (Heavy Thump)").strong());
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

            ui.separator();
            ui.label(RichText::new("Interactive 4 s Rally Scenarios (HUD + Haptics)").strong());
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
        cols[1].group(|ui| {
            ui.label(RichText::new("Closed-Loop VCM Resonance Calibration (40–180 Hz)").strong());
            ui.label(
                RichText::new(
                    "Plays pure 0.85-amplitude tones on ch2 & ch3 while sampling the DualSense onboard IMU (Native USB mode) to measure your controller's exact mechanical peak.",
                )
                .small()
                .weak(),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if !view.sweep_active {
                    if ui.button("Run 40–180 Hz Resonance Sweep").clicked() {
                        actions.push(AppAction::StartImuSweep);
                    }
                } else if ui.button("Cancel Sweep").clicked() {
                    actions.push(AppAction::CancelImuSweep);
                }
                if let Some(imu) = view.controller.latest_imu_mag {
                    ui.label(format!("Live IMU |a|: {:.0}", imu));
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
                            .color(Color32::from_rgb(56, 189, 248)),
                    );
                });

            if let Some((rear_hz, front_hz, rear_gain)) = view.sweep_suggestion {
                ui.add_space(4.0);
                ui.label(format!(
                    "Suggested: Rear {:.0}–{:.0} Hz (gain {:.2}) · Front {:.0}–{:.0} Hz",
                    rear_hz.0, rear_hz.1, rear_gain, front_hz.0, front_hz.1
                ));
                if ui.button("Apply Suggested Calibration").clicked() {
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
        cols[0].group(|ui| {
            ui.label(RichText::new("In-Game Click-Through HUD Overlay").strong());
            ui.label(
                RichText::new(format!("Active Overlay Host: {}", view.overlay_backend_label))
                    .small()
                    .weak(),
            );
            ui.checkbox(&mut hud_cfg.enabled, "Show In-Game HUD Overlay");
            ui.horizontal(|ui| {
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
            wide_slider(ui, "Offset X", &mut hud_cfg.margin_x, -400..=400, " px");
            wide_slider(ui, "Margin Y", &mut hud_cfg.margin_y, 0..=400, " px");
            wide_slider(ui, "HUD Scale", &mut hud_cfg.scale, 0.7..=2.0, "x");
            wide_slider(ui, "Opacity", &mut hud_cfg.opacity, 0.30..=1.0, "");
            ui.checkbox(&mut hud_cfg.show_suspension_rails, "Show Suspension Travel Rails");
            ui.checkbox(&mut hud_cfg.show_actuator_mirror, "Show Actuator Mirror Strip");
            ui.checkbox(&mut hud_cfg.show_numbers, "Show Signed Slip % Numbers");
            ui.checkbox(
                &mut hud_cfg.click_through_locked,
                "Click-Through Locked (uncheck on Win/X11 to drag)",
            );
        });

        // Right: Backend, 4-Ch Audio Doctor, UDP Relay & Diagnostics
        cols[1].group(|ui| {
            ui.label(RichText::new("Controller Backend & DSX Integration").strong());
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
            ui.label(
                RichText::new(format!(
                    "DSX Linux Socket: {} · DSX Proxy Active: {}",
                    if view.controller.dsx_socket_detected { "Yes" } else { "No" },
                    if view.controller.dsx_proxy_detected { "Yes" } else { "No" }
                ))
                .small()
                .weak(),
            );

            ui.separator();
            ui.label(RichText::new("4-Channel Procedural Audio Output").strong());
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
                egui::Frame::NONE
                    .fill(Color32::from_rgba_unmultiplied(245, 158, 11, 32))
                    .stroke(egui::Stroke::new(1.0, Color32::from_rgb(245, 158, 11)))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.colored_label(
                            Color32::from_rgb(253, 224, 71),
                            "Warning: DSX Audio-to-Haptics loopback (DSX_Persistent input stream) is active — desktop audio (music/browser) is mixing into DualSense haptics. Disable Audio-to-Haptics in your DSX profile for clean StagePulse feedback.",
                        );
                    });
            }
            if let Some(hint) = &view.audio_health.diagnostic_hint {
                ui.colored_label(Color32::from_rgb(251, 191, 36), hint);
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
            ui.horizontal(|ui| {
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

            ui.separator();
            ui.label(RichText::new("RBR NGP UDP & Relay Forwarder").strong());
            ui.horizontal(|ui| {
                ui.label("Listen Port:");
                ui.add(egui::DragValue::new(view.udp_port).range(1024..=65535));
            });
            ui.horizontal(|ui| {
                ui.label("Relay Targets (CSV):");
                ui.text_edit_singleline(view.udp_relay_csv);
            });
            ui.horizontal(|ui| {
                if ui.button("Apply UDP / Relay").clicked() {
                    actions.push(AppAction::ApplyUdpSettings {
                        port: *view.udp_port,
                        relay_csv: view.udp_relay_csv.clone(),
                    });
                }
                if ui
                    .button(if view.recording_active {
                        "Stop .simrec Recording"
                    } else {
                        "Record .simrec Session"
                    })
                    .clicked()
                {
                    actions.push(AppAction::ToggleRecording);
                }
            });
            if ui
                .checkbox(
                    view.auto_record_live,
                    "Auto-record live RBR runs into recordings/ (splits on stage change / 5s idle)",
                )
                .changed()
            {
                actions.push(AppAction::SetAutoRecord(*view.auto_record_live));
            }

            if !view.controller.diagnostics.is_empty() {
                ui.separator();
                ui.label(RichText::new("Diagnostics Log").strong());
                for msg in &view.controller.diagnostics {
                    ui.colored_label(Color32::from_rgb(252, 165, 165), format!("• {msg}"));
                }
            }
        });
    });
}

fn draw_meter_bar(ui: &mut Ui, frac: f32, fill: Color32) {
    let frac = frac.clamp(0.0, 1.0);
    let desired = egui::vec2(ui.available_width().max(60.0), 9.0);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, Color32::from_rgb(20, 27, 40));
    p.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(1.0, Color32::from_rgb(38, 49, 68)),
        egui::StrokeKind::Inside,
    );
    if frac > 0.005 {
        let mut fill_rect = rect;
        fill_rect.max.x = rect.min.x + rect.width() * frac;
        p.rect_filled(fill_rect, 3.0, fill);
    }
}

/// Full-width slider with clean top label so controls use available horizontal space
/// cleanly across Tuning, Bench, and Overlay panels.
fn wide_slider<Num: egui::emath::Numeric>(
    ui: &mut Ui,
    label: &str,
    value: &mut Num,
    range: std::ops::RangeInclusive<Num>,
    suffix: &str,
) -> bool {
    ui.add_space(3.0);
    ui.label(RichText::new(label).color(Color32::from_rgb(203, 213, 225)));
    let prev_w = ui.spacing().slider_width;
    ui.spacing_mut().slider_width = (ui.available_width() - 82.0).clamp(160.0, 440.0);
    let mut slider = egui::Slider::new(value, range);
    if !suffix.is_empty() {
        slider = slider.suffix(suffix);
    }
    let resp = ui.add(slider);
    ui.spacing_mut().slider_width = prev_w;
    resp.changed()
}
