//! Pure `egui` UI library shared identically across the main `eframe` window,
//! Windows/X11 transparent viewports, and Linux native Wayland `wlr-layer-shell` HUD.

pub mod chrome;
pub mod hud;
pub mod main_panel;
pub mod theme;
pub mod widgets;

pub use chrome::{CSD_TITLE_BAR_HEIGHT, WindowChrome};
pub use hud::{
    HudAnchor, HudConfig, HudLayout, HudOverlayController, HudSnapshot, MonitorOption, draw_hud,
    draw_hud_with_opacity, hud_blink_opacity, hud_logical_size,
};
pub use main_panel::{AppAction, MainTab, TrayConfig, UiRuntimeView, draw_main_panel};
pub use theme::{METRICS, PALETTE, apply_theme, mono, semibold};
pub use widgets::{ButtonVariant, CalloutKind, UiExt};
