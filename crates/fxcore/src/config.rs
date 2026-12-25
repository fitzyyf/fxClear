use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::safety::home_dir;

fn d_warm_animations() -> bool { true }
fn d_theme_mode() -> u8 { 0 }
fn d_accent() -> u32 { 0x0d9488 }
fn d_spotlight() -> bool { true }
fn d_docker_hours() -> u32 { 24 }
fn d_theme_preset() -> String { "warm".to_string() }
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
    #[serde(default = "d_warm_animations")]
    pub warm_animations: bool,
    /// 保险箱自动过期清理天数：0 = 不自动清理（默认），否则 30/90/180 天自动彻底释放过期批次
    #[serde(default)]
    pub vault_auto_purge_days: u32,
    /// 磁盘水位自洁守护：可用空间低于阈值时自动清理安全纯下载缓存（默认关闭，需用户主动开启）
    #[serde(default)]
    pub auto_guard_enabled: bool,
    #[serde(default = "d_auto_guard_gb")]
    pub auto_guard_min_free_gb: u32,
}
fn d_auto_guard_gb() -> u32 { 50 }

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme_mode: 0,
            accent_hex: 0xD97745,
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
            warm_animations: true,
            vault_auto_purge_days: 0,
            auto_guard_enabled: false,
            auto_guard_min_free_gb: 50,
        }
    }
}

impl AppConfig {
    /// 切换主题预设时不再覆盖用户选择的「跟随系统 / 浅色 / 深色」外观模式
    pub fn appearance_sync(&mut self) {
        // theme_mode 始终保留用户的自主选择（0 跟随系统、1 浅色、2 深色）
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
        assert_eq!(cfg.theme_preset, "warm", "新默认主题应为温暖的晨光暖纸/暖炭炉火主题");
        assert_eq!(cfg.theme_mode, 0, "默认外观模式应为跟随系统");
        assert!(!cfg.default_permanent);
        assert!(cfg.scan_use_spotlight);
        assert_eq!(cfg.docker_until_hours, 24);
        let partial: AppConfig = serde_json::from_str("{\"default_permanent\": true, \"accent_hex\": 1193046}").unwrap();
        assert!(partial.default_permanent);
        assert_eq!(partial.accent_hex, 0x123456);
        assert!(partial.scan_use_spotlight);
    }
}
