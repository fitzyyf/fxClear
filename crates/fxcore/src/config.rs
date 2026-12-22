use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::safety::home_dir;

fn d_theme_mode() -> u8 { 2 }
fn d_accent() -> u32 { 0x0d9488 }
fn d_spotlight() -> bool { true }
fn d_docker_hours() -> u32 { 24 }
fn d_theme_preset() -> String { "tundra".to_string() }
fn d_font_preset() -> String { "source_han".to_string() }
fn d_font_scale() -> u32 { 100 }
fn d_font_base_size() -> u32 { 13 }
fn d_sidebar_width() -> u32 { 208 }
fn d_apps_list_width() -> u32 { 316 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "d_theme_mode")]
    pub theme_mode: u8,
    #[serde(default = "d_accent")]
    pub accent_hex: u32,
    #[serde(default)]
    pub default_permanent: bool,
    #[serde(default)]
    pub default_mode: u8, // 0=保险箱暂存 1=移废纸篓 2=彻底删除
    #[serde(default = "d_spotlight")]
    pub scan_use_spotlight: bool,
    #[serde(default = "d_docker_hours")]
    pub docker_until_hours: u32,
    #[serde(default)]
    pub proc_auto_refresh: bool,
    #[serde(default = "d_theme_preset")]
    pub theme_preset: String,
    #[serde(default)]
    pub use_custom_accent: bool,
    #[serde(default = "d_font_preset")]
    pub font_preset: String,
    #[serde(default)]
    pub custom_font_name: String,
    #[serde(default = "d_font_scale")]
    pub font_scale: u32,
    #[serde(default = "d_font_base_size")]
    pub font_base_size: u32,
    #[serde(default = "d_sidebar_width")]
    pub sidebar_width: u32,
    #[serde(default = "d_apps_list_width")]
    pub apps_list_width: u32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme_mode: 2,
            accent_hex: 0xA5B4FC,
            default_permanent: false,
            default_mode: 0,
            scan_use_spotlight: true,
            docker_until_hours: 24,
            proc_auto_refresh: false,
            theme_preset: d_theme_preset(),
            use_custom_accent: false,
            font_preset: d_font_preset(),
            custom_font_name: String::new(),
            font_scale: d_font_scale(),
            font_base_size: d_font_base_size(),
            sidebar_width: d_sidebar_width(),
            apps_list_width: d_apps_list_width(),
        }
    }
}

impl AppConfig {
    pub fn appearance_sync(&mut self) {
        self.theme_mode = match self.theme_preset.as_str() {
            "tundra_light" => 1,
            "tundra" => 2,
            _ => self.theme_mode,
        };
    }
}

pub fn config_file() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/config.json")
}

pub fn load_config() -> AppConfig {
    fs::read_to_string(config_file())
        .ok()
        .and_then(|s| serde_json::from_str::<AppConfig>(&s).ok())
        .unwrap_or_default()
}

pub fn save_config(cfg: &AppConfig) -> std::io::Result<()> {
    let path = config_file();
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let text = serde_json::to_string_pretty(cfg).unwrap_or_default();
    fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_and_partial_json_fallback() {
        let cfg: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.accent_hex, 0x0d9488);
        assert!(!cfg.default_permanent);
        assert!(cfg.scan_use_spotlight);
        assert_eq!(cfg.docker_until_hours, 24);
        let partial: AppConfig = serde_json::from_str("{\"default_permanent\": true, \"accent_hex\": 1193046}").unwrap();
        assert!(partial.default_permanent);
        assert_eq!(partial.accent_hex, 0x123456);
        assert!(partial.scan_use_spotlight);
    }
}
