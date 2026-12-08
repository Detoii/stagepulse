//! Client-side window decorations (CSD) matching the StagePulse motorsport-dark theme.
//!
//! Pure `egui` so layout, caption buttons, and resize hit-testing are cross-platform and
//! unit-testable, enabled on Windows where `ViewportBuilder::with_decorations(false)` is paired
//! with Windows 11 DWM rounded corners and themed border color.

use crate::theme::PALETTE;
use egui::{
    Align2, Color32, Context, CornerRadius, CursorIcon, FontId, Frame, Id, LayerId, Margin, Order,
    Painter, PointerButton, Pos2, Rect, ResizeDirection, Role, Sense, Stroke, StrokeKind, Ui,
    ViewportCommand, WidgetInfo, pos2, vec2,
};

/// Logical height of the themed CSD title bar (matches compact Windows 11 chrome).
pub const CSD_TITLE_BAR_HEIGHT: f32 = 32.0;

/// Logical width of each Windows-style caption button (Minimize, Close).
const CAPTION_BUTTON_WIDTH: f32 = 46.0;

const SIDE_RESIZE_EDGE: f32 = 5.0;
const TOP_RESIZE_EDGE: f32 = 4.0;
const CORNER_RESIZE_EXTENT: f32 = 10.0;

/// Configuration for the optional client-side decorated title bar and window border.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowChrome {
    /// Short subtitle shown beside the StagePulse wordmark in the title bar.
    pub subtitle: &'static str,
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
            subtitle: "DualSense Haptics & Grip HUD",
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
    let on_right = right_dist <= if in_title_y { TOP_RESIZE_EDGE } else { SIDE_RESIZE_EDGE };
    let on_top = top_dist <= TOP_RESIZE_EDGE;
    let on_bottom = bottom_dist <= SIDE_RESIZE_EDGE;

    // Expanded corner zones (except top-right, which stays crisp at 4 px around the Close button).
    let near_left = left_dist <= CORNER_RESIZE_EXTENT;
    let near_right = right_dist <= if in_caption_x && in_title_y {
        TOP_RESIZE_EDGE
    } else {
        CORNER_RESIZE_EXTENT
    };
    let near_top = top_dist <= if in_caption_x { TOP_RESIZE_EDGE } else { CORNER_RESIZE_EXTENT };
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

/// Paints the StagePulse CSD top title bar (app mark, title, drag region, Minimize & Close buttons).
/// Returns `true` if the user clicked Minimize while `minimize_hides_to_tray` is active.
pub fn draw_csd_title_bar(ui: &mut Ui, chrome: &WindowChrome) -> bool {
    let ctx = ui.ctx().clone();
    let active_resize = handle_resize_borders(&ctx);
    let focused = ctx.input(|i| i.focused);
    let mut hide_to_tray = false;

    let title_frame = Frame::NONE
        .fill(PALETTE.bg_base)
        .inner_margin(Margin::ZERO);

    egui::Panel::top("stagepulse_csd_titlebar")
        .exact_size(CSD_TITLE_BAR_HEIGHT)
        .show_separator_line(false)
        .frame(title_frame)
        .show(ui, |ui| {
            let bar_rect = ui.max_rect();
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
            let drag_rect = Rect::from_min_max(
                bar_rect.min,
                pos2(min_rect.left(), bar_rect.bottom()),
            );

            // Draggable title strip (entire region left of the Minimize/Close buttons)
            let drag_resp = ui.interact(
                drag_rect,
                ui.scope_id().with("stagepulse_csd_drag"),
                Sense::click_and_drag(),
            );
            if active_resize.is_none() && drag_resp.drag_started_by(PointerButton::Primary) {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }

            // Paint brand badge + title text clipped cleanly to the drag region
            let clip_painter = ui.painter().with_clip_rect(drag_rect);
            let icon_size = 16.0;
            let icon_rect = Rect::from_center_size(
                pos2(drag_rect.left() + 12.0 + icon_size * 0.5, drag_rect.center().y),
                vec2(icon_size, icon_size),
            );
            paint_app_mark(&clip_painter, icon_rect, focused);

            let title_x = icon_rect.right() + 8.0;
            let title_color = if focused {
                PALETTE.text_primary
            } else {
                PALETTE.text_muted
            };
            let wordmark_galley = clip_painter.layout_no_wrap(
                "StagePulse".to_owned(),
                FontId::proportional(12.5),
                title_color,
            );
            let wordmark_w = wordmark_galley.size().x;
            clip_painter.galley(
                pos2(title_x, drag_rect.center().y - wordmark_galley.size().y * 0.5),
                wordmark_galley,
                title_color,
            );

            if !chrome.subtitle.is_empty() {
                let sub_x = title_x + wordmark_w + 7.0;
                if sub_x + 24.0 < drag_rect.right() {
                    let sub_color = if focused {
                        PALETTE.text_muted
                    } else {
                        PALETTE.text_muted.gamma_multiply(0.75)
                    };
                    clip_painter.text(
                        pos2(sub_x, drag_rect.center().y),
                        Align2::LEFT_CENTER,
                        format!("·  {}", chrome.subtitle),
                        FontId::proportional(11.5),
                        sub_color,
                    );
                }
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
        });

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

/// Vector-painted 16×16 StagePulse telemetry pulse badge matching the taskbar & system tray icon.
fn paint_app_mark(painter: &Painter, rect: Rect, focused: bool) {
    let radius = CornerRadius::same(4);
    let bg = PALETTE.bg_elevated;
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
    painter.add(egui::Shape::line(screen_pts, Stroke::new(1.35, pulse_color)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_hit_testing_covers_all_edges_and_preserves_caption_buttons() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(1080.0, 772.0));

        // Edges
        assert_eq!(
            resize_direction_for_pos(rect, pos2(540.0, 2.0)),
            Some(ResizeDirection::North)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(540.0, 770.0)),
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
            resize_direction_for_pos(rect, pos2(2.0, 770.0)),
            Some(ResizeDirection::SouthWest)
        );
        assert_eq!(
            resize_direction_for_pos(rect, pos2(1078.0, 770.0)),
            Some(ResizeDirection::SouthEast)
        );

        // Interior of Close & Minimize buttons must NOT trigger resize
        assert_eq!(resize_direction_for_pos(rect, pos2(1057.0, 16.0)), None);
        assert_eq!(resize_direction_for_pos(rect, pos2(1011.0, 16.0)), None);
        // Interior of title bar drag strip must NOT trigger resize
        assert_eq!(resize_direction_for_pos(rect, pos2(300.0, 16.0)), None);
    }
}
