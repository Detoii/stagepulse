//! Reusable StagePulse widgets exposed as an [`egui::Ui`] extension trait.
//!
//! Every widget returns a standard [`egui::Response`] / [`egui::InnerResponse`] so it composes
//! with stock `egui` and `egui_plot`.

use crate::theme::{METRICS, PALETTE, semibold, ui_size};
use egui::{
    Color32, CornerRadius, Frame, InnerResponse, Margin, Rect, Response, RichText, Role, Sense,
    Stroke, StrokeKind, TextStyle, Ui, WidgetInfo, pos2, vec2,
};

/// Visual intent of a [`UiExt::styled_button`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    /// Filled accent — the main action of a card.
    Primary,
    /// Stock pill — standard actions.
    Secondary,
    /// Filled yellow with dark text — attention CTA (e.g. dirty `Save Config *`).
    Warning,
    /// Red tint — stop / cancel actions.
    Danger,
    /// Frameless until hovered.
    Ghost,
}

/// Severity of a [`UiExt::callout`] banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalloutKind {
    Info,
    Warning,
    Danger,
}

pub trait UiExt {
    // Typography & spacing
    fn section_title(&mut self, text: &str) -> Response;
    fn subsection_title(&mut self, text: &str) -> Response;
    fn muted_label(&mut self, text: &str) -> Response;
    fn space_group(&mut self);
    fn space_section(&mut self);

    // Containers
    fn card<R>(&mut self, title: &str, add_contents: impl FnOnce(&mut Ui) -> R)
    -> InnerResponse<R>;
    fn card_plain<R>(&mut self, add_contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R>;
    fn callout(&mut self, kind: CalloutKind, text: &str);

    // Styled buttons
    fn styled_button(&mut self, text: &str, variant: ButtonVariant) -> Response;

    // Navigation & status
    fn tab_button(&mut self, selected: bool, label: &str) -> Response;
    fn status_pill(&mut self, text: &str, dot_color: Color32);

    // Custom motorsport / settings controls
    fn toggle_switch(&mut self, on: &mut bool, label: &str) -> Response;
    fn meter_bar(&mut self, frac: f32, fill: Color32);
    fn wide_slider<Num: egui::emath::Numeric>(
        &mut self,
        label: &str,
        value: &mut Num,
        range: std::ops::RangeInclusive<Num>,
        suffix: &str,
    ) -> bool;
}

fn card_frame() -> Frame {
    Frame::NONE
        .fill(PALETTE.bg_card)
        .stroke(Stroke::new(1.0, PALETTE.border_subtle))
        .corner_radius(CornerRadius::same(METRICS.radius_lg))
        .inner_margin(Margin::same(METRICS.pad_lg))
}

impl UiExt for Ui {
    fn section_title(&mut self, text: &str) -> Response {
        self.label(
            RichText::new(text)
                .font(semibold(METRICS.em + 1.0))
                .color(PALETTE.text_primary),
        )
    }

    fn subsection_title(&mut self, text: &str) -> Response {
        self.add_space(METRICS.gap_xs);
        self.label(
            RichText::new(text)
                .font(semibold(12.0))
                .extra_letter_spacing(0.25)
                .color(PALETTE.accent.lerp_to_gamma(PALETTE.text_secondary, 0.55)),
        )
    }

    fn muted_label(&mut self, text: &str) -> Response {
        self.label(RichText::new(text).small().color(PALETTE.text_muted))
    }

    fn space_group(&mut self) {
        self.add_space(METRICS.gap_sm);
    }

    fn space_section(&mut self) {
        self.add_space(METRICS.gap_lg);
    }

    fn card<R>(
        &mut self,
        title: &str,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> InnerResponse<R> {
        card_frame().show(self, |ui| {
            ui.set_min_width(ui.available_width());
            ui.section_title(title);
            ui.add_space(METRICS.gap_sm);
            add_contents(ui)
        })
    }

    fn card_plain<R>(&mut self, add_contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
        card_frame().show(self, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui)
        })
    }

    fn callout(&mut self, kind: CalloutKind, text: &str) {
        let (fill, stroke, text_color) = match kind {
            CalloutKind::Info => (
                Color32::from_rgba_unmultiplied(56, 189, 248, 24),
                Color32::from_rgba_unmultiplied(56, 189, 248, 140),
                Color32::from_rgb(186, 230, 253),
            ),
            CalloutKind::Warning => (
                PALETTE.warn_bg,
                Color32::from_rgb(245, 158, 11),
                Color32::from_rgb(253, 224, 71),
            ),
            CalloutKind::Danger => (
                Color32::from_rgba_unmultiplied(239, 68, 68, 28),
                PALETTE.danger,
                PALETTE.danger_text,
            ),
        };
        Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(METRICS.radius_md))
            .inner_margin(Margin::same(METRICS.pad_md))
            .show(self, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new(text).color(text_color));
            });
    }

    fn styled_button(&mut self, text: &str, variant: ButtonVariant) -> Response {
        let rich = RichText::new(text);
        let button = match variant {
            ButtonVariant::Primary => {
                egui::Button::new(rich.font(semibold(13.0)).color(Color32::WHITE))
                    .fill(PALETTE.accent_fill)
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(56, 189, 248, 110),
                    ))
            }
            ButtonVariant::Secondary => egui::Button::new(rich.color(PALETTE.text_primary))
                .fill(PALETTE.bg_pill)
                .stroke(Stroke::new(1.0, PALETTE.border_subtle)),
            ButtonVariant::Warning => egui::Button::new(
                rich.font(semibold(13.0))
                    .color(Color32::from_rgb(15, 23, 42)),
            )
            .fill(PALETTE.warn)
            .stroke(Stroke::new(1.0, Color32::from_rgb(253, 224, 71))),
            ButtonVariant::Danger => {
                egui::Button::new(rich.font(semibold(13.0)).color(PALETTE.danger_text))
                    .fill(Color32::from_rgba_unmultiplied(239, 68, 68, 44))
                    .stroke(Stroke::new(1.0, PALETTE.danger))
            }
            ButtonVariant::Ghost => {
                egui::Button::new(rich.color(PALETTE.text_secondary)).frame_when_inactive(false)
            }
        };
        self.add(
            button
                .corner_radius(CornerRadius::same(METRICS.radius_md))
                .min_size(vec2(0.0, METRICS.control_h)),
        )
    }

    fn tab_button(&mut self, selected: bool, label: &str) -> Response {
        let font = TextStyle::Button.resolve(self.style());
        let galley = self
            .painter()
            .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
        let pad = vec2(METRICS.pad_md as f32 + 2.0, 8.0);
        let (rect, response) = self.allocate_exact_size(galley.size() + 2.0 * pad, Sense::click());
        response
            .widget_info(|| WidgetInfo::selected(Role::Tab, self.is_enabled(), selected, label));

        if self.is_rect_visible(rect) {
            let t = self.ctx().animate_bool_responsive(response.id, selected);
            let painter = self.painter();
            if response.hovered() && !selected {
                painter.rect_filled(
                    rect.shrink2(vec2(0.0, 3.0)),
                    CornerRadius::same(METRICS.radius_sm),
                    PALETTE.bg_pill,
                );
            }
            let text_color = if selected {
                PALETTE.text_primary
            } else if response.hovered() {
                PALETTE.text_secondary
            } else {
                PALETTE.text_muted
            };
            painter.galley(rect.center() - galley.size() * 0.5, galley, text_color);
            if t > 0.0 {
                let half_w = (rect.width() * 0.5 - 4.0) * t;
                let underline = Rect::from_min_max(
                    pos2(rect.center().x - half_w, rect.bottom() - 2.0),
                    pos2(rect.center().x + half_w, rect.bottom()),
                );
                painter.rect_filled(underline, CornerRadius::same(1), PALETTE.accent);
            }
        }
        response
    }

    fn status_pill(&mut self, text: &str, dot_color: Color32) {
        Frame::NONE
            .fill(PALETTE.bg_pill)
            .stroke(Stroke::new(1.0, PALETTE.border_subtle))
            .corner_radius(CornerRadius::same(METRICS.radius_pill))
            .inner_margin(Margin::symmetric(8, 3))
            .show(self, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::empty());
                    ui.painter().circle_filled(r.center(), 4.0, dot_color);
                    ui.label(
                        RichText::new(text)
                            .size(ui_size(12.0))
                            .color(PALETTE.text_primary),
                    );
                });
            });
    }

    fn toggle_switch(&mut self, on: &mut bool, label: &str) -> Response {
        let track = vec2(34.0, 18.0);
        let gap = METRICS.gap_sm + 2.0;
        let font = TextStyle::Body.resolve(self.style());
        let wrap_w = (self.available_width() - track.x - gap).max(60.0);
        let galley = self
            .painter()
            .layout(label.to_owned(), font, Color32::PLACEHOLDER, wrap_w);
        let size = vec2(
            track.x + gap + galley.size().x,
            track.y.max(galley.size().y) + 2.0,
        );
        let (rect, mut response) = self.allocate_exact_size(size, Sense::click());
        if response.clicked() {
            *on = !*on;
            response.mark_changed();
        }
        response
            .widget_info(|| WidgetInfo::selected(Role::CheckBox, self.is_enabled(), *on, label));

        if self.is_rect_visible(rect) {
            let t = self.ctx().animate_bool_responsive(response.id, *on);
            let hovered = response.hovered();
            // Center the track on single-line labels, align with the first line when wrapped.
            let track_top = if galley.size().y <= track.y + 6.0 {
                rect.center().y - track.y * 0.5
            } else {
                rect.top() + 1.0
            };
            let track_rect = Rect::from_min_size(pos2(rect.left(), track_top), track);
            let painter = self.painter();

            let fill = PALETTE.bg_pill.lerp_to_gamma(PALETTE.accent_fill, t);
            let stroke = if hovered {
                PALETTE.border_strong
            } else {
                PALETTE.border_subtle.lerp_to_gamma(PALETTE.accent, t * 0.6)
            };
            let radius = CornerRadius::same((track.y * 0.5) as u8);
            painter.rect_filled(track_rect, radius, fill);
            painter.rect_stroke(
                track_rect,
                radius,
                Stroke::new(1.0, stroke),
                StrokeKind::Inside,
            );

            let thumb_r = track.y * 0.5 - 3.0;
            let x0 = track_rect.left() + track.y * 0.5;
            let x1 = track_rect.right() - track.y * 0.5;
            let thumb_c = pos2(egui::lerp(x0..=x1, t), track_rect.center().y);
            painter.circle_filled(
                thumb_c,
                thumb_r,
                PALETTE.text_muted.lerp_to_gamma(Color32::WHITE, t),
            );

            let text_color = if hovered || *on {
                PALETTE.text_primary
            } else {
                PALETTE.text_secondary
            };
            let text_pos = if galley.size().y <= track.y + 6.0 {
                pos2(
                    track_rect.right() + gap,
                    rect.center().y - galley.size().y * 0.5,
                )
            } else {
                pos2(track_rect.right() + gap, rect.top())
            };
            painter.galley(text_pos, galley, text_color);
        }
        response
    }

    fn meter_bar(&mut self, frac: f32, fill: Color32) {
        let frac = frac.clamp(0.0, 1.0);
        let desired = vec2(self.available_width().max(60.0), 9.0);
        let (rect, _) = self.allocate_exact_size(desired, Sense::hover());
        let radius = CornerRadius::same(METRICS.radius_sm);
        let p = self.painter();
        p.rect_filled(rect, radius, PALETTE.bg_input);
        if frac > 0.005 {
            let mut fill_rect = rect;
            fill_rect.max.x = rect.min.x + rect.width() * frac;
            p.rect_filled(fill_rect, radius, fill);
        }
        p.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, PALETTE.border_subtle),
            StrokeKind::Inside,
        );
    }

    /// Full-width slider with a clean top label so sliders stay aligned across 2-column cards.
    fn wide_slider<Num: egui::emath::Numeric>(
        &mut self,
        label: &str,
        value: &mut Num,
        range: std::ops::RangeInclusive<Num>,
        suffix: &str,
    ) -> bool {
        self.add_space(METRICS.gap_xs);
        self.label(RichText::new(label).color(PALETTE.text_secondary));
        let prev_w = self.spacing().slider_width;
        // Leave room for the editable value, unit suffix, and spacing beside the rail.
        self.spacing_mut().slider_width = (self.available_width() - 100.0).clamp(160.0, 440.0);
        let mut slider = egui::Slider::new(value, range);
        if !suffix.is_empty() {
            slider = slider.suffix(suffix);
        }
        let resp = self.add(slider);
        self.spacing_mut().slider_width = prev_w;
        resp.changed()
    }
}
