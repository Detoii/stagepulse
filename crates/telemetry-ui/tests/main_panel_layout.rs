use egui::{Pos2, RawInput, Rect, Shape, vec2};
use haptics_dsp::HapticConfig;
use platform_io::{ActiveBackend, AudioHealth, ControllerConfig, ControllerStatus};
use sim_telemetry::{BenchState, GameId, RbrFfbSource, ReplayUiState};
use telemetry_ui::{
    HudConfig, HudLayout, HudSnapshot, MainTab, MonitorOption, PALETTE, TrayConfig, UiRuntimeView,
    WindowChrome, apply_theme, draw_main_panel,
};

#[test]
fn tab_cards_fit_at_minimum_and_default_size() {
    let hud_snap = HudSnapshot::default();
    let bench = BenchState::default();
    let replay = ReplayUiState::default();
    let controller = ControllerStatus {
        backend: ActiveBackend::NativeBluetoothFallback,
        battery_pct: 100,
        ..Default::default()
    };
    let audio = AudioHealth::default();
    let monitors = [MonitorOption {
        name: "DP-1".into(),
        label: "DP-1 (2560×1440 @ 280 Hz · GBT MO27Q28GR)".into(),
    }];
    let mut failures = Vec::new();

    for (size, window_chrome) in [
        (vec2(880.0, 620.0), None),
        (vec2(1080.0, 740.0), None),
        (vec2(880.0, 620.0), Some(WindowChrome::default())),
        (
            vec2(1080.0, 740.0),
            Some(WindowChrome {
                draw_outer_border: true,
                ..WindowChrome::default()
            }),
        ),
    ] {
        for mut tab in [
            MainTab::LiveTelemetry,
            MainTab::TactileTuning,
            MainTab::BenchCalibration,
            MainTab::OverlayDiagnostics,
        ] {
            let ctx = egui::Context::default();
            apply_theme(&ctx);
            let mut hud = HudConfig {
                layout: HudLayout::TuningExpanded,
                target_monitor: "DP-1".into(),
                ..Default::default()
            };
            let mut haptics = HapticConfig::default();
            let mut ctrl = ControllerConfig::default();
            let mut tray_cfg = TrayConfig::default();
            let mut view = UiRuntimeView {
                hud_snap: &hud_snap,
                active_source: GameId::RbrNgp,
                bench_state: &bench,
                replay_state: &replay,
                replay_files: &[],
                controller: &controller,
                audio_health: &audio,
                audio_devices: &[],
                selected_audio_device: &mut String::new(),
                slip_history: &[],
                vcm_left_history: &[],
                vcm_right_history: &[],
                sweep_active: false,
                sweep_progress: 0.0,
                sweep_results: &[],
                sweep_suggestion: None,
                udp_port: &mut 6776,
                udp_relay_csv: &mut String::new(),
                rbr_udp_listen_port: Some(6776),
                rbr_udp_error: None,
                recording_active: true,
                recording_error: None,
                auto_record_live: &mut true,
                recordings_dir_input: &mut String::new(),
                recordings_dir_label: "Default recordings folder",
                rbr_ffb_source: RbrFfbSource::PluginUdp(6777),
                has_unsaved_changes: true,
                overlay_backend_label: "Native Wayland wlr-layer-shell (Layer::Overlay Click-Through)",
                hud_monitors: &monitors,
                hud_active_monitor: "DP-1",
                hud_rbr_detected: true,
                hud_visible: true,
                tray_cfg: &mut tray_cfg,
                tray_available: true,
                full_fps_when_unfocused: &mut false,
                native_refresh_rate: &mut false,
                chart_x_max: None,
                window_chrome,
            };
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| {
                    assert!(
                        draw_main_panel(ui, &mut tab, &mut haptics, &mut ctrl, &mut hud, &mut view)
                            .is_empty()
                    );
                },
            );
            // egui panics under `debug_assertions` if a TexturesDelta is dropped unapplied.
            output.textures_delta.clear();
            let cards: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    Shape::Rect(r) if r.fill == PALETTE.bg_card => Some(r.rect),
                    _ => None,
                })
                .collect();
            assert!(!cards.is_empty(), "{tab:?} at {size:?} produced no cards");
            for (i, card) in cards.iter().enumerate() {
                if card.right() > size.x + 0.5 {
                    failures.push(format!("{tab:?} at {size:?}: {card:?} overflows"));
                }
                for neighbor in &cards[i + 1..] {
                    if card.shrink(0.5).intersects(neighbor.shrink(0.5)) {
                        failures.push(format!(
                            "{tab:?} at {size:?}: cards overlap: {card:?}, {neighbor:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
