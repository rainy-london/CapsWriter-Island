//! Configuration loading and persistence alongside the executable.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IslandConfig {
    // --- Mode & Standalone ASR settings (v1.0) ---
    /// `"standalone"` (built-in Rust ASR) or `"companion"` (legacy CapsWriter-Offline log HUD)
    pub app_mode: String,
    /// Active built-in ASR model ID (e.g. `"qwen3-asr-1.7b-q5"`, `"sensevoice-small"`)
    pub active_model: String,
    /// Model download mirror: `"mirror"` (HF-Mirror / domestic), `"huggingface"`, or `"github"`
    pub model_mirror: String,
    /// Enable GPU acceleration (DirectML for ONNX + Vulkan for llama.cpp)
    pub use_gpu: bool,
    /// Global recording hotkey name (e.g. `"caps_lock"`, `"ralt"`, `"x2"`)
    pub hotkey: String,
    /// `true` = press-and-hold to record; `false` = click once to start, click again to stop
    pub hold_mode: bool,
    /// Suppress hotkey on long press (short tap < 300ms passes through)
    pub suppress_hotkey: bool,
    /// `false` = direct Unicode SendInput; `true` = Ctrl+V clipboard paste with restore
    pub paste_mode: bool,
    /// Process names that always use clipboard paste instead of SendInput
    pub paste_apps: Vec<String>,
    /// Trailing punctuation characters stripped on short utterances
    pub trash_punc: String,
    /// Max char length threshold for stripping trailing punctuation (0 = disabled)
    pub trash_punc_thresh: usize,
    /// Convert Chinese spoken numbers to Arabic numerals (ITN)
    pub enable_itn: bool,
    /// Enable phoneme RAG hotword replacement (`hot.txt`)
    pub enable_hotwords: bool,
    /// Phoneme similarity threshold for hotword replacement (0.0..=1.0)
    pub hotword_thresh: f32,
    /// Enable regex rule replacement (`hot-rule.txt`)
    pub enable_hot_rules: bool,
    /// Recognition language (`"auto"`, `"zh"`, `"en"`, `"ja"`, etc.)
    pub asr_language: String,
    /// Optional prompt context words for Qwen3-ASR
    pub asr_context: String,

    // --- UI & HUD settings ---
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
    pub hotkey_label: String,

    // --- Legacy Companion mode settings (CapsWriter-Offline) ---
    pub capswriter_dir: String,
    pub log_file: String,
    pub auto_launch_capswriter: bool,
    pub enable_udp_listener: bool,
    pub udp_listen_port: u16,
    pub enable_udp_control: bool,
    pub udp_control_host: String,
    pub udp_control_port: u16,
}

impl Default for IslandConfig {
    fn default() -> Self {
        Self {
            app_mode: "standalone".to_string(),
            active_model: "qwen3-asr-1.7b-q5".to_string(),
            model_mirror: "mirror".to_string(),
            use_gpu: true,
            hotkey: "caps_lock".to_string(),
            hold_mode: true,
            suppress_hotkey: true,
            paste_mode: false,
            paste_apps: vec![
                "WeiXin.exe".to_string(),
                "WeChat.exe".to_string(),
                "Telegram.exe".to_string(),
            ],
            trash_punc: "，。,.".to_string(),
            trash_punc_thresh: 8,
            enable_itn: true,
            enable_hotwords: true,
            hotword_thresh: 0.85,
            enable_hot_rules: true,
            asr_language: "auto".to_string(),
            asr_context: String::new(),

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
            hotkey_label: String::new(),

            capswriter_dir: String::new(),
            log_file: String::new(),
            auto_launch_capswriter: false,
            enable_udp_listener: false,
            udp_listen_port: 6017,
            enable_udp_control: false,
            udp_control_host: "127.0.0.1".to_string(),
            udp_control_port: 6018,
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

    pub fn base_dir_for(config_path: &Path) -> PathBuf {
        config_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(Self::app_dir)
    }

    pub fn history_path_for(config_path: &Path) -> PathBuf {
        Self::base_dir_for(config_path).join("history.json")
    }

    pub fn hot_path_for(config_path: &Path) -> PathBuf {
        Self::base_dir_for(config_path).join("hot.txt")
    }

    pub fn hot_rule_path_for(config_path: &Path) -> PathBuf {
        Self::base_dir_for(config_path).join("hot-rule.txt")
    }

    pub fn models_dir_for(config_path: &Path) -> PathBuf {
        Self::base_dir_for(config_path).join("models")
    }

    pub fn runtime_dir_for(config_path: &Path) -> PathBuf {
        let base = Self::base_dir_for(config_path);
        let rt = base.join("runtime");
        if rt.is_dir() {
            rt
        } else {
            let exe_rt = Self::app_dir().join("runtime");
            if exe_rt.is_dir() {
                exe_rt
            } else {
                rt
            }
        }
    }

    pub fn is_standalone(&self) -> bool {
        self.app_mode != "companion"
    }

    pub fn display_hotkey(&self) -> String {
        if !self.hotkey_label.is_empty() {
            return self.hotkey_label.clone();
        }
        format_hotkey_label(&self.hotkey)
    }

    pub fn load(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match fs::read_to_string(path) {
            Ok(content) => {
                let clean = content.trim_start_matches('\u{feff}');
                serde_json::from_str(clean).unwrap_or_default()
            }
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

pub fn format_hotkey_label(key: &str) -> String {
    match key.trim().to_ascii_lowercase().as_str() {
        "caps_lock" | "capslock" => "Caps".to_string(),
        "x1" => "M4".to_string(),
        "x2" => "M5".to_string(),
        "alt_gr" | "ralt" => "RAlt".to_string(),
        "ctrl_r" | "rctrl" => "RCtrl".to_string(),
        "shift_r" | "rshift" => "RShift".to_string(),
        "space" => "Space".to_string(),
        "" => "Caps".to_string(),
        other => other.to_ascii_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_load_handles_utf8_bom_cleanly() {
        let p = std::env::temp_dir().join(format!("cw_cfg_bom_{}.json", std::process::id()));
        let json_with_bom = "\u{feff}{\"hotkey\":\"f4\",\"hold_mode\":false,\"theme\":\"light\"}\n";
        fs::write(&p, json_with_bom).unwrap();
        let cfg = IslandConfig::load(&p);
        let _ = fs::remove_file(&p);
        assert_eq!(cfg.hotkey, "f4");
        assert!(!cfg.hold_mode);
        assert_eq!(cfg.theme, "light");
    }
}
