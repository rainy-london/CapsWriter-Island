//! Configuration loading and persistence alongside the executable.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IslandConfig {
    pub capswriter_dir: String,
    pub log_file: String,
    pub theme: String,
    pub position_mode: String,
    pub custom_x: Option<i32>,
    pub custom_y: Option<i32>,
    pub top_margin: i32,
    pub hide_when_idle: bool,
    pub auto_hide_fullscreen: bool,
    pub follow_active_monitor: bool,
    pub idle_opacity: f32,
    pub result_duration_sec: f32,
    pub persist_history: bool,
    pub history_limit: usize,
    pub history_max_mb: f32,
    pub enable_audio_meter: bool,
    pub enable_sound_cue: bool,
    pub auto_launch_capswriter: bool,
    pub enable_udp_listener: bool,
    pub udp_listen_port: u16,
    pub enable_udp_control: bool,
    pub udp_control_host: String,
    pub udp_control_port: u16,
    pub hotkey_label: String,
}

impl Default for IslandConfig {
    fn default() -> Self {
        Self {
            capswriter_dir: String::new(),
            log_file: String::new(),
            theme: "dark".to_string(),
            position_mode: "top_center".to_string(),
            custom_x: None,
            custom_y: None,
            top_margin: 10,
            hide_when_idle: false,
            auto_hide_fullscreen: true,
            follow_active_monitor: true,
            idle_opacity: 0.78,
            result_duration_sec: 5.0,
            persist_history: true,
            history_limit: 500,
            history_max_mb: 5.0,
            enable_audio_meter: true,
            enable_sound_cue: false,
            auto_launch_capswriter: false,
            enable_udp_listener: false,
            udp_listen_port: 6017,
            enable_udp_control: false,
            udp_control_host: "127.0.0.1".to_string(),
            udp_control_port: 6018,
            hotkey_label: String::new(),
        }
    }
}

impl IslandConfig {
    pub fn app_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn default_config_path() -> PathBuf {
        Self::app_dir().join("config.json")
    }

    pub fn history_path_for(config_path: &Path) -> PathBuf {
        config_path
            .parent()
            .map(|p| p.join("history.json"))
            .unwrap_or_else(|| Self::app_dir().join("history.json"))
    }

    pub fn load(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match fs::read_to_string(path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut json) = serde_json::to_string_pretty(self) {
            json.push('\n');
            let _ = fs::write(path, json);
        }
    }
}
