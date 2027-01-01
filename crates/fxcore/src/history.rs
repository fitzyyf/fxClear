use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use crate::models::{HistoryRecord, RemovalMode, RemovalReport};
use crate::safety::home_dir;

pub fn history_file() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/history.jsonl")
}

pub fn append_history(rec: &HistoryRecord) -> std::io::Result<()> {
    let path = history_file();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    let line = serde_json::to_string(rec).unwrap_or_default();
    writeln!(f, "{line}")
}

pub fn load_history() -> Vec<HistoryRecord> {
    let path = history_file();
    let Ok(text) = fs::read_to_string(path) else { return Vec::new() };
    let mut items: Vec<HistoryRecord> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<HistoryRecord>(l).ok())
        .collect();
    items.reverse();
    items.truncate(300);
    items
}

pub fn make_record(title: &str, mode: RemovalMode, report: &RemovalReport) -> HistoryRecord {
    let ts = crate::fsutil::now_timestamp();
    let id = format!("{}-{}", ts, std::process::id());
    HistoryRecord {
        id,
        timestamp: ts,
        date_text: crate::fsutil::format_local_datetime(ts),
        title: title.to_string(),
        mode: mode.label().to_string(),
        requested_count: report.requested_count,
        trashed_count: report.trashed_count,
        deleted_count: report.deleted_count,
        failed_count: report.failed_count,
        freed_bytes: report.freed_bytes,
        trashed_bytes: report.trashed_bytes,
        vault_stored_count: report.vault_stored_count,
        vault_stored_bytes: report.vault_stored_bytes,
        failures: report.failures.clone(),
    }
}

/// 删除指定 ID 的单条清理记录（只移除日志记录，不影响已删除/已入保险箱的文件）
pub fn delete_history_record(record_id: &str) -> std::io::Result<()> {
    // load_history 返回的是倒序（最新在前），写回文件时需恢复正序（旧在前新在后追加）
    let items = filter_records_remove(load_history(), record_id);
    write_all_history(&items)
}

/// 清空全部历史操作日志（不影响保险箱中暂存的文件）
pub fn clear_history() -> std::io::Result<()> {
    let path = history_file();
    if path.exists() {
        fs::write(path, "")?;
    }
    Ok(())
}

fn write_all_history(items: &[HistoryRecord]) -> std::io::Result<()> {
    write_all_history_to(&history_file(), items)
}

fn write_all_history_to(path: &std::path::Path, items: &[HistoryRecord]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut buf = String::new();
    for it in items {
        if let Ok(line) = serde_json::to_string(it) {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    // 先写临时文件再原子 rename，防止写入中途崩溃损坏日志
    let tmp = path.with_extension("jsonl.tmp");
    fs::write(&tmp, buf)?;
    fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn history_record_fields_support_unique_id() {
        // 验证历史记录结构具备唯一 id 可用于精确删除
        let r = super::make_record("test", crate::models::RemovalMode::Vault, &crate::models::RemovalReport::default());
        assert!(!r.id.is_empty());
        assert_eq!(r.title, "test");
    }
}

/// 纯函数：从当前倒序展示列表中移除指定 id，返回磁盘存储顺序（旧->新）的列表
pub fn filter_records_remove(current_newest_first: Vec<HistoryRecord>, record_id: &str) -> Vec<HistoryRecord> {
    let mut items: Vec<HistoryRecord> = current_newest_first.into_iter().filter(|r| r.id != record_id).collect();
    items.reverse();
    items
}

#[cfg(test)]
mod delete_tests {
    use super::*;

    #[test]
    fn filter_records_removes_only_target_id_and_keeps_others() {
        let mk = |id: &str, title: &str| HistoryRecord {
            id: id.into(), timestamp: 1, date_text: "2026".into(), title: title.into(),
            mode: "保险箱暂存".into(), requested_count: 1, trashed_count: 0, deleted_count: 1,
            failed_count: 0, freed_bytes: 10, trashed_bytes: 0, vault_stored_count: 0, vault_stored_bytes: 0, failures: vec![],
        };
        // 磁盘顺序: r1(最早), r2, r3(最新)；展示顺序是 r3, r2, r1
        let newest_first = vec![mk("r3", "最新"), mk("r2", "中间"), mk("r1", "最早")];
        let after_remove_r2 = filter_records_remove(newest_first, "r2");
        assert_eq!(after_remove_r2.len(), 2);
        assert_eq!(after_remove_r2[0].id, "r1");
        assert_eq!(after_remove_r2[1].id, "r3");
        assert_eq!(after_remove_r2[0].title, "最早");
    }
}

#[cfg(test)]
mod file_io_tests {
    use super::*;

    #[test]
    fn write_and_filter_history_on_real_temp_file() {
        let dir = std::env::temp_dir().join(format!("fxc-hist-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let fpath = dir.join("history.jsonl");

        let mk = |id: &str, title: &str| HistoryRecord {
            id: id.into(), timestamp: 1, date_text: "2026-12-22".into(), title: title.into(),
            mode: "保险箱暂存".into(), requested_count: 1, trashed_count: 0, deleted_count: 1,
            failed_count: 0, freed_bytes: 100, trashed_bytes: 0, vault_stored_count: 0, vault_stored_bytes: 0, failures: vec![],
        };
        let initial = vec![mk("A", "甲记录"), mk("B", "乙记录"), mk("C", "丙记录")];
        write_all_history_to(&fpath, &initial).unwrap();

        // 读回磁盘文本检查 3 条都在
        let text = fs::read_to_string(&fpath).unwrap();
        assert_eq!(text.lines().count(), 3);

        // 模拟删除 B：从展示顺序（倒序 C,B,A）移除 B 后写回 A,C 的正序
        let shown_newest_first = vec![initial[2].clone(), initial[1].clone(), initial[0].clone()];
        let filtered = filter_records_remove(shown_newest_first, "B");
        write_all_history_to(&fpath, &filtered).unwrap();

        let after = fs::read_to_string(&fpath).unwrap();
        assert_eq!(after.lines().count(), 2, "落盘文件应只剩 2 行");
        assert!(after.contains("甲记录") && after.contains("丙记录"));
        assert!(!after.contains("乙记录"), "已移除的乙记录不应还在文件中");

        // 模拟清空：文件清空为空字符串
        fs::write(&fpath, "").unwrap();
        assert_eq!(fs::read_to_string(&fpath).unwrap(), "");

        let _ = fs::remove_dir_all(&dir);
    }
}

/// 历史记录成功处理总项数（彻底删除 + 移入废纸篓 + 保险箱暂存）
pub fn ok_item_count(r: &crate::models::HistoryRecord) -> usize {
    r.deleted_count + r.trashed_count + r.vault_stored_count
}

/// 历史记录空间口径的诚实说明（区分真正释放磁盘、废纸篓待清倒与保险箱暂存，绝不把暂存混作已释放）
/// 纯函数：右侧体积栏短标签——只把真正物理释放的字节当数字展示，暂存/废纸篓显示状态词，避免把没释放的字节加起来误导用户
pub fn history_row_size_label(r: &crate::models::HistoryRecord) -> String {
    if r.mode == "结束进程" {
        return if r.deleted_count > 0 { "已结束".into() } else { "未结束".into() };
    }
    if r.mode == "重启应用" {
        return if r.deleted_count > 0 { "已重启".into() } else { "未重启".into() };
    }
    if r.mode == "网络设置" {
        return if r.deleted_count > 0 { "已生效".into() } else { "未变更".into() };
    }
    if r.mode == "路由器配置" {
        return if r.deleted_count > 0 { "已生效".into() } else { "未生效".into() };
    }
    if r.freed_bytes > 0 {
        crate::models::format_bytes(r.freed_bytes)
    } else if r.vault_stored_bytes > 0 {
        "已暂存".into()
    } else if r.trashed_bytes > 0 {
        "待清倒".into()
    } else {
        "—".into()
    }
}

pub fn space_summary_line(r: &crate::models::HistoryRecord) -> String {
    if r.mode == "结束进程" {
        return if r.deleted_count > 0 { "已成功结束目标进程".into() } else { "目标进程未结束，已保留现场".into() };
    }
    if r.mode == "重启应用" {
        return if r.deleted_count > 0 { "已完成优雅重启".into() } else { "重启未完成（未强杀应用）".into() };
    }
    if r.mode == "网络设置" {
        return if r.deleted_count > 0 { "网络设置已更新（可按快照还原）".into() } else { "网络设置未变更".into() };
    }
    if r.mode == "路由器配置" {
        return if r.deleted_count > 0 { "路由器配置已下发并回读/复测确认".into() } else { "路由器配置未生效，已如实回报原因".into() };
    }
    let mut parts = Vec::new();
    if r.freed_bytes > 0 { parts.push(format!("已释放磁盘 {}", crate::models::format_bytes(r.freed_bytes))); }
    if r.trashed_bytes > 0 { parts.push(format!("废纸篓待清倒 {}", crate::models::format_bytes(r.trashed_bytes))); }
    if r.vault_stored_bytes > 0 { parts.push(format!("保险箱暂存 {}（可还原）", crate::models::format_bytes(r.vault_stored_bytes))); }
    if parts.is_empty() {
        if ok_item_count(r) > 0 { "已处理（注销账本类操作不占文件体积）".to_string() } else { "本次无成功移除项".to_string() }
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod compat_tests {
    use super::*;

    #[test]
    fn legacy_history_line_without_vault_fields_still_loads_cleanly() {
        // 模拟 v0.6.0 旧版写入的 history.jsonl（没有 vault_stored_count / vault_stored_bytes）
        let legacy = r#"{"id":"1-1","timestamp":1766000000,"date_text":"2026-12-20 10:00:00","title":"旧版清理","mode":"彻底删除","requested_count":2,"trashed_count":0,"deleted_count":2,"failed_count":0,"freed_bytes":1024,"trashed_bytes":0,"failures":[]}"#;
        let r: HistoryRecord = serde_json::from_str(legacy).expect("老版本清理历史记录必须向后兼容无损反序列化");
        assert_eq!(r.deleted_count, 2);
        assert_eq!(r.freed_bytes, 1024);
        assert_eq!(r.vault_stored_count, 0);
        assert_eq!(r.vault_stored_bytes, 0);
        assert!(space_summary_line(&r).contains("已释放磁盘"));
    }
}
