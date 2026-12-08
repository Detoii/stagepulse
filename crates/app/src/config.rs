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
    /// Optional absolute recording directory. None uses the OS local application data directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recordings_dir: Option<PathBuf>,
    /// When true, automatically records each live RBR stage run into the recording directory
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
            recordings_dir: None,
            auto_record_live: false,
            full_fps_when_unfocused: false,
            native_refresh_rate: false,
        }
    }
}

impl AppConfig {
    pub fn recordings_dir(&self) -> Result<PathBuf, String> {
        if let Some(path) = &self.recordings_dir {
            if !path.is_absolute() {
                return Err("Recordings directory must be an absolute path".to_string());
            }
            return Ok(path.clone());
        }
        ProjectDirs::from("io", "Detoii", "StagePulse")
            .map(|dirs| dirs.data_local_dir().join("recordings"))
            .ok_or_else(|| "Unable to determine recordings directory".to_string())
    }

    pub fn prepare_recordings_dir(&self) -> Result<PathBuf, String> {
        let path = self.recordings_dir()?;
        std::fs::create_dir_all(&path)
            .map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
        Ok(path)
    }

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
        assert!(cfg.recordings_dir.is_none());
    }

    #[test]
    fn recordings_default_to_local_application_data() {
        let expected = ProjectDirs::from("io", "Detoii", "StagePulse")
            .unwrap()
            .data_local_dir()
            .join("recordings");
        let cfg: AppConfig = toml::from_str("auto_record_live = true").unwrap();
        assert_eq!(cfg.recordings_dir().unwrap(), expected);
        assert!(cfg.auto_record_live);
        #[cfg(target_os = "linux")]
        assert!(expected.ends_with("stagepulse/recordings"));
        #[cfg(target_os = "windows")]
        assert!(expected.ends_with(r"Detoii\StagePulse\data\recordings"));
    }

    #[test]
    fn custom_recordings_directory_survives_config_roundtrip() {
        let path = std::env::temp_dir().join("StagePulse recordings Україна");
        let cfg = AppConfig {
            recordings_dir: Some(path.clone()),
            auto_record_live: true,
            ..Default::default()
        };
        let encoded = toml::to_string(&cfg).unwrap();
        let decoded: AppConfig = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.recordings_dir().unwrap(), path);
        assert!(decoded.auto_record_live);
    }

    #[test]
    fn relative_recordings_directory_is_rejected() {
        let cfg = AppConfig {
            recordings_dir: Some(PathBuf::from("recordings")),
            ..Default::default()
        };
        assert!(cfg.recordings_dir().unwrap_err().contains("absolute"));
    }
}
