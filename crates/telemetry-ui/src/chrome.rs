//! Client-side window decorations (CSD) matching the StagePulse motorsport-dark theme.
//!
//! Pure `egui` so layout, caption buttons, and resize hit-testing are cross-platform and
//! unit-testable, enabled on Windows where `ViewportBuilder::with_decorations(false)` is paired
//! with Windows 11 DWM rounded corners and themed border color.

use crate::theme::{METRICS, PALETTE, semibold, ui_size};
use egui::{
    Color32, Context, CornerRadius, CursorIcon, Id, LayerId, Order, Painter, PointerButton, Pos2,
    Rect, ResizeDirection, Role, Sense, Stroke, StrokeKind, Ui, ViewportCommand, WidgetInfo, pos2,
    vec2,
};

/// Logical height of the merged CSD title & status strip.
pub const CSD_TITLE_BAR_HEIGHT: f32 = 38.0;

/// Logical width of each Windows-style caption button (Minimize, Close).
const CAPTION_BUTTON_WIDTH: f32 = 46.0;

const SIDE_RESIZE_EDGE: f32 = 5.0;
const TOP_RESIZE_EDGE: f32 = 4.0;
const CORNER_RESIZE_EXTENT: f32 = 10.0;

/// Configuration for the optional client-side decorated title bar and window border.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowChrome {
    /// When `true`, clicking Minimize hides directly to the system tray instead of minimizing
    /// to the taskbar (matches the user's `minimize_to_tray` preference cleanly).
    pub minimize_hides_to_tray: bool,
    /// Hover tooltip for the Minimize caption button.
    pub minimize_tooltip: &'static str,
    /// Hover tooltip for the Close caption button.
    pub close_tooltip: &'static str,
    /// Draw a 1 px fallback border inside the window edge (used on Windows 10 when
    /// DWM custom border color / Win11 rounded corners are unavailable).
    pub draw_outer_border: bool,
}

impl Default for WindowChrome {
    fn default() -> Self {
        Self {
            minimize_hides_to_tray: false,
            minimize_tooltip: "Minimize",
            close_tooltip: "Close",
            draw_outer_border: false,
        }
    }
}

/// Computes the window resize edge/corner under `pos` for a frameless window covering `rect`.
///
/// The top edge and top-right caption area use a tighter 4 px rim so the Close and Minimize
/// buttons retain a generous click target.
pub fn resize_direction_for_pos(rect: Rect, pos: Pos2) -> Option<ResizeDirection> {
    if !rect.contains(pos) {
        return None;
    }

    let left_dist = pos.x - rect.left();
    let right_dist = rect.right() - pos.x;
    let top_dist = pos.y - rect.top();
    let bottom_dist = rect.bottom() - pos.y;

    let in_caption_x = right_dist <= CAPTION_BUTTON_WIDTH * 2.0;
    let in_title_y = top_dist <= CSD_TITLE_BAR_HEIGHT;

    let on_left = left_dist <= SIDE_RESIZE_EDGE;
    let on_right = right_dist
        <= if in_title_y {
            TOP_RESIZE_EDGE
        } else {
            SIDE_RESIZE_EDGE
        };
    let on_top = top_dist <= TOP_RESIZE_EDGE;
    let on_bottom = bottom_dist <= SIDE_RESIZE_EDGE;

    // Expanded corner zones (except top-right, which stays crisp at 4 px around the Close button).
    let near_left = left_dist <= CORNER_RESIZE_EXTENT;
    let near_right = right_dist
        <= if in_caption_x && in_title_y {
            TOP_RESIZE_EDGE
        } else {
            CORNER_RESIZE_EXTENT
        };
    let near_top = top_dist
        <= if in_caption_x {
            TOP_RESIZE_EDGE
        } else {
            CORNER_RESIZE_EXTENT
        };
    let near_bottom = bottom_dist <= CORNER_RESIZE_EXTENT;

    match (on_left, on_right, on_top, on_bottom) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, _, _, _) if near_top => Some(ResizeDirection::NorthWest),
        (true, _, _, _) if near_bottom => Some(ResizeDirection::SouthWest),
        (_, true, _, _) if near_top => Some(ResizeDirection::NorthEast),
        (_, true, _, _) if near_bottom => Some(ResizeDirection::SouthEast),
        (_, _, true, _) if near_left => Some(ResizeDirection::NorthWest),
        (_, _, true, _) if near_right => Some(ResizeDirection::NorthEast),
        (_, _, _, true) if near_left => Some(ResizeDirection::SouthWest),
        (_, _, _, true) if near_right => Some(ResizeDirection::SouthEast),
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    }
}

fn resize_cursor(dir: ResizeDirection) -> CursorIcon {
    match dir {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
    }
}

/// Handles edge/corner resize cursor feedback and initiates OS-native `BeginResize` drags.
/// Returns the active resize direction under the pointer (if any).
pub fn handle_resize_borders(ctx: &Context) -> Option<ResizeDirection> {
    if ctx.egui_is_using_pointer() {
        return None;
    }
    let screen_rect = ctx.content_rect();
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.interact_pos()))?;
    let dir = resize_direction_for_pos(screen_rect, pointer_pos)?;

    ctx.set_cursor_icon(resize_cursor(dir));
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
    Some(dir)
}

/// Renders the unified CSD Row 1 inside the top header panel:
/// `[⚡] StagePulse` on the left, read-only hardware status pills on the right (rendered via
/// `add_status_pills`), a subtle vertical separator, and flush-right Windows Minimize / Close
/// caption buttons. Dragging anywhere left of the caption buttons moves the window natively.
///
/// Returns `true` if the user clicked Minimize while `minimize_hides_to_tray` is active.
pub fn draw_unified_csd_row(
    ui: &mut Ui,
    chrome: &WindowChrome,
    add_status_pills: impl FnOnce(&mut Ui, f32),
) -> bool {
    let ctx = ui.ctx().clone();
    let active_resize = handle_resize_borders(&ctx);
    let focused = ctx.input(|i| i.focused);
    let mut hide_to_tray = false;

    let (bar_rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), CSD_TITLE_BAR_HEIGHT),
        Sense::empty(),
    );

    let close_rect = Rect::from_min_max(
        pos2(
            (bar_rect.right() - CAPTION_BUTTON_WIDTH).max(bar_rect.left()),
            bar_rect.top(),
        ),
        bar_rect.max,
    );
    let min_rect = Rect::from_min_max(
        pos2(
            (close_rect.left() - CAPTION_BUTTON_WIDTH).max(bar_rect.left()),
            bar_rect.top(),
        ),
        pos2(close_rect.left(), bar_rect.bottom()),
    );
    let drag_rect = Rect::from_min_max(bar_rect.min, pos2(min_rect.left(), bar_rect.bottom()));

    // Entire region left of the Minimize/Close buttons drags the window natively
    let drag_resp = ui.interact(
        drag_rect,
        ui.scope_id().with("stagepulse_csd_drag"),
        Sense::click_and_drag(),
    );
    if active_resize.is_none() && drag_resp.drag_started_by(PointerButton::Primary) {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }

    // Left: StagePulse vector badge + bold cyan wordmark
    let clip_painter = ui.painter().with_clip_rect(drag_rect);
    let icon_size = 18.0;
    let left_pad = METRICS.pad_lg as f32;
    let icon_rect = Rect::from_center_size(
        pos2(
            drag_rect.left() + left_pad + icon_size * 0.5,
            drag_rect.center().y,
        ),
        vec2(icon_size, icon_size),
    );
    paint_app_mark(&clip_painter, icon_rect, focused);

    let title_x = icon_rect.right() + 9.0;
    let brand_color = if focused {
        PALETTE.accent
    } else {
        PALETTE.accent.lerp_to_gamma(PALETTE.text_muted, 0.45)
    };
    let wordmark_galley =
        clip_painter.layout_no_wrap("StagePulse".to_owned(), semibold(17.0), brand_color);
    let wordmark_y = drag_rect.center().y - wordmark_galley.size().y * 0.5;
    let wordmark_baseline_y = wordmark_y + galley_baseline_offset(&wordmark_galley);
    let wordmark_right = title_x + wordmark_galley.size().x;
    clip_painter.galley(pos2(title_x, wordmark_y), wordmark_galley, brand_color);

    // Subtle baseline-aligned "Works with DSX" credit beside the wordmark
    let sub_color = if focused {
        PALETTE.text_muted
    } else {
        PALETTE.text_muted.gamma_multiply(0.75)
    };
    let sub_galley = clip_painter.layout_no_wrap(
        "Works with DSX".to_owned(),
        egui::FontId::proportional(ui_size(11.5)),
        sub_color,
    );
    let sub_x = wordmark_right + 9.0;
    let sub_y = wordmark_baseline_y - galley_baseline_offset(&sub_galley);
    let brand_right = sub_x + sub_galley.size().x;
    clip_painter.galley(pos2(sub_x, sub_y), sub_galley, sub_color);

    // Subtle vertical divider separating status pills from Minimize / Close
    let divider_x = (min_rect.left() - 6.0).round() + 0.5;
    if divider_x > brand_right + 16.0 {
        ui.painter().line_segment(
            [
                pos2(divider_x, bar_rect.center().y - 9.0),
                pos2(divider_x, bar_rect.center().y + 9.0),
            ],
            Stroke::new(1.0, PALETTE.border_subtle),
        );
    }

    // Read-only hardware status pills tucked cleanly between the brand and the caption divider
    let pills_left = (brand_right + 14.0).min(divider_x - 10.0);
    let pills_right = (divider_x - 10.0).max(pills_left);
    let pills_rect = Rect::from_min_max(
        pos2(pills_left, bar_rect.top()),
        pos2(pills_right, bar_rect.bottom()),
    );
    if pills_rect.width() > 40.0 {
        let mut pills_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(pills_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        pills_ui.set_clip_rect(pills_rect);
        pills_ui.spacing_mut().item_spacing.x = 6.0;
        add_status_pills(&mut pills_ui, bar_rect.width());
    }

    // Minimize caption button
    let min_resp = paint_caption_button(
        ui,
        min_rect,
        ui.scope_id().with("stagepulse_csd_minimize"),
        CaptionButtonKind::Minimize,
        focused,
        active_resize.is_some(),
        chrome.minimize_tooltip,
    );
    if min_resp.clicked() {
        if chrome.minimize_hides_to_tray {
            hide_to_tray = true;
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
    }

    // Close caption button
    let close_resp = paint_caption_button(
        ui,
        close_rect,
        ui.scope_id().with("stagepulse_csd_close"),
        CaptionButtonKind::Close,
        focused,
        active_resize.is_some(),
        chrome.close_tooltip,
    );
    if close_resp.clicked() {
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    if chrome.draw_outer_border {
        let border_color = if focused {
            PALETTE.border_strong
        } else {
            PALETTE.border_subtle
        };
        let fg = ctx.layer_painter(LayerId::new(
            Order::Foreground,
            Id::unique("stagepulse_csd_outer_border"),
        ));
        fg.rect_stroke(
            ctx.content_rect(),
            CornerRadius::ZERO,
            Stroke::new(1.0, border_color),
            StrokeKind::Inside,
        );
    }

    hide_to_tray
}

/// Returns the distance from the top of `galley` to the first row's typographic baseline so
/// differently sized runs can be aligned on an identical baseline.
fn galley_baseline_offset(galley: &egui::Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| row.glyphs.first())
        .map_or(galley.size().y * 0.8, |glyph| glyph.pos.y)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptionButtonKind {
    Minimize,
    Close,
}

fn paint_caption_button(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    kind: CaptionButtonKind,
    window_focused: bool,
    pointer_in_resize_rim: bool,
    tooltip: &str,
) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, tooltip));

    let hovered = resp.hovered() && !pointer_in_resize_rim;
    let pressed = resp.is_pointer_button_down_on() && !pointer_in_resize_rim;

    let (bg, fg) = match kind {
        CaptionButtonKind::Minimize => {
            let bg = if pressed {
                Color32::from_rgb(30, 39, 58)
            } else if hovered {
                PALETTE.bg_pill
            } else {
                Color32::TRANSPARENT
            };
            let fg = if pressed {
                Color32::WHITE
            } else if hovered {
                PALETTE.text_primary
            } else if window_focused {
                PALETTE.text_secondary
            } else {
                PALETTE.text_muted
            };
            (bg, fg)
        }
        CaptionButtonKind::Close => {
            let bg = if pressed {
                Color32::from_rgb(205, 50, 50)
            } else if hovered {
                PALETTE.danger
            } else {
                Color32::TRANSPARENT
            };
            let fg = if hovered || pressed {
                Color32::WHITE
            } else if window_focused {
                PALETTE.text_secondary
            } else {
                PALETTE.text_muted
            };
            (bg, fg)
        }
    };

    let painter = ui.painter();
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::ZERO, bg);
    }

    let c = rect.center();
    match kind {
        CaptionButtonKind::Minimize => {
            let half_w = 5.0;
            let y = c.y.round() + 0.5;
            painter.line_segment(
                [pos2(c.x - half_w, y), pos2(c.x + half_w, y)],
                Stroke::new(1.2, fg),
            );
        }
        CaptionButtonKind::Close => {
            let r = 4.6;
            let stroke = Stroke::new(1.25, fg);
            painter.line_segment([pos2(c.x - r, c.y - r), pos2(c.x + r, c.y + r)], stroke);
            painter.line_segment([pos2(c.x + r, c.y - r), pos2(c.x - r, c.y + r)], stroke);
        }
    }

    if hovered {
        resp.on_hover_text(tooltip)
    } else {
        resp
    }
}

/// Vector-painted StagePulse telemetry pulse badge matching the taskbar & system tray icon.
fn paint_app_mark(painter: &Painter, rect: Rect, focused: bool) {
    let radius = CornerRadius::same(4);
    let bg = PALETTE.bg_base;
    let rim = if focused {
        PALETTE.border_strong
    } else {
        PALETTE.border_subtle
    };
    painter.rect_filled(rect, radius, bg);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, rim), StrokeKind::Inside);

    const PTS: [(f32, f32); 7] = [
        (0.16, 0.56),
        (0.30, 0.56),
        (0.39, 0.34),
        (0.49, 0.72),
        (0.60, 0.24),
        (0.70, 0.56),
        (0.84, 0.56),
    ];

    let pulse_color = if focused {
        Color32::from_rgb(255, 118, 36)
    } else {
        Color32::from_rgb(200, 102, 46)
    };
    let screen_pts: Vec<Pos2> = PTS
        .iter()
        .map(|&(nx, ny)| {
            pos2(
                rect.left() + nx * rect.width(),
                rect.top() + ny * rect.height(),
            )
        })
        .collect();
    painter.add(egui::Shape::line(screen_pts, Stroke::new(1.4, pulse_color)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_hit_testing_covers_all_edges_and_preserves_caption_buttons() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(1080.0, 740.0));

        // Edges
        assert_eq!(
            resize_direction_for_pos(rect, pos2(540.0, 2.0)),
            Some(ResizeDirection::North)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(540.0, 738.0)),
            Some(ResizeDirection::South)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(2.0, 400.0)),
            Some(ResizeDirection::West)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(1078.0, 400.0)),
            Some(ResizeDirection::East)
        );

        // Corners
        assert_eq!(
            resize_direction_for_pos(rect, pos2(2.0, 2.0)),
            Some(ResizeDirection::NorthWest)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(1078.0, 2.0)),
            Some(ResizeDirection::NorthEast)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(2.0, 738.0)),
            Some(ResizeDirection::SouthWest)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(1078.0, 738.0)),
            Some(ResizeDirection::SouthEast)
        );

        // Interior of Close & Minimize buttons must NOT trigger resize
        assert_eq!(resize_direction_for_pos(rect, pos2(1057.0, 19.0)), None);
        assert_eq!(resize_direction_for_pos(rect, pos2(1011.0, 19.0)), None);
        // Interior of title bar drag strip must NOT trigger resize
        assert_eq!(resize_direction_for_pos(rect, pos2(300.0, 19.0)), None);
    }

    #[test]
    fn title_and_dsx_subtitle_share_exact_typographic_baseline() {
        let ctx = egui::Context::default();
        crate::theme::apply_theme(&ctx);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1080.0, 740.0))),
                ..Default::default()
            },
            |ui| {
                let _ = draw_unified_csd_row(ui, &WindowChrome::default(), |_, _| {});
            },
        );
        // egui panics under `debug_assertions` if a TexturesDelta is dropped unapplied.
        out.textures_delta.clear();

        let mut brand_baseline = None;
        let mut dsx_baseline = None;
        for clipped in &out.shapes {
            if let egui::Shape::Text(ts) = &clipped.shape {
                let baseline = ts.pos.y + galley_baseline_offset(&ts.galley);
                match ts.galley.text() {
                    "StagePulse" => brand_baseline = Some(baseline),
                    "Works with DSX" => dsx_baseline = Some(baseline),
                    _ => {}
                }
            }
        }
        let b = brand_baseline.expect("StagePulse text shape");
        let d = dsx_baseline.expect("Works with DSX text shape");
        assert!(
            (b - d).abs() < 0.01,
            "expected identical baselines: StagePulse={b:.3}, Works with DSX={d:.3}"
        );
    }
}
