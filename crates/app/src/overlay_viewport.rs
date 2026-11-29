//! Transparent, borderless, always-on-top `eframe` secondary viewport overlay
//! used on Windows, Linux X11, and GNOME Wayland fallback.

use egui::{ViewportBuilder, ViewportId};
use telemetry_ui::{HudConfig, HudSnapshot, draw_hud, hud_logical_size};

pub fn show_viewport_overlay(ctx: &egui::Context, snap: &HudSnapshot, cfg: &HudConfig) {
    if !cfg.enabled {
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
        draw_hud(ui, &snap_copy, &cfg_copy);
    });
}
