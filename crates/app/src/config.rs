//! Persistent TOML configuration stored in standard OS config directories.

use directories::ProjectDirs;
use haptics_dsp::HapticConfig;
use platform_io::ControllerConfig;
use serde::{Deserialize, Serialize};
use sim_telemetry::DEFAULT_RBR_PORT;
use std::path::PathBuf;
use telemetry_ui::{HudConfig, TrayConfig};
use tracing::warn;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub haptics: HapticConfig,
    pub controller: ControllerConfig,
    pub hud: HudConfig,
    pub tray: TrayConfig,
    pub preferred_audio_device: String,
    pub rbr_udp_port: u16,
    pub udp_relay_csv: String,
    /// When true, automatically records each live RBR stage run into `recordings/*.simrec`
    /// and splits cleanly on stage change or >5s idle. Defaults to `false`.
    pub auto_record_live: bool,
    /// When true, keep the main GUI animating at full speed even while unfocused
    /// (useful when keeping StagePulse visible on a secondary monitor while driving). Defaults to `false`.
    pub full_fps_when_unfocused: bool,
    /// When true, render the live telemetry chart at the monitor's native VSync refresh rate
    /// (e.g. 75 Hz, 144 Hz, 280 Hz) instead of pacing to 60 FPS. Defaults to `false`.
    pub native_refresh_rate: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            haptics: HapticConfig::default(),
            controller: ControllerConfig::default(),
            hud: HudConfig::default(),
            tray: TrayConfig::default(),
            preferred_audio_device: String::new(),
            rbr_udp_port: DEFAULT_RBR_PORT,
            udp_relay_csv: String::new(),
            auto_record_live: false,
            full_fps_when_unfocused: false,
            native_refresh_rate: false,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> Option<PathBuf> {
        ProjectDirs::from("io", "Detoii", "StagePulse")
            .map(|d| d.config_dir().join("config.toml"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        match std::fs::read_to_string(&path) {
            Ok(txt) => toml::from_str(&txt).unwrap_or_else(|e| {
                warn!("Failed to parse {}: {e}; using defaults", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> Result<PathBuf, String> {
        let path = Self::config_path().ok_or_else(|| "Unable to determine config dir".to_string())?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, body).map_err(|e| e.to_string())?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_hud_config_defaults_auto_hide_and_blink_to_true() {
        let legacy_toml = r#"
[hud]
enabled = true
layout = "TuningExpanded"
"#;
        let cfg: AppConfig = toml::from_str(legacy_toml).expect("parse legacy config");
        assert!(cfg.hud.enabled);
        assert!(cfg.hud.hide_when_no_rbr);
        assert!(cfg.hud.blink_on_show);
        assert!(cfg.tray.enabled);
        assert!(cfg.tray.close_to_tray);
        assert!(cfg.tray.minimize_to_tray);
        assert!(!cfg.tray.start_in_tray);
        assert!(!cfg.full_fps_when_unfocused);
        assert!(!cfg.native_refresh_rate);
    }
}
