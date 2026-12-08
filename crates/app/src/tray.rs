//! Cross-platform system tray icon & context menu (Linux `ksni` StatusNotifierItem + Windows Win32).

use crossbeam_channel::{Receiver, unbounded};
use std::sync::{Arc, Mutex};
use tracing::{info, warn};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const ICON_SIZE: u32 = 32;

/// Discrete commands emitted from the OS system tray icon or context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// Left-click on tray icon or Show/Hide menu item: toggle main window visibility.
    ToggleWindow,
    /// Toggle the in-game HUD overlay (`cfg.hud.enabled`).
    ToggleHud,
    /// Save config and terminate the entire StagePulse process.
    Quit,
}

#[derive(Default)]
struct TrayMenuIds {
    show_hide: Option<MenuId>,
    hud_toggle: Option<MenuId>,
    quit: Option<MenuId>,
}

struct ActiveTray {
    _icon: TrayIcon,
    show_hide_item: MenuItem,
    hud_item: CheckMenuItem,
}

/// Manages the persistent system tray icon, menu item states, and event forwarding.
pub struct TrayController {
    cmd_rx: Receiver<TrayCommand>,
    menu_ids: Arc<Mutex<TrayMenuIds>>,
    egui_ctx: Arc<Mutex<Option<egui::Context>>>,
    active: Option<ActiveTray>,
    init_failed: bool,
    window_visible: bool,
    hud_enabled: bool,
}

impl TrayController {
    pub fn new(enabled: bool, window_visible: bool, hud_enabled: bool) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<TrayCommand>();
        let menu_ids = Arc::new(Mutex::new(TrayMenuIds::default()));
        let egui_ctx: Arc<Mutex<Option<egui::Context>>> = Arc::new(Mutex::new(None));

        // Register global event handlers once so tray/menu events wake egui immediately
        // (even when the window is hidden on Windows/X11) and feed our channel.
        {
            let tx = cmd_tx.clone();
            let ctx_ref = Arc::clone(&egui_ctx);
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    let _ = tx.send(TrayCommand::ToggleWindow);
                    wake_egui(&ctx_ref);
                }
            }));
        }
        {
            let tx = cmd_tx.clone();
            let ids_ref = Arc::clone(&menu_ids);
            let ctx_ref = Arc::clone(&egui_ctx);
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let cmd = {
                    let ids = ids_ref.lock().unwrap();
                    if ids.show_hide.as_ref() == Some(event.id()) {
                        Some(TrayCommand::ToggleWindow)
                    } else if ids.hud_toggle.as_ref() == Some(event.id()) {
                        Some(TrayCommand::ToggleHud)
                    } else if ids.quit.as_ref() == Some(event.id()) {
                        Some(TrayCommand::Quit)
                    } else {
                        None
                    }
                };
                if let Some(cmd) = cmd {
                    let _ = tx.send(cmd);
                    wake_egui(&ctx_ref);
                }
            })));
        }

        #[cfg_attr(target_os = "windows", allow(unused_mut))]
        let mut controller = Self {
            cmd_rx,
            menu_ids,
            egui_ctx,
            active: None,
            init_failed: false,
            window_visible,
            hud_enabled,
        };

        // On Linux (ksni D-Bus worker thread), the tray can be created immediately before
        // `eframe::run_native` even starts (allowing Wayland `start_in_tray`).
        // On Windows, `TrayIcon` creates a hidden Win32 HWND that expects the main-thread
        // event loop to be running, so we defer creation until `StagePulseApp` initializes.
        #[cfg(not(target_os = "windows"))]
        if enabled {
            controller.ensure_created();
        }
        #[cfg(target_os = "windows")]
        let _ = enabled;

        controller
    }

    pub fn set_egui_ctx(&self, ctx: Option<egui::Context>) {
        *self.egui_ctx.lock().unwrap() = ctx;
    }

    pub fn receiver(&self) -> &Receiver<TrayCommand> {
        &self.cmd_rx
    }

    pub fn try_recv(&self) -> Option<TrayCommand> {
        self.cmd_rx.try_recv().ok()
    }

    pub fn is_available(&self) -> bool {
        self.active.is_some()
    }

    /// Synchronizes tray existence, Show/Hide label, and HUD Overlay checkmark.
    pub fn sync(&mut self, enabled: bool, window_visible: bool, hud_enabled: bool) {
        self.window_visible = window_visible;
        self.hud_enabled = hud_enabled;

        if !enabled {
            if self.active.take().is_some() {
                let mut ids = self.menu_ids.lock().unwrap();
                *ids = TrayMenuIds::default();
            }
            self.init_failed = false;
            return;
        }

        if self.active.is_none() && !self.init_failed {
            self.ensure_created();
        }

        if let Some(active) = &self.active {
            active
                .show_hide_item
                .set_text(show_hide_label(window_visible));
            active.hud_item.set_checked(hud_enabled);
        }
    }

    pub fn shutdown(&mut self) {
        self.set_egui_ctx(None);
        self.active = None;
        *self.menu_ids.lock().unwrap() = TrayMenuIds::default();
    }

    fn ensure_created(&mut self) {
        match build_tray_icon(self.window_visible, self.hud_enabled, &self.menu_ids) {
            Ok(active) => {
                info!("System tray icon active");
                self.active = Some(active);
                self.init_failed = false;
            }
            Err(e) => {
                warn!("System tray unavailable: {e}");
                self.init_failed = true;
            }
        }
    }
}

fn wake_egui(ctx_ref: &Arc<Mutex<Option<egui::Context>>>) {
    if let Ok(guard) = ctx_ref.lock()
        && let Some(ctx) = guard.as_ref()
    {
        ctx.request_repaint();
    }
}

fn show_hide_label(window_visible: bool) -> &'static str {
    if window_visible {
        "Hide to Tray"
    } else {
        "Show StagePulse"
    }
}

fn build_tray_icon(
    window_visible: bool,
    hud_enabled: bool,
    menu_ids: &Arc<Mutex<TrayMenuIds>>,
) -> Result<ActiveTray, String> {
    let show_hide_item = MenuItem::new(show_hide_label(window_visible), true, None);
    let hud_item = CheckMenuItem::new("HUD Overlay", true, hud_enabled, None);
    let quit_item = MenuItem::new("Quit StagePulse", true, None);

    let menu = Menu::new();
    menu.append(&show_hide_item).map_err(|e| e.to_string())?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| e.to_string())?;
    menu.append(&hud_item).map_err(|e| e.to_string())?;
    menu.append(&PredefinedMenuItem::separator())
        .map_err(|e| e.to_string())?;
    menu.append(&quit_item).map_err(|e| e.to_string())?;

    {
        let mut ids = menu_ids.lock().unwrap();
        ids.show_hide = Some(show_hide_item.id().clone());
        ids.hud_toggle = Some(hud_item.id().clone());
        ids.quit = Some(quit_item.id().clone());
    }

    let (rgba, w, h) = generate_app_icon_rgba();
    let icon = Icon::from_rgba(rgba, w, h).map_err(|e| e.to_string())?;

    let tray_icon = TrayIconBuilder::new()
        .with_id("stagepulse")
        .with_menu(Box::new(menu))
        .with_tooltip("StagePulse — DualSense Haptics & Grip HUD")
        .with_title("StagePulse")
        .with_icon(icon)
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())?;

    Ok(ActiveTray {
        _icon: tray_icon,
        show_hide_item,
        hud_item,
    })
}

/// Builds a crisp 32x32 RGBA StagePulse badge for both the OS window icon and system tray icon.
pub fn window_icon_data() -> egui::IconData {
    let (rgba, width, height) = generate_app_icon_rgba();
    egui::IconData {
        rgba,
        width,
        height,
    }
}

pub fn generate_app_icon_rgba() -> (Vec<u8>, u32, u32) {
    let size = ICON_SIZE as usize;
    let mut rgba = vec![0u8; size * size * 4];

    // Telemetry pulse polyline (normalized 0..1 coordinates inside the 32x32 badge)
    let pts: [(f32, f32); 7] = [
        (0.16, 0.56),
        (0.30, 0.56),
        (0.39, 0.34),
        (0.49, 0.72),
        (0.60, 0.24),
        (0.70, 0.56),
        (0.84, 0.56),
    ];

    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5) / size as f32;
            let py = (y as f32 + 0.5) / size as f32;

            // Signed distance to rounded square [0.06..0.94] with corner radius 0.20
            let cx = (px - 0.5).abs() - (0.44 - 0.18);
            let cy = (py - 0.5).abs() - (0.44 - 0.18);
            let out_dist = cx.max(0.0).hypot(cy.max(0.0));
            let in_dist = cx.max(cy).min(0.0);
            let sdf = out_dist + in_dist - 0.18;

            // Anti-aliased badge alpha
            let aa = (0.5 - sdf * size as f32).clamp(0.0, 1.0);
            if aa <= 0.0 {
                continue;
            }

            // Subtle slate background gradient + crisp rim
            let grad = 1.0 - (py * 0.25);
            let mut r = 20.0 * grad;
            let mut g = 25.0 * grad;
            let mut b = 34.0 * grad;

            // 1.5px border highlight near edge
            if sdf > -0.055 {
                r = 56.0;
                g = 68.0;
                b = 88.0;
            }

            // Distance to telemetry pulse segments
            let mut min_d = f32::MAX;
            for seg in pts.windows(2) {
                let d = dist_to_segment((px, py), seg[0], seg[1]);
                if d < min_d {
                    min_d = d;
                }
            }
            let d_px = min_d * size as f32;
            let stroke = (1.65 - d_px).clamp(0.0, 1.0);
            let glow = (1.0 - d_px / 4.2).clamp(0.0, 1.0) * 0.28;

            // Rally-orange accent (#FF6B1A) with warm core
            r = r * (1.0 - glow) + 255.0 * glow;
            g = g * (1.0 - glow) + 107.0 * glow;
            b = b * (1.0 - glow) + 26.0 * glow;

            r = r * (1.0 - stroke) + 255.0 * stroke;
            g = g * (1.0 - stroke) + 132.0 * stroke;
            b = b * (1.0 - stroke) + 46.0 * stroke;

            let idx = (y * size + x) * 4;
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (aa * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }

    (rgba, ICON_SIZE, ICON_SIZE)
}

fn dist_to_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let abx = b.0 - a.0;
    let aby = b.1 - a.1;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= f32::EPSILON {
        return (p.0 - a.0).hypot(p.1 - a.1);
    }
    let t = (((p.0 - a.0) * abx + (p.1 - a.1) * aby) / len_sq).clamp(0.0, 1.0);
    let proj_x = a.0 + t * abx;
    let proj_y = a.1 + t * aby;
    (p.0 - proj_x).hypot(p.1 - proj_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_rgba_has_expected_dimensions_and_visible_pixels() {
        let (rgba, w, h) = generate_app_icon_rgba();
        assert_eq!(w, 32);
        assert_eq!(h, 32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Corners should be transparent, center should be opaque with orange stroke
        assert_eq!(rgba[3], 0);
        let center_idx = (16 * 32 + 16) * 4;
        assert!(rgba[center_idx + 3] > 200);
        // At least some bright orange pulse pixels exist
        assert!(
            rgba.chunks_exact(4)
                .any(|px| px[0] > 230 && px[1] > 100 && px[3] > 200)
        );
    }

    #[test]
    fn show_hide_label_tracks_visibility() {
        assert_eq!(show_hide_label(true), "Hide to Tray");
        assert_eq!(show_hide_label(false), "Show StagePulse");
    }
}
