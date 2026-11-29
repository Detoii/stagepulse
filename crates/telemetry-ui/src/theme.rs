//! StagePulse design tokens: semantic motorsport-dark palette, `EM`-based layout metrics,
//! and a one-call [`apply_theme`] that restyles stock `egui` widgets globally.
//!
//! Pure `egui` — shared by the main `eframe` window and any host that renders from
//! `telemetry-ui` (Wayland layer-shell overlay, secondary viewports).

use egui::style::{Selection, WidgetVisuals, Widgets};
use egui::{Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals, vec2};

/// Semantic color tokens. Reference these instead of ad-hoc `Color32::from_rgb(..)` literals.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Root panel / app canvas.
    pub bg_base: Color32,
    /// Top header bar, windows, popups.
    pub bg_elevated: Color32,
    /// Section cards.
    pub bg_card: Color32,
    /// Text fields, drag values, plot & meter tracks.
    pub bg_input: Color32,
    /// Status pills, inactive buttons/toggles.
    pub bg_pill: Color32,
    /// Card outlines, dividers, meter borders.
    pub border_subtle: Color32,
    /// Focused/hovered controls.
    pub border_strong: Color32,
    /// Primary labels & values.
    pub text_primary: Color32,
    /// Slider labels, subtitles, body text.
    pub text_secondary: Color32,
    /// Weak/helper text, footnotes.
    pub text_muted: Color32,
    /// Brand cyan, active tab underline, L-VCM trace.
    pub accent: Color32,
    /// Primary button fill, active toggle fill, selection fill.
    pub accent_fill: Color32,
    /// R-VCM trace / secondary telemetry.
    pub accent_secondary: Color32,
    /// Connected / active pills, R2 trigger.
    pub ok: Color32,
    /// Standby, dirty Save Config CTA, slip warning.
    pub warn: Color32,
    /// Callout warning banner fill.
    pub warn_bg: Color32,
    /// Disconnected, REC badge, lockup / L2.
    pub danger: Color32,
    /// Diagnostics log entries.
    pub danger_text: Color32,
}

pub const PALETTE: Palette = Palette {
    bg_base: Color32::from_rgb(11, 14, 20),
    bg_elevated: Color32::from_rgb(15, 20, 29),
    bg_card: Color32::from_rgb(17, 23, 34),
    bg_input: Color32::from_rgb(9, 12, 18),
    bg_pill: Color32::from_rgb(22, 29, 43),
    border_subtle: Color32::from_rgb(35, 45, 64),
    border_strong: Color32::from_rgb(56, 72, 100),
    text_primary: Color32::from_rgb(226, 232, 240),
    text_secondary: Color32::from_rgb(180, 194, 212),
    text_muted: Color32::from_rgb(130, 146, 168),
    accent: Color32::from_rgb(56, 189, 248),
    accent_fill: Color32::from_rgb(14, 116, 144),
    accent_secondary: Color32::from_rgb(129, 140, 248),
    ok: Color32::from_rgb(34, 197, 94),
    warn: Color32::from_rgb(250, 204, 21),
    warn_bg: Color32::from_rgba_unmultiplied_const(245, 158, 11, 28),
    danger: Color32::from_rgb(239, 68, 68),
    danger_text: Color32::from_rgb(252, 165, 165),
};

/// `EM`-proportional spacing, padding, and radii so layout stays consistent everywhere.
#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub em: f32,
    pub pad_sm: i8,
    pub pad_md: i8,
    pub pad_lg: i8,
    pub gap_xs: f32,
    pub gap_sm: f32,
    pub gap_md: f32,
    pub gap_lg: f32,
    pub radius_sm: u8,
    pub radius_md: u8,
    pub radius_lg: u8,
    pub radius_pill: u8,
    pub control_h: f32,
}

pub const METRICS: Metrics = Metrics {
    em: 14.0,
    pad_sm: 6,
    pad_md: 10,
    pad_lg: 14,
    gap_xs: 4.0,
    gap_sm: 6.0,
    gap_md: 10.0,
    gap_lg: 14.0,
    radius_sm: 4,
    radius_md: 7,
    radius_lg: 10,
    radius_pill: 12,
    control_h: 26.0,
};

fn widget_visuals(fill: Color32, stroke: Color32, fg: Color32, expansion: f32) -> WidgetVisuals {
    WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0, stroke),
        corner_radius: CornerRadius::same(METRICS.radius_md),
        fg_stroke: Stroke::new(1.0, fg),
        expansion,
    }
}

/// The StagePulse motorsport-dark [`Visuals`].
pub fn visuals() -> Visuals {
    let p = PALETTE;
    let mut v = Visuals::dark();

    v.panel_fill = p.bg_base;
    v.window_fill = p.bg_elevated;
    v.window_stroke = Stroke::new(1.0, p.border_subtle);
    v.window_corner_radius = CornerRadius::same(METRICS.radius_lg);
    v.menu_corner_radius = CornerRadius::same(METRICS.radius_md);
    v.extreme_bg_color = p.bg_input;
    v.faint_bg_color = p.bg_card;
    v.code_bg_color = p.bg_input;
    v.text_edit_bg_color = Some(p.bg_input);
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.danger;
    v.weak_text_color = Some(p.text_muted);
    v.selection = Selection {
        bg_fill: p.accent_fill,
        stroke: Stroke::new(1.0, p.text_primary),
    };
    v.slider_trailing_fill = true;

    v.widgets = Widgets {
        // Labels, separators, frames: body text in `text_secondary`, dividers in `border_subtle`.
        noninteractive: widget_visuals(p.bg_card, p.border_subtle, p.text_secondary, 0.0),
        inactive: widget_visuals(p.bg_pill, p.border_subtle, p.text_primary, 0.0),
        hovered: widget_visuals(
            Color32::from_rgb(28, 37, 54),
            p.border_strong,
            Color32::WHITE,
            1.0,
        ),
        active: widget_visuals(p.accent_fill, p.accent, Color32::WHITE, 1.0),
        open: widget_visuals(p.bg_elevated, p.border_strong, p.text_primary, 0.0),
    };
    v
}

/// One-call global theme: visuals, spacing, and typography for every `egui` theme slot.
pub fn apply_theme(ctx: &egui::Context) {
    // Force dark so an OS light-mode preference cannot swap in stock light visuals.
    ctx.set_theme(egui::Theme::Dark);
    let visuals = visuals();
    ctx.all_styles_mut(|style| {
        style.visuals = visuals.clone();

        let m = METRICS;
        let s = &mut style.spacing;
        s.item_spacing = vec2(m.gap_md * 0.8, m.gap_sm);
        s.button_padding = vec2(m.pad_md as f32, m.gap_xs);
        s.window_margin = Margin::same(m.pad_lg);
        s.menu_margin = Margin::same(m.pad_sm);
        s.interact_size = vec2(40.0, m.control_h - 4.0);
        s.icon_width = m.em;
        s.icon_width_inner = m.em * 0.55;
        s.icon_spacing = m.gap_sm;
        s.slider_rail_height = 6.0;
        s.combo_height = 240.0;

        style.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(18.5, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(13.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(12.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into();
    });
}

/// Monospace font for live numeric readouts (tabular figures — no horizontal jitter).
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}
