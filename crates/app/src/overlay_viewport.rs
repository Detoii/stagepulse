//! Transparent, borderless, always-on-top `eframe` secondary viewport overlay
//! used on Windows, Linux X11, and GNOME Wayland fallback.

use crate::rbr_window::RbrWindowProbe;
use egui::{ViewportBuilder, ViewportId};
use std::time::Instant;
use telemetry_ui::{
    HudConfig, HudOverlayController, HudSnapshot, draw_hud_with_opacity, hud_logical_size,
};

#[derive(Debug, Default)]
pub struct ViewportHudState {
    ctrl: HudOverlayController,
    rbr_probe: RbrWindowProbe,
    pub rbr_present: bool,
    pub hud_visible: bool,
}

pub fn show_viewport_overlay(
    ctx: &egui::Context,
    snap: &HudSnapshot,
    cfg: &HudConfig,
    state: &mut ViewportHudState,
) {
    let now = Instant::now();
    // Poll RBR presence whenever HUD is enabled (or if we need to update the Diagnostics status)
    state.rbr_present = state.rbr_probe.is_present(now);

    let (should_show, opacity_mult) = state.ctrl.update(cfg, state.rbr_present, now);
    state.hud_visible = should_show;
    if !should_show {
        return;
    }

    let size = hud_logical_size(cfg);
    let builder = ViewportBuilder::default()
        .with_title("StagePulse HUD")
        .with_inner_size(size)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_mouse_passthrough(cfg.click_through_locked);

    let snap_copy = *snap;
    let cfg_copy = cfg.clone();

    ctx.show_viewport_immediate(ViewportId::from_hash_of("stagepulse_hud_viewport"), builder, |ui, _class| {
        if !cfg_copy.click_through_locked {
            // Allow dragging the unlocked HUD anywhere over borderless RBR
            if ui.ctx().input(|i| i.pointer.primary_down()) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
        }
        draw_hud_with_opacity(ui, &snap_copy, &cfg_copy, opacity_mult);
    });
}
