//! Transparent, borderless, always-on-top `eframe` secondary viewport overlay
//! used on Windows, Linux X11, and GNOME Wayland fallback.

use crate::rbr_window::RbrWindowProbe;
use egui::{Pos2, Vec2, ViewportBuilder, ViewportId};
use std::time::Instant;
use telemetry_ui::{
    HudAnchor, HudConfig, HudLayout, HudOverlayController, HudSnapshot, draw_hud_with_opacity,
    hud_logical_size,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HudPlacementKey {
    layout: HudLayout,
    anchor: HudAnchor,
    margin_x: i32,
    margin_y: i32,
    scale_pct: i32,
    show_actuator_mirror: bool,
}

impl HudPlacementKey {
    fn from_cfg(cfg: &HudConfig) -> Self {
        Self {
            layout: cfg.layout,
            anchor: cfg.anchor,
            margin_x: cfg.margin_x,
            margin_y: cfg.margin_y,
            scale_pct: (cfg.scale * 100.0).round() as i32,
            show_actuator_mirror: cfg.show_actuator_mirror,
        }
    }
}

#[derive(Debug, Default)]
pub struct ViewportHudState {
    ctrl: HudOverlayController,
    rbr_probe: RbrWindowProbe,
    last_placement: Option<HudPlacementKey>,
    last_passthrough: Option<bool>,
    pub rbr_present: bool,
    pub hud_visible: bool,
}

/// Computes the top-left logical position for the HUD viewport on a monitor of size `monitor_size`,
/// matching the anchor and margin conventions of the Wayland `wlr-layer-shell` backend.
pub fn compute_hud_viewport_pos(monitor_size: Vec2, hud_size: Vec2, cfg: &HudConfig) -> Pos2 {
    let max_x = (monitor_size.x - hud_size.x).max(0.0);
    let max_y = (monitor_size.y - hud_size.y).max(0.0);
    let mx_nonneg = cfg.margin_x.max(0) as f32;
    let my = cfg.margin_y.max(0) as f32;

    let (raw_x, raw_y) = match cfg.anchor {
        HudAnchor::BottomCenter => (
            (monitor_size.x - hud_size.x) * 0.5 + cfg.margin_x as f32,
            monitor_size.y - hud_size.y - my,
        ),
        HudAnchor::BottomLeft => (mx_nonneg, monitor_size.y - hud_size.y - my),
        HudAnchor::BottomRight => (
            monitor_size.x - hud_size.x - mx_nonneg,
            monitor_size.y - hud_size.y - my,
        ),
        HudAnchor::TopCenter => (
            (monitor_size.x - hud_size.x) * 0.5 + cfg.margin_x as f32,
            my,
        ),
        HudAnchor::TopLeft => (mx_nonneg, my),
        HudAnchor::TopRight => (monitor_size.x - hud_size.x - mx_nonneg, my),
    };

    Pos2::new(raw_x.clamp(0.0, max_x), raw_y.clamp(0.0, max_y))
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
        state.last_passthrough = None;
        return;
    }

    let size = hud_logical_size(cfg);
    let placement = HudPlacementKey::from_cfg(cfg);
    let placement_changed = state.last_placement != Some(placement);
    let passthrough_changed = state.last_passthrough != Some(cfg.click_through_locked);

    let fallback_monitor = ctx
        .input(|i| i.viewport().monitor_size)
        .unwrap_or(Vec2::new(1920.0, 1080.0));
    let initial_pos = compute_hud_viewport_pos(fallback_monitor, size, cfg);

    let mut builder = ViewportBuilder::default()
        .with_title("StagePulse HUD")
        .with_inner_size(size)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false)
        .with_mouse_passthrough(cfg.click_through_locked);
    if placement_changed {
        builder = builder.with_position(initial_pos);
    }

    let snap_copy = *snap;
    let cfg_copy = cfg.clone();

    ctx.show_viewport_immediate(
        ViewportId::from_hash_of("stagepulse_hud_viewport"),
        builder,
        |ui, _class| {
            let vp_ctx = ui.ctx();
            if placement_changed {
                let mon = vp_ctx
                    .input(|i| i.viewport().monitor_size)
                    .unwrap_or(fallback_monitor);
                let pos = compute_hud_viewport_pos(mon, size, &cfg_copy);
                vp_ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                vp_ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
            }
            if passthrough_changed {
                vp_ctx.send_viewport_cmd(egui::ViewportCommand::MousePassthrough(
                    cfg_copy.click_through_locked,
                ));
            }
            if !cfg_copy.click_through_locked {
                // Allow dragging the unlocked HUD anywhere over borderless RBR
                if vp_ctx.input(|i| i.pointer.primary_down()) {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
            draw_hud_with_opacity(ui, &snap_copy, &cfg_copy, opacity_mult);
        },
    );

    state.last_placement = Some(placement);
    state.last_passthrough = Some(cfg.click_through_locked);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_all_six_anchor_positions_with_clamping() {
        let mon = Vec2::new(1920.0, 1080.0);
        let hud = Vec2::new(200.0, 100.0);

        let mut cfg = HudConfig {
            anchor: HudAnchor::BottomCenter,
            margin_x: 20,
            margin_y: 18,
            ..Default::default()
        };
        assert_eq!(
            compute_hud_viewport_pos(mon, hud, &cfg),
            Pos2::new(880.0, 962.0)
        );

        cfg.anchor = HudAnchor::BottomLeft;
        assert_eq!(
            compute_hud_viewport_pos(mon, hud, &cfg),
            Pos2::new(20.0, 962.0)
        );

        cfg.anchor = HudAnchor::BottomRight;
        assert_eq!(
            compute_hud_viewport_pos(mon, hud, &cfg),
            Pos2::new(1700.0, 962.0)
        );

        cfg.anchor = HudAnchor::TopCenter;
        cfg.margin_x = -40;
        assert_eq!(
            compute_hud_viewport_pos(mon, hud, &cfg),
            Pos2::new(820.0, 18.0)
        );

        cfg.anchor = HudAnchor::TopLeft;
        assert_eq!(
            compute_hud_viewport_pos(mon, hud, &cfg),
            Pos2::new(0.0, 18.0)
        );

        cfg.anchor = HudAnchor::TopRight;
        cfg.margin_x = 30;
        assert_eq!(
            compute_hud_viewport_pos(mon, hud, &cfg),
            Pos2::new(1690.0, 18.0)
        );

        // Large margins clamp cleanly inside monitor bounds
        cfg.margin_x = 5000;
        cfg.margin_y = 5000;
        cfg.anchor = HudAnchor::TopLeft;
        assert_eq!(
            compute_hud_viewport_pos(mon, hud, &cfg),
            Pos2::new(1720.0, 980.0)
        );
    }
}
