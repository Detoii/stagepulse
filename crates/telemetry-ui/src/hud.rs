//! Pure `egui` implementation of the StagePulse Grip & Chassis HUD overlay.
//! Zero dependency on `eframe`, `winit`, or Wayland.

use crate::theme::PALETTE;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};
use serde::{Deserialize, Serialize};
use sim_telemetry::TelemetrySnapshot;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HudLayout {
    #[default]
    FourCornerChassis,
    HorizontalSlipStrip,
    TuningExpanded,
}

impl HudLayout {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::FourCornerChassis => "4-Corner Chassis",
            Self::HorizontalSlipStrip => "Horizontal Slip Strip",
            Self::TuningExpanded => "Tuning Expanded (Δ km/h)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HudAnchor {
    #[default]
    BottomCenter,
    BottomLeft,
    BottomRight,
    TopCenter,
    TopLeft,
    TopRight,
}

impl HudAnchor {
    pub const ALL: [Self; 6] = [
        Self::BottomCenter,
        Self::BottomLeft,
        Self::BottomRight,
        Self::TopCenter,
        Self::TopLeft,
        Self::TopRight,
    ];

    pub fn display_name(self) -> &'static str {
        match self {
            Self::BottomCenter => "Bottom Center (Dash)",
            Self::BottomLeft => "Bottom Left",
            Self::BottomRight => "Bottom Right",
            Self::TopCenter => "Top Center",
            Self::TopLeft => "Top Left",
            Self::TopRight => "Top Right",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorOption {
    /// Compositor output name persisted in config (e.g. `"DP-1"`).
    pub name: String,
    /// Human-readable dropdown label (e.g. `"DP-1 (2560×1440 @ 280 Hz · GBT MO27Q28GR)"`).
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HudConfig {
    pub enabled: bool,
    pub layout: HudLayout,
    pub anchor: HudAnchor,
    /// Target Wayland output name (e.g. `"DP-1"`). Empty = Auto (follow RBR / primary).
    pub target_monitor: String,
    pub margin_x: i32,
    pub margin_y: i32,
    pub scale: f32,
    pub opacity: f32,
    pub show_suspension_rails: bool,
    pub show_actuator_mirror: bool,
    pub show_numbers: bool,
    /// Click-through lock (always true on Wayland layer-shell; toggles passthrough on Win/X11).
    pub click_through_locked: bool,
    /// Automatically hide the floating HUD when no RBR game window is present.
    pub hide_when_no_rbr: bool,
    /// Blink the HUD briefly when it first opens or becomes active.
    pub blink_on_show: bool,
}

impl Default for HudConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            layout: HudLayout::FourCornerChassis,
            anchor: HudAnchor::BottomCenter,
            target_monitor: String::new(),
            margin_x: 0,
            margin_y: 18,
            scale: 1.0,
            opacity: 0.84,
            show_suspension_rails: true,
            show_actuator_mirror: true,
            show_numbers: true,
            click_through_locked: true,
            hide_when_no_rbr: true,
            blink_on_show: true,
        }
    }
}

const HUD_HIDE_DEBOUNCE: Duration = Duration::from_millis(400);
const HUD_BLINK_ON_MS: u64 = 200;
const HUD_BLINK_OFF_MS: u64 = 150;
const HUD_BLINK_COUNT: u64 = 3;
const HUD_BLINK_CYCLE_MS: u64 = HUD_BLINK_ON_MS + HUD_BLINK_OFF_MS;
const HUD_BLINK_TOTAL_MS: u64 = HUD_BLINK_COUNT * HUD_BLINK_CYCLE_MS;

/// Computes the opacity multiplier (`0.0` or `1.0`) for the startup/activation blink sequence:
/// three brief blinks (`200 ms` visible / `150 ms` hidden) followed by steady `1.0`.
pub fn hud_blink_opacity(elapsed: Duration) -> f32 {
    let ms = elapsed.as_millis() as u64;
    if ms >= HUD_BLINK_TOTAL_MS {
        return 1.0;
    }
    let phase_ms = ms % HUD_BLINK_CYCLE_MS;
    if phase_ms < HUD_BLINK_ON_MS { 1.0 } else { 0.0 }
}

/// Tracks effective HUD overlay visibility (auto-hiding when no RBR game window is present)
/// and drives the brief blink sequence whenever the HUD turns on or opens.
#[derive(Debug, Clone, Default)]
pub struct HudOverlayController {
    visible: bool,
    rbr_missing_since: Option<Instant>,
    blink_started_at: Option<Instant>,
}

impl HudOverlayController {
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Resets the blink timer to `now` if the HUD is currently visible and `blink_on_show` is enabled.
    /// Useful after async surface creation (e.g. Wayland `wgpu` setup) so all blinks are visible.
    pub fn restart_blink(&mut self, cfg: &HudConfig, now: Instant) {
        if self.visible && cfg.blink_on_show {
            self.blink_started_at = Some(now);
        }
    }

    /// Returns `(should_show_surface, opacity_multiplier)` for the current frame.
    pub fn update(
        &mut self,
        cfg: &HudConfig,
        rbr_window_present: bool,
        now: Instant,
    ) -> (bool, f32) {
        let want_visible = if !cfg.enabled {
            self.rbr_missing_since = None;
            false
        } else if !cfg.hide_when_no_rbr || rbr_window_present {
            self.rbr_missing_since = None;
            true
        } else if !self.visible {
            self.rbr_missing_since = None;
            false
        } else {
            let since = *self.rbr_missing_since.get_or_insert(now);
            now.saturating_duration_since(since) < HUD_HIDE_DEBOUNCE
        };

        if want_visible && !self.visible {
            self.visible = true;
            self.blink_started_at = cfg.blink_on_show.then_some(now);
        } else if !want_visible && self.visible {
            self.visible = false;
            self.blink_started_at = None;
        }

        (self.visible, self.current_opacity(cfg, now))
    }

    /// Reads the current opacity multiplier without mutating visibility state.
    pub fn current_opacity(&mut self, cfg: &HudConfig, now: Instant) -> f32 {
        if !self.visible {
            return 0.0;
        }
        if !cfg.blink_on_show {
            self.blink_started_at = None;
            return 1.0;
        }
        match self.blink_started_at {
            Some(start) => {
                let elapsed = now.saturating_duration_since(start);
                if elapsed.as_millis() as u64 >= HUD_BLINK_TOTAL_MS {
                    self.blink_started_at = None;
                    1.0
                } else {
                    hud_blink_opacity(elapsed)
                }
            }
            None => 1.0,
        }
    }
}

/// Compact `Copy` snapshot published via `triple_buffer` to the HUD overlay host.
#[derive(Debug, Clone, Copy, Default)]
pub struct HudSnapshot {
    pub telem: TelemetrySnapshot,
    pub l2_intensity: f32,
    pub r2_intensity: f32,
    pub left_vcm: f32,
    pub right_vcm: f32,
    pub l2_code: [u8; 12],
    pub r2_code: [u8; 12],
    pub time_s: f64,
}

impl HudSnapshot {
    pub fn set_trigger_labels(&mut self, l2: &str, r2: &str) {
        self.l2_code = pack_label(l2);
        self.r2_code = pack_label(r2);
    }

    pub fn l2_str(&self) -> &str {
        unpack_label(&self.l2_code)
    }

    pub fn r2_str(&self) -> &str {
        unpack_label(&self.r2_code)
    }
}

fn pack_label(s: &str) -> [u8; 12] {
    let mut out = [0u8; 12];
    let bytes = s.as_bytes();
    let n = bytes.len().min(12);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

fn unpack_label(buf: &[u8; 12]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(12);
    std::str::from_utf8(&buf[..end]).unwrap_or("OFF")
}

/// Logical base dimensions (in egui points before `cfg.scale`) for sizing Wayland/Win overlay surfaces.
pub fn hud_logical_size(cfg: &HudConfig) -> Vec2 {
    let base = match cfg.layout {
        HudLayout::FourCornerChassis => {
            let h = if cfg.show_actuator_mirror {
                164.0
            } else {
                132.0
            };
            Vec2::new(204.0, h)
        }
        HudLayout::HorizontalSlipStrip => Vec2::new(300.0, 50.0),
        HudLayout::TuningExpanded => {
            let h = if cfg.show_actuator_mirror {
                174.0
            } else {
                142.0
            };
            Vec2::new(348.0, h)
        }
    };
    base * cfg.scale.clamp(0.7, 2.0)
}

fn with_alpha(c: Color32, a: f32) -> Color32 {
    let alpha = ((c.a() as f32) * a.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

struct SlipPalette {
    bg: Color32,
    bar: Color32,
    text: Color32,
    flash: bool,
}

fn slip_palette(slip: f32) -> SlipPalette {
    let a = slip.abs();
    if a < 8.0 {
        SlipPalette {
            bg: Color32::from_rgba_unmultiplied(148, 163, 184, 52),
            bar: Color32::from_rgb(52, 211, 153),
            text: Color32::from_rgb(203, 213, 225),
            flash: false,
        }
    } else if slip < 0.0 {
        if a > 55.0 {
            SlipPalette {
                bg: Color32::from_rgba_unmultiplied(239, 68, 68, 72),
                bar: Color32::from_rgb(239, 68, 68),
                text: Color32::from_rgb(254, 202, 202),
                flash: true,
            }
        } else {
            SlipPalette {
                bg: Color32::from_rgba_unmultiplied(249, 115, 22, 62),
                bar: Color32::from_rgb(249, 115, 22),
                text: Color32::from_rgb(254, 215, 170),
                flash: false,
            }
        }
    } else if a > 55.0 {
        SlipPalette {
            bg: Color32::from_rgba_unmultiplied(56, 189, 248, 76),
            bar: Color32::from_rgb(56, 189, 248),
            text: Color32::from_rgb(224, 242, 254),
            flash: false,
        }
    } else {
        SlipPalette {
            bg: Color32::from_rgba_unmultiplied(234, 179, 8, 56),
            bar: Color32::from_rgb(250, 204, 21),
            text: Color32::from_rgb(254, 240, 138),
            flash: false,
        }
    }
}

fn surface_badge_colors(badge: &str) -> (Color32, Color32, Color32) {
    match badge {
        "AIRBORNE" => (
            Color32::from_rgba_unmultiplied(14, 165, 233, 45),
            Color32::from_rgba_unmultiplied(56, 189, 248, 120),
            Color32::from_rgb(125, 211, 252),
        ),
        "GRAVEL" | "DIRT" => (
            Color32::from_rgba_unmultiplied(245, 158, 11, 45),
            Color32::from_rgba_unmultiplied(251, 191, 36, 120),
            Color32::from_rgb(252, 211, 77),
        ),
        "SNOW" => (
            Color32::from_rgba_unmultiplied(226, 232, 240, 42),
            Color32::from_rgba_unmultiplied(226, 232, 240, 120),
            Color32::from_rgb(241, 245, 249),
        ),
        _ => (
            Color32::from_rgba_unmultiplied(255, 255, 255, 26),
            Color32::from_rgba_unmultiplied(255, 255, 255, 60),
            Color32::from_rgb(226, 232, 240),
        ),
    }
}

/// Paints the StagePulse HUD directly into a root `egui::Ui` (transparent background).
pub fn draw_hud(ui: &mut egui::Ui, snap: &HudSnapshot, cfg: &HudConfig) {
    draw_hud_with_opacity(ui, snap, cfg, 1.0);
}

/// Paints the StagePulse HUD into a root `egui::Ui` scaled by an external `opacity_mult` (`0.0..=1.0`),
/// used for the startup/activation blink sequence without mutating `cfg.opacity`.
pub fn draw_hud_with_opacity(
    ui: &mut egui::Ui,
    snap: &HudSnapshot,
    cfg: &HudConfig,
    opacity_mult: f32,
) {
    let mult = opacity_mult.clamp(0.0, 1.0);
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            if mult <= 0.001 {
                return;
            }
            if mult < 0.999 {
                ui.set_opacity(mult);
            }
            draw_hud_in_ui(ui, snap, cfg);
        });
}

/// Reusable painter also used inside the Main Control Panel's Live Telemetry preview.
pub fn draw_hud_in_ui(ui: &mut egui::Ui, snap: &HudSnapshot, cfg: &HudConfig) {
    let s = cfg.scale.clamp(0.7, 2.0);
    let size = hud_logical_size(cfg);
    let (rect, _resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    let p = ui.painter_at(rect);

    let alpha = cfg.opacity.clamp(0.25, 1.0);
    let bg = Color32::from_rgba_unmultiplied(11, 14, 20, (alpha * 230.0) as u8);
    let border = Color32::from_rgba_unmultiplied(255, 255, 255, 34);
    p.rect(
        rect,
        CornerRadius::same((11.0 * s) as u8),
        bg,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );

    let pulse_on = ((snap.time_s * 5.2).sin() * 0.5 + 0.5) as f32;

    match cfg.layout {
        HudLayout::FourCornerChassis => draw_chassis_hud(&p, rect, snap, cfg, s, pulse_on),
        HudLayout::HorizontalSlipStrip => draw_strip_hud(&p, rect, snap, cfg, s, pulse_on),
        HudLayout::TuningExpanded => draw_expanded_hud(&p, rect, snap, cfg, s, pulse_on),
    }
}

fn draw_surface_badge(p: &egui::Painter, right_top: Pos2, badge: &str, s: f32) {
    let (bg, bd, fg) = surface_badge_colors(badge);
    let w = (badge.len() as f32 * 5.6 + 10.0) * s;
    let h = 15.0 * s;
    let r = Rect::from_min_size(Pos2::new(right_top.x - w, right_top.y), Vec2::new(w, h));
    p.rect(
        r,
        CornerRadius::same((4.0 * s) as u8),
        bg,
        Stroke::new(1.0, bd),
        StrokeKind::Inside,
    );
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        badge,
        FontId::monospace(9.5 * s),
        fg,
    );
}

fn draw_susp_rail(
    p: &egui::Painter,
    rect: Rect,
    deflection: f32,
    impact: f32,
    airborne: bool,
    s: f32,
) {
    let bg = Color32::from_rgba_unmultiplied(255, 255, 255, 24);
    let stroke = if airborne {
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(125, 211, 252, 180))
    } else {
        Stroke::NONE
    };
    p.rect(
        rect,
        CornerRadius::same((3.0 * s) as u8),
        bg,
        stroke,
        StrokeKind::Inside,
    );

    if !airborne {
        let h = rect.height() * deflection.clamp(0.0, 1.0);
        let fill_rect = Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - h),
            Pos2::new(rect.right(), rect.bottom()),
        );
        let col = if impact > 0.55 {
            Color32::from_rgb(251, 191, 36)
        } else {
            Color32::from_rgb(148, 163, 184)
        };
        p.rect_filled(fill_rect, CornerRadius::same((3.0 * s) as u8), col);
    }
}

fn draw_tire_pod(
    p: &egui::Painter,
    origin: Pos2,
    label: &str,
    slip: f32,
    understeer_scrub: f32,
    susp: f32,
    impact: f32,
    airborne: bool,
    is_left: bool,
    cfg: &HudConfig,
    s: f32,
    pulse_on: f32,
) {
    let pod_w = 50.0 * s;
    let pod_h = 44.0 * s;
    let rail_w = 6.0 * s;
    let gap = 4.0 * s;

    let (rail_rect, pod_rect) = if cfg.show_suspension_rails {
        if is_left {
            (
                Some(Rect::from_min_size(origin, Vec2::new(rail_w, pod_h))),
                Rect::from_min_size(
                    Pos2::new(origin.x + rail_w + gap, origin.y),
                    Vec2::new(pod_w, pod_h),
                ),
            )
        } else {
            (
                Some(Rect::from_min_size(
                    Pos2::new(origin.x + pod_w + gap, origin.y),
                    Vec2::new(rail_w, pod_h),
                )),
                Rect::from_min_size(origin, Vec2::new(pod_w, pod_h)),
            )
        }
    } else {
        (None, Rect::from_min_size(origin, Vec2::new(pod_w, pod_h)))
    };

    if let Some(rr) = rail_rect {
        draw_susp_rail(p, rr, susp, impact, airborne, s);
    }

    let pal = slip_palette(slip);
    let us_active = !airborne && understeer_scrub > 0.20;
    let border_col = if pal.flash {
        with_alpha(Color32::from_rgb(248, 113, 113), 0.55 + 0.45 * pulse_on)
    } else if us_active {
        with_alpha(
            Color32::from_rgb(251, 146, 60),
            (0.45 + 0.55 * understeer_scrub).clamp(0.0, 1.0),
        )
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 40)
    };
    let border_w = if pal.flash || us_active { 1.6 } else { 1.0 };

    let pod_bg = if us_active && slip.abs() < 12.0 {
        Color32::from_rgba_unmultiplied(
            249,
            115,
            22,
            (38.0 + 48.0 * understeer_scrub).clamp(38.0, 86.0) as u8,
        )
    } else {
        pal.bg
    };

    p.rect(
        pod_rect,
        CornerRadius::same((6.0 * s) as u8),
        pod_bg,
        Stroke::new(border_w, border_col),
        StrokeKind::Inside,
    );

    // Center zero hairline
    let mid_y = pod_rect.center().y;
    p.line_segment(
        [
            Pos2::new(pod_rect.left() + 2.0, mid_y),
            Pos2::new(pod_rect.right() - 2.0, mid_y),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 36)),
    );

    // Bi-directional slip fill (up = spin, down = lockup)
    let mag = (slip.abs() / 100.0).clamp(0.0, 1.0);
    let half_h = (pod_rect.height() * 0.5 - 2.0 * s).max(1.0);
    let bar_rect = if slip > 7.0 {
        Rect::from_min_max(
            Pos2::new(pod_rect.left() + 2.5 * s, mid_y - half_h * mag),
            Pos2::new(pod_rect.right() - 2.5 * s, mid_y),
        )
    } else if slip < -7.0 {
        Rect::from_min_max(
            Pos2::new(pod_rect.left() + 2.5 * s, mid_y),
            Pos2::new(pod_rect.right() - 2.5 * s, mid_y + half_h * mag),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(pod_rect.left() + 3.0 * s, mid_y - 1.5 * s),
            Pos2::new(pod_rect.right() - 3.0 * s, mid_y + 1.5 * s),
        )
    };
    p.rect_filled(
        bar_rect,
        CornerRadius::same((2.0 * s) as u8),
        with_alpha(pal.bar, 0.85),
    );

    // Corner label & signed slip %
    p.text(
        Pos2::new(pod_rect.center().x, pod_rect.top() + 9.0 * s),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(9.5 * s),
        Color32::from_rgba_unmultiplied(255, 255, 255, 200),
    );
    if cfg.show_numbers {
        let num = format!("{:+.0}%", slip);
        p.text(
            Pos2::new(pod_rect.center().x, pod_rect.bottom() - 9.5 * s),
            Align2::CENTER_CENTER,
            num,
            FontId::monospace(10.0 * s),
            pal.text,
        );
    }
}

fn draw_actuator_mirror(p: &egui::Painter, rect: Rect, snap: &HudSnapshot, s: f32) {
    p.line_segment(
        [
            Pos2::new(rect.left(), rect.top()),
            Pos2::new(rect.right(), rect.top()),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28)),
    );

    let items = [
        ("L2", snap.l2_intensity, Color32::from_rgb(248, 113, 113)),
        ("L-VCM", snap.left_vcm, PALETTE.accent),
        ("R-VCM", snap.right_vcm, PALETTE.accent_secondary),
        ("R2", snap.r2_intensity, Color32::from_rgb(74, 222, 128)),
    ];
    let gap = 6.0 * s;
    let col_w = (rect.width() - gap * 3.0) / 4.0;
    for (idx, (lbl, val, col)) in items.iter().enumerate() {
        let x = rect.left() + idx as f32 * (col_w + gap);
        p.text(
            Pos2::new(x, rect.top() + 5.0 * s),
            Align2::LEFT_TOP,
            *lbl,
            FontId::monospace(8.5 * s),
            Color32::from_rgba_unmultiplied(255, 255, 255, 165),
        );
        let bar_bg = Rect::from_min_size(
            Pos2::new(x, rect.bottom() - 7.0 * s),
            Vec2::new(col_w, 5.5 * s),
        );
        p.rect_filled(
            bar_bg,
            CornerRadius::same((3.0 * s) as u8),
            Color32::from_rgba_unmultiplied(255, 255, 255, 28),
        );
        let fw = col_w * val.clamp(0.0, 1.0);
        if fw > 0.5 {
            p.rect_filled(
                Rect::from_min_size(bar_bg.min, Vec2::new(fw, bar_bg.height())),
                CornerRadius::same((3.0 * s) as u8),
                *col,
            );
        }
    }
}

fn draw_balance_pill(p: &egui::Painter, center: Pos2, telem: &TelemetrySnapshot, s: f32) {
    let (label, bg, bd, fg) = if telem.front_understeer > 0.25 {
        (
            "PUSH",
            Color32::from_rgba_unmultiplied(249, 115, 22, 180),
            Color32::from_rgb(251, 146, 60),
            Color32::from_rgb(255, 247, 237),
        )
    } else if telem.rear_oversteer > 0.30 {
        (
            "SLIDE",
            Color32::from_rgba_unmultiplied(14, 165, 233, 170),
            PALETTE.accent,
            Color32::from_rgb(240, 249, 255),
        )
    } else {
        return;
    };
    let w = (label.len() as f32 * 5.2 + 8.0) * s;
    let h = 13.0 * s;
    let r = Rect::from_center_size(center, Vec2::new(w, h));
    p.rect(
        r,
        CornerRadius::same((3.5 * s) as u8),
        bg,
        Stroke::new(1.0, bd),
        StrokeKind::Inside,
    );
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::monospace(8.5 * s),
        fg,
    );
}

fn draw_chassis_hud(
    p: &egui::Painter,
    rect: Rect,
    snap: &HudSnapshot,
    cfg: &HudConfig,
    s: f32,
    pulse_on: f32,
) {
    let pad = 10.0 * s;
    p.text(
        Pos2::new(rect.left() + pad, rect.top() + 8.0 * s),
        Align2::LEFT_TOP,
        "GRIP & CHASSIS",
        FontId::proportional(9.0 * s),
        Color32::from_rgba_unmultiplied(255, 255, 255, 130),
    );
    draw_surface_badge(
        p,
        Pos2::new(rect.right() - pad, rect.top() + 6.5 * s),
        snap.telem.hud_surface_badge(),
        s,
    );

    let grid_top = rect.top() + 27.0 * s;
    let cx = rect.center().x;
    let spine_top = grid_top + 6.0 * s;
    let spine_bot = grid_top + 92.0 * s;
    p.line_segment(
        [Pos2::new(cx, spine_top), Pos2::new(cx, spine_bot)],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 36)),
    );
    p.line_segment(
        [
            Pos2::new(rect.left() + 34.0 * s, grid_top + 48.0 * s),
            Pos2::new(rect.right() - 34.0 * s, grid_top + 48.0 * s),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 24)),
    );

    let unit_w = if cfg.show_suspension_rails {
        60.0 * s
    } else {
        50.0 * s
    };
    let lx = cx - 14.0 * s - unit_w;
    let rx = cx + 14.0 * s;
    let row2_y = grid_top + 52.0 * s;

    let t = &snap.telem;
    let us_w = t.front_understeer_corner_weights();
    let corners = [
        ("FL", Pos2::new(lx, grid_top), 0, true),
        ("FR", Pos2::new(rx, grid_top), 1, false),
        ("RL", Pos2::new(lx, row2_y), 2, true),
        ("RR", Pos2::new(rx, row2_y), 3, false),
    ];
    for (lbl, pos, i, is_left) in corners {
        let us = if i < 2 {
            t.front_understeer * us_w[i]
        } else {
            0.0
        };
        draw_tire_pod(
            p,
            pos,
            lbl,
            t.slip_pct[i],
            us,
            t.susp_deflection_norm[i],
            t.impact_intensity[i],
            t.wheel_airborne[i],
            is_left,
            cfg,
            s,
            pulse_on,
        );
    }
    draw_balance_pill(p, Pos2::new(cx, grid_top + 48.0 * s), t, s);

    if cfg.show_actuator_mirror {
        let strip = Rect::from_min_max(
            Pos2::new(rect.left() + pad, rect.bottom() - 28.0 * s),
            Pos2::new(rect.right() - pad, rect.bottom() - 7.0 * s),
        );
        draw_actuator_mirror(p, strip, snap, s);
    }
}

fn draw_strip_hud(
    p: &egui::Painter,
    rect: Rect,
    snap: &HudSnapshot,
    cfg: &HudConfig,
    s: f32,
    pulse_on: f32,
) {
    let t = &snap.telem;
    let pad = 8.0 * s;
    let item_h = rect.height() - 14.0 * s;
    let y = rect.top() + 7.0 * s;
    let badge = t.hud_surface_badge();
    let badge_w = 56.0 * s;
    let cell_w = (rect.width() - pad * 2.0 - badge_w - 20.0 * s) / 4.0;

    let positions = [
        (0, "FL", rect.left() + pad),
        (1, "FR", rect.left() + pad + cell_w + 4.0 * s),
        (2, "RL", rect.right() - pad - cell_w * 2.0 - 4.0 * s),
        (3, "RR", rect.right() - pad - cell_w),
    ];

    for (i, lbl, x) in positions {
        let pal = slip_palette(t.slip_pct[i]);
        let r = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cell_w, item_h));
        let bcol = if pal.flash {
            with_alpha(Color32::from_rgb(248, 113, 113), 0.55 + 0.45 * pulse_on)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 38)
        };
        p.rect(
            r,
            CornerRadius::same((5.0 * s) as u8),
            pal.bg,
            Stroke::new(1.0, bcol),
            StrokeKind::Inside,
        );
        p.text(
            Pos2::new(r.left() + 4.0 * s, r.top() + 4.0 * s),
            Align2::LEFT_TOP,
            lbl,
            FontId::monospace(9.0 * s),
            Color32::from_rgba_unmultiplied(255, 255, 255, 185),
        );
        if cfg.show_numbers {
            p.text(
                Pos2::new(r.right() - 4.0 * s, r.top() + 4.0 * s),
                Align2::RIGHT_TOP,
                format!("{:+.0}", t.slip_pct[i]),
                FontId::monospace(9.5 * s),
                pal.text,
            );
        }
        let bar_bg = Rect::from_min_size(
            Pos2::new(r.left() + 4.0 * s, r.bottom() - 8.0 * s),
            Vec2::new(r.width() - 8.0 * s, 4.5 * s),
        );
        p.rect_filled(
            bar_bg,
            CornerRadius::same((2.0 * s) as u8),
            Color32::from_rgba_unmultiplied(0, 0, 0, 110),
        );
        let fill = bar_bg.width() * (t.slip_pct[i].abs() / 100.0).clamp(0.0, 1.0);
        if fill > 0.5 {
            p.rect_filled(
                Rect::from_min_size(bar_bg.min, Vec2::new(fill, bar_bg.height())),
                CornerRadius::same((2.0 * s) as u8),
                pal.bar,
            );
        }
    }

    // Center surface badge
    let (bg, bd, fg) = surface_badge_colors(badge);
    let br = Rect::from_center_size(rect.center(), Vec2::new(badge_w - 4.0 * s, 18.0 * s));
    p.rect(
        br,
        CornerRadius::same((4.0 * s) as u8),
        bg,
        Stroke::new(1.0, bd),
        StrokeKind::Inside,
    );
    p.text(
        br.center(),
        Align2::CENTER_CENTER,
        badge,
        FontId::monospace(9.0 * s),
        fg,
    );
}

fn draw_expanded_hud(
    p: &egui::Painter,
    rect: Rect,
    snap: &HudSnapshot,
    cfg: &HudConfig,
    s: f32,
    pulse_on: f32,
) {
    let pad = 10.0 * s;
    p.text(
        Pos2::new(rect.left() + pad, rect.top() + 8.0 * s),
        Align2::LEFT_TOP,
        "TUNING HUD · WHEEL Δ SPEED",
        FontId::proportional(9.0 * s),
        Color32::from_rgba_unmultiplied(255, 255, 255, 140),
    );
    draw_surface_badge(
        p,
        Pos2::new(rect.right() - pad, rect.top() + 6.5 * s),
        snap.telem.hud_surface_badge(),
        s,
    );

    let grid_top = rect.top() + 28.0 * s;
    let unit_w = if cfg.show_suspension_rails {
        60.0 * s
    } else {
        50.0 * s
    };
    let lx = rect.left() + pad;
    let rx = lx + unit_w + 8.0 * s;
    let row2_y = grid_top + 50.0 * s;

    let t = &snap.telem;
    let us_w = t.front_understeer_corner_weights();
    for (lbl, pos, i, is_left) in [
        ("FL", Pos2::new(lx, grid_top), 0, true),
        ("FR", Pos2::new(rx, grid_top), 1, false),
        ("RL", Pos2::new(lx, row2_y), 2, true),
        ("RR", Pos2::new(rx, row2_y), 3, false),
    ] {
        let us = if i < 2 {
            t.front_understeer * us_w[i]
        } else {
            0.0
        };
        draw_tire_pod(
            p,
            pos,
            lbl,
            t.slip_pct[i],
            us,
            t.susp_deflection_norm[i],
            t.impact_intensity[i],
            t.wheel_airborne[i],
            is_left,
            cfg,
            s,
            pulse_on,
        );
    }
    draw_balance_pill(
        p,
        Pos2::new(lx + unit_w + 4.0 * s, grid_top + 47.0 * s),
        t,
        s,
    );

    // Right column: Wheel delta km/h bars + L2/R2 active mode readouts
    let div_x = rx + unit_w + 10.0 * s;
    p.line_segment(
        [
            Pos2::new(div_x, grid_top),
            Pos2::new(div_x, grid_top + 96.0 * s),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28)),
    );

    let col_x = div_x + 9.0 * s;
    let col_r = rect.right() - pad;
    let labels = ["FL", "FR", "RL", "RR"];
    for i in 0..4 {
        let y = grid_top + i as f32 * 19.0 * s;
        let pal = slip_palette(t.slip_pct[i]);
        p.text(
            Pos2::new(col_x, y + 6.0 * s),
            Align2::LEFT_CENTER,
            labels[i],
            FontId::monospace(9.5 * s),
            Color32::from_rgba_unmultiplied(255, 255, 255, 175),
        );
        let bar_l = col_x + 22.0 * s;
        let bar_r = col_r - 58.0 * s;
        if bar_r > bar_l + 10.0 {
            let b =
                Rect::from_min_max(Pos2::new(bar_l, y + 3.5 * s), Pos2::new(bar_r, y + 9.0 * s));
            p.rect_filled(
                b,
                CornerRadius::same((2.0 * s) as u8),
                Color32::from_rgba_unmultiplied(255, 255, 255, 26),
            );
            let fw = b.width() * (t.slip_pct[i].abs() / 100.0).clamp(0.0, 1.0);
            if fw > 0.5 {
                p.rect_filled(
                    Rect::from_min_size(b.min, Vec2::new(fw, b.height())),
                    CornerRadius::same((2.0 * s) as u8),
                    pal.bar,
                );
            }
        }
        p.text(
            Pos2::new(col_r, y + 6.0 * s),
            Align2::RIGHT_CENTER,
            format!("{:+.0} km/h", t.wheel_delta_kmh[i]),
            FontId::monospace(9.5 * s),
            pal.text,
        );
    }

    // Active trigger mode labels
    let trig_y = grid_top + 82.0 * s;
    p.text(
        Pos2::new(col_x, trig_y),
        Align2::LEFT_TOP,
        format!("L2: {}", snap.l2_str()),
        FontId::monospace(9.0 * s),
        Color32::from_rgb(252, 165, 165),
    );
    p.text(
        Pos2::new(col_r, trig_y),
        Align2::RIGHT_TOP,
        format!("R2: {}", snap.r2_str()),
        FontId::monospace(9.0 * s),
        Color32::from_rgb(134, 239, 172),
    );

    if cfg.show_actuator_mirror {
        let strip = Rect::from_min_max(
            Pos2::new(rect.left() + pad, rect.bottom() - 28.0 * s),
            Pos2::new(rect.right() - pad, rect.bottom() - 7.0 * s),
        );
        draw_actuator_mirror(p, strip, snap, s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blink_opacity_pulses_three_times_then_holds_steady() {
        assert_eq!(hud_blink_opacity(Duration::from_millis(0)), 1.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(199)), 1.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(200)), 0.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(349)), 0.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(350)), 1.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(550)), 0.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(700)), 1.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(900)), 0.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(1049)), 0.0);
        assert_eq!(hud_blink_opacity(Duration::from_millis(1050)), 1.0);
        assert_eq!(hud_blink_opacity(Duration::from_secs(60)), 1.0);
    }

    #[test]
    fn controller_hides_without_rbr_and_blinks_on_appearance() {
        let t0 = Instant::now();
        let cfg = HudConfig {
            enabled: true,
            ..Default::default()
        };
        let mut ctrl = HudOverlayController::default();

        // App opens with HUD enabled, but no RBR window present -> stays hidden
        assert_eq!(ctrl.update(&cfg, false, t0), (false, 0.0));
        assert!(!ctrl.is_visible());

        // RBR window appears -> becomes visible and begins blink sequence
        let t1 = t0 + Duration::from_secs(2);
        assert_eq!(ctrl.update(&cfg, true, t1), (true, 1.0));
        assert_eq!(
            ctrl.update(&cfg, true, t1 + Duration::from_millis(210)),
            (true, 0.0)
        );
        assert_eq!(
            ctrl.update(&cfg, true, t1 + Duration::from_millis(360)),
            (true, 1.0)
        );
        assert_eq!(
            ctrl.update(&cfg, true, t1 + Duration::from_millis(1100)),
            (true, 1.0)
        );

        // Brief RBR flicker (< 400 ms) does not hide or re-trigger blink
        let t2 = t1 + Duration::from_secs(5);
        assert_eq!(ctrl.update(&cfg, false, t2), (true, 1.0));
        assert_eq!(
            ctrl.update(&cfg, false, t2 + Duration::from_millis(200)),
            (true, 1.0)
        );
        assert_eq!(
            ctrl.update(&cfg, true, t2 + Duration::from_millis(250)),
            (true, 1.0)
        );

        // RBR closes permanently (>= 400 ms) -> HUD hides itself
        let t3 = t2 + Duration::from_secs(1);
        assert_eq!(ctrl.update(&cfg, false, t3), (true, 1.0));
        assert_eq!(
            ctrl.update(&cfg, false, t3 + Duration::from_millis(400)),
            (false, 0.0)
        );
        assert!(!ctrl.is_visible());
    }

    #[test]
    fn controller_hides_immediately_when_disabled_and_respects_flags() {
        let t0 = Instant::now();
        let mut cfg = HudConfig {
            enabled: true,
            blink_on_show: false,
            hide_when_no_rbr: false,
            ..Default::default()
        };
        let mut ctrl = HudOverlayController::default();

        // hide_when_no_rbr=false keeps it visible without blink when blink_on_show=false
        assert_eq!(ctrl.update(&cfg, false, t0), (true, 1.0));
        assert_eq!(
            ctrl.update(&cfg, false, t0 + Duration::from_millis(220)),
            (true, 1.0)
        );

        // Disabling HUD hides immediately without waiting for debounce
        cfg.enabled = false;
        assert_eq!(
            ctrl.update(&cfg, true, t0 + Duration::from_millis(230)),
            (false, 0.0)
        );

        // Re-enabling with blink_on_show=true triggers blink again
        cfg.enabled = true;
        cfg.blink_on_show = true;
        let t1 = t0 + Duration::from_millis(300);
        assert_eq!(ctrl.update(&cfg, true, t1), (true, 1.0));
        assert_eq!(
            ctrl.update(&cfg, true, t1 + Duration::from_millis(210)),
            (true, 0.0)
        );
    }
}
