//! Pure `egui` UI library shared identically across the main `eframe` window,
//! Windows/X11 transparent viewports, and Linux native Wayland `wlr-layer-shell` HUD.

pub mod hud;
pub mod main_panel;

pub use hud::{HudAnchor, HudConfig, HudLayout, HudSnapshot, draw_hud, hud_logical_size};
pub use main_panel::{AppAction, MainTab, UiRuntimeView, draw_main_panel};
