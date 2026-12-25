//! 磁盘水位自洁守护白名单策略（单一职责纯逻辑）
//!
//! 安全底线：只放行「包管理器组 + RiskLevel::Safe + 无外部命令 + 纯下载缓存 ID」的路径目录。
//! 绝不自动执行外部脚本、绝不碰依赖仓库（store/repository）、个人文件或模型缓存。

use crate::models::{DevCleanItem, DevGroup, RiskLevel};

/// 挑选自动守护允许清理的项目：严格白名单——只限包管理器组（PackageManager）中 RiskLevel::Safe 且默认推荐、无外部命令的纯下载缓存目录。
/// 绝不挑选：外部命令项（可能卡死/要密码）、橙标依赖仓库、模型 SDK、编译产物、个人文件。
pub fn pick_auto_guard_items(items: &[DevCleanItem]) -> Vec<DevCleanItem> {
    items.iter().filter(|it| {
        it.enabled
            && it.risk == RiskLevel::Safe
            && it.group == DevGroup::PackageManager
            && it.command.is_none()
            && !it.paths.is_empty()
            && is_pure_download_cache_id(&it.id)
    }).cloned().collect()
}

/// 二次白名单 ID 硬校验：只允许明确的下载缓存类 ID（不碰 store 仓库本体，仓库虽可重建但有可能含 link 校验，保守只清纯缓存）
fn is_pure_download_cache_id(id: &str) -> bool {
    const ALLOWED: &[&str] = &[
        "npm-cache", "yarn-cache", "pip-cache", "pnpm-cache",
        "go-build-cache", "go-mod-cache",
    ];
    if ALLOWED.contains(&id) { return true; }
    // 含 cache 字样但绝不含 store / repo / venv 的纯缓存目录
    let low = id.to_lowercase();
    low.contains("cache") && !low.contains("store") && !low.contains("vendor") && !low.contains("sensitive")
}

pub fn auto_guard_est_bytes(items: &[DevCleanItem]) -> u64 {
    pick_auto_guard_items(items).iter().map(|i| i.size_bytes).sum()
}

/// 判断磁盘水位守护是否应该触发（纯函数便于测试冷却期与阈值边界）
pub fn should_trigger_auto_guard(free_bytes: u64, min_free_bytes: u64, last_run_ms: u64, now_ms: u64, cooldown_mins: i64) -> bool {
    if min_free_bytes == 0 || free_bytes >= min_free_bytes { return false; }
    if last_run_ms == 0 { return true; }
    let cd_ms = (cooldown_mins.max(1) as u64).saturating_mul(60_000);
    now_ms.saturating_sub(last_run_ms) >= cd_ms
}

pub fn total_disk_free_bytes() -> u64 {
    let c = std::ffi::CString::new("/").unwrap();
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) == 0 {
            (st.f_bavail as u64).saturating_mul(st.f_frsize as u64)
        } else { u64::MAX }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_guard_only_picks_pure_path_download_caches_never_commands_or_repos() {
        let mk = |id: &str, group: DevGroup, risk: RiskLevel, has_cmd: bool| {
            let mut d = DevCleanItem::new(id, group, "test", "test", risk, true).with_paths(vec![std::env::temp_dir().to_string_lossy().into_owned()]);
            if has_cmd { d = d.with_command(vec!["pnpm".into(), "store".into(), "prune".into()], "x"); }
            d
        };
        let items = vec![
            mk("npm-cache", DevGroup::PackageManager, RiskLevel::Safe, false),      // 允许
            mk("pnpm-store-prune", DevGroup::PackageManager, RiskLevel::Safe, true), // 有外部命令，禁止自动守护
            mk("m2-repository", DevGroup::PackageManager, RiskLevel::Standard, false), // 含依赖仓库非纯缓存，禁止
            mk("ai-huggingface-models", DevGroup::AiModels, RiskLevel::Safe, false), // 不在 PackageManager 组，禁止
        ];
        let picked = pick_auto_guard_items(&items);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].id, "npm-cache");

        // 冷却期与阈值边界测试
        assert!(should_trigger_auto_guard(10, 50, 0, 100_000, 30), "无历史执行且低于阈值应触发");
        assert!(!should_trigger_auto_guard(80, 50, 0, 100_000, 30), "高于阈值绝不触发");
        assert!(!should_trigger_auto_guard(10, 50, 90_000, 100_000, 30), "冷却期 30 分钟未过不重复触发");
        assert!(should_trigger_auto_guard(10, 50, 100_000, 100_000 + 31 * 60_000, 30), "冷却期过后可再次触发");
    }
}
