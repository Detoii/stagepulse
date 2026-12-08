//! Transparent, borderless, always-on-top `eframe` secondary viewport overlay
//! used on Windows, Linux X11, and GNOME Wayland fallback.

use crate::rbr_window::RbrWindowProbe;
use egui::{Pos2, Vec2, ViewportBuilder, ViewportId};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telemetry_ui::{
    HudAnchor, HudConfig, HudLayout, HudOverlayController, HudSnapshot, draw_hud_with_opacity,
    hud_logical_size,
};

const HUD_60_FPS_PERIOD: Duration = Duration::from_nanos(16_666_667);
const HUD_60_FPS_VSYNC_LEAD: Duration = Duration::from_millis(2);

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
struct HudFramePacer {
    next_deadline: Option<Instant>,
}

impl HudFramePacer {
    fn reset(&mut self) {
        self.next_deadline = None;
    }

    fn next_60fps_delay(&mut self, now: Instant) -> Duration {
        let deadline = match self.next_deadline {
            Some(prev) if now < prev => prev,
            Some(prev) => {
                let candidate = prev + HUD_60_FPS_PERIOD;
                if candidate <= now || now.saturating_duration_since(prev) > HUD_60_FPS_PERIOD * 2 {
                    now + HUD_60_FPS_PERIOD - HUD_60_FPS_VSYNC_LEAD
                } else {
                    candidate
                }
            }
            None => now + HUD_60_FPS_PERIOD - HUD_60_FPS_VSYNC_LEAD,
        };
        self.next_deadline = Some(deadline);
        deadline.saturating_duration_since(now)
    }
}

struct DeferredHudShared {
    hud_rx: Option<triple_buffer::Output<HudSnapshot>>,
    latest_snap: HudSnapshot,
    cfg: HudConfig,
    ctrl: HudOverlayController,
    last_placement: Option<HudPlacementKey>,
    last_passthrough: Option<bool>,
    fallback_monitor: Vec2,
    pacer: HudFramePacer,
    last_hud_paint: Option<Instant>,
    hud_paint_count: u64,
    last_stall_warn: Option<Instant>,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    last_win32_redraw: Option<Instant>,
}

impl Default for DeferredHudShared {
    fn default() -> Self {
        Self {
            hud_rx: None,
            latest_snap: HudSnapshot::default(),
            cfg: HudConfig::default(),
            ctrl: HudOverlayController::default(),
            last_placement: None,
            last_passthrough: None,
            fallback_monitor: Vec2::new(1920.0, 1080.0),
            pacer: HudFramePacer::default(),
            last_hud_paint: None,
            hud_paint_count: 0,
            last_stall_warn: None,
            last_win32_redraw: None,
        }
    }
}

pub struct ViewportHudState {
    rbr_probe: RbrWindowProbe,
    builder_last_placement: Option<HudPlacementKey>,
    shared: Arc<Mutex<DeferredHudShared>>,
    pub rbr_present: bool,
    pub hud_visible: bool,
}

impl Default for ViewportHudState {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ViewportHudState {
    pub fn new(hud_rx: Option<triple_buffer::Output<HudSnapshot>>) -> Self {
        Self {
            rbr_probe: RbrWindowProbe::default(),
            builder_last_placement: None,
            shared: Arc::new(Mutex::new(DeferredHudShared {
                hud_rx,
                ..Default::default()
            })),
            rbr_present: false,
            hud_visible: false,
        }
    }

    pub fn is_hud_overdue(&self, now: Instant, threshold: Duration) -> bool {
        if !self.hud_visible {
            return false;
        }
        let shared = self.shared.lock().expect("hud shared lock");
        match shared.last_hud_paint {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= threshold,
        }
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn next_hud_deadline(&self) -> Option<Instant> {
        if !self.hud_visible {
            return None;
        }
        let shared = self.shared.lock().expect("hud shared lock");
        shared.pacer.next_deadline
    }

    pub fn nudge_if_overdue(&self, ctx: &egui::Context, now: Instant) {
        if !self.hud_visible {
            return;
        }
        let (overdue, _try_win32) = {
            let mut shared = self.shared.lock().expect("hud shared lock");
            let overdue = match shared.last_hud_paint {
                None => true,
                Some(prev) => now.saturating_duration_since(prev) >= Duration::from_millis(30),
            };
            if !overdue {
                return;
            }
            let try_win32 = shared.last_win32_redraw.is_none_or(|prev| {
                now.saturating_duration_since(prev) >= Duration::from_millis(100)
            });
            if try_win32 {
                shared.last_win32_redraw = Some(now);
            }
            (true, try_win32)
        };
        if overdue {
            ctx.request_repaint_of(hud_viewport_id());
            #[cfg(target_os = "windows")]
            if _try_win32 {
                crate::win32_window::request_redraw_by_title("StagePulse HUD");
            }
        }
    }
}

pub fn hud_viewport_id() -> ViewportId {
    ViewportId::from_hash_of("stagepulse_hud_viewport")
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

    let fallback_monitor = ctx
        .input(|i| i.viewport().monitor_size)
        .unwrap_or(Vec2::new(1920.0, 1080.0));

    let should_show = {
        let mut shared = state.shared.lock().expect("hud shared lock");
        let (should_show, _) = shared.ctrl.update(cfg, state.rbr_present, now);
        state.hud_visible = should_show;
        if !should_show {
            shared.last_placement = None;
            shared.last_passthrough = None;
            shared.last_hud_paint = None;
            shared.last_stall_warn = None;
            shared.last_win32_redraw = None;
            shared.pacer.reset();
            state.builder_last_placement = None;
            return;
        }
        shared.cfg = cfg.clone();
        shared.latest_snap = *snap;
        shared.fallback_monitor = fallback_monitor;
        let overdue_elapsed = shared
            .last_hud_paint
            .map(|prev| now.saturating_duration_since(prev));
        if let Some(elapsed) = overdue_elapsed
            && elapsed >= Duration::from_millis(500)
        {
            let should_warn = shared
                .last_stall_warn
                .is_none_or(|w| now.saturating_duration_since(w) >= Duration::from_secs(2));
            if should_warn {
                shared.last_stall_warn = Some(now);
                tracing::info!(
                    stall_ms = elapsed.as_millis() as u64,
                    paints = shared.hud_paint_count,
                    "HUD deferred viewport stalled; requesting wakeup from root"
                );
            }
        }
        should_show
    };
    let _ = should_show;

    let size = hud_logical_size(cfg);
    let placement = HudPlacementKey::from_cfg(cfg);
    let builder_placement_changed = state.builder_last_placement != Some(placement);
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
    if builder_placement_changed {
        builder = builder.with_position(initial_pos);
    }
    state.builder_last_placement = Some(placement);

    let hud_id = hud_viewport_id();
    let shared = Arc::clone(&state.shared);

    // Use a deferred viewport so the HUD renders and presents independently of the main window,
    // avoiding dual-swapchain lockstep and allowing the unfocused main window to stay throttled.
    ctx.show_viewport_deferred(hud_id, builder, move |ui, _class| {
        let vp_ctx = ui.ctx().clone();
        let now = Instant::now();
        let (
            snap_copy,
            cfg_copy,
            opacity_mult,
            size,
            placement_changed,
            passthrough_changed,
            fallback_monitor,
            repaint_delay,
        ) = {
            let mut s = shared.lock().expect("hud shared lock");
            let prev_paint = s.last_hud_paint.replace(now);
            s.hud_paint_count = s.hud_paint_count.saturating_add(1);
            s.last_stall_warn = None;
            s.last_win32_redraw = None;
            if s.hud_paint_count == 1 {
                tracing::info!("HUD deferred viewport first paint");
            } else if let Some(prev) = prev_paint {
                let gap = now.saturating_duration_since(prev);
                if gap >= Duration::from_millis(500) {
                    tracing::info!(
                        gap_ms = gap.as_millis() as u64,
                        paints = s.hud_paint_count,
                        "HUD deferred viewport resumed after stall"
                    );
                }
            }
            let fallback_snap = s.latest_snap;
            let snap_copy = s.hud_rx.as_mut().map_or(fallback_snap, |rx| *rx.read());
            let cfg_copy = s.cfg.clone();
            let opacity_mult = s.ctrl.current_opacity(&cfg_copy, now);
            let size = hud_logical_size(&cfg_copy);
            let placement = HudPlacementKey::from_cfg(&cfg_copy);
            let placement_changed = s.last_placement != Some(placement);
            let passthrough_changed = s.last_passthrough != Some(cfg_copy.click_through_locked);
            let fallback_monitor = s.fallback_monitor;
            s.last_placement = Some(placement);
            s.last_passthrough = Some(cfg_copy.click_through_locked);
            let repaint_delay = s.pacer.next_60fps_delay(now);
            (
                snap_copy,
                cfg_copy,
                opacity_mult,
                size,
                placement_changed,
                passthrough_changed,
                fallback_monitor,
                repaint_delay,
            )
        };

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
        if !cfg_copy.click_through_locked && vp_ctx.input(|i| i.pointer.primary_down()) {
            vp_ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        draw_hud_with_opacity(ui, &snap_copy, &cfg_copy, opacity_mult);

        if repaint_delay.is_zero() {
            vp_ctx.request_repaint();
        } else {
            vp_ctx.request_repaint_after(repaint_delay);
        }
    });

    state.nudge_if_overdue(ctx, now);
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
