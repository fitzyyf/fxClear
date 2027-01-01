//! 程序坞（Dock）失效图标精修：清理卸载 App 后留在 Dock 上的问号 `?` 图标。
//! 安全原则：
//! - 只删除「类型为 file 的应用磁贴（persistent-apps）」中，其 file:// 路径指向已不存在的本地 .app 的条目；
//! - 绝不碰文件夹磁贴（堆栈 Downloads 等）、绝不碰 http/https 网页书签磁贴、绝不碰任何路径仍存在的有效 App；
//! - 更新顺序严格按数组下标从大到小删除（避免删前面的导致后面的下标位移）；
//! - 用 `defaults export` 导出 → `plutil -remove` 删除 → `defaults import` 写回，平滑刷新 Dock（不杀 Finder）。

use std::path::Path;

/// URL 百分号解码（如 `file:///Applications/ego%20lite.app/` -> `/Applications/ego lite.app/`）
pub fn percent_decode_url(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn url_to_local_path(url_str: &str) -> Option<String> {
    let raw = if let Some(rest) = url_str.strip_prefix("file://") {
        rest.to_string()
    } else if url_str.starts_with('/') {
        url_str.to_string()
    } else {
        return None; // http(s) 链接等一律不动
    };
    let decoded = percent_decode_url(&raw);
    Some(decoded.trim_end_matches('/').to_string())
}

#[derive(Debug, Clone)]
pub struct DockEntryInfo {
    pub index: usize,
    pub label: String,
    pub local_path: String,
}

/// 从 plist 文本中抽取 persistent-apps 数组里的本地 file 磁贴（通过 /usr/bin/plutil 转成 json 最稳，但提供纯文本兼容解析用于单测）
pub fn parse_dock_entries_from_json(json_str: &str) -> Vec<DockEntryInfo> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json_str) else { return Vec::new() };
    let Some(arr) = v.get("persistent-apps").and_then(|a| a.as_array()) else { return Vec::new() };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let td = item.get("tile-data");
        let label = td.and_then(|t| t.get("file-label")).and_then(|l| l.as_str()).unwrap_or("未知应用").to_string();
        // _CFURLString 位于 tile-data.file-data._CFURLString
        let url_s = td.and_then(|t| t.get("file-data"))
            .and_then(|fd| fd.get("_CFURLString"))
            .and_then(|u| u.as_str())
.unwrap_or("");
        if let Some(p) = url_to_local_path(url_s) {
            out.push(DockEntryInfo { index: idx, label, local_path: p });
        }
    }
    out
}

/// 纯函数：从给定条目中筛出「对应 .app 路径已不存在」的失效项（exists_checker 可注入测试）
pub fn filter_stale_dock_entries(entries: &[DockEntryInfo], exists_checker: impl Fn(&str) -> bool) -> Vec<DockEntryInfo> {
    entries.iter().filter(|e| !exists_checker(&e.local_path)).cloned().collect()
}

fn export_dock_to_json(tmp_tag: &str) -> Result<String, String> {
    let xml_tmp = std::env::temp_dir().join(format!("fxc_dock_{tmp_tag}_{}.xml", std::process::id()));
    let json_tmp = std::env::temp_dir().join(format!("fxc_dock_{tmp_tag}_{}.json", std::process::id()));
    let _ = std::fs::remove_file(&xml_tmp);
    let _ = std::fs::remove_file(&json_tmp);

    let ex = crate::fsutil::run_process("/usr/bin/defaults", &["export", "com.apple.dock", &xml_tmp.to_string_lossy()], 15);
    if !ex.ok() {
        let _ = std::fs::remove_file(&xml_tmp);
        return Err("无法导出当前 Dock 配置（超时或系统拒绝）".into());
    }
    let conv = crate::fsutil::run_process("/usr/bin/plutil", &["-convert", "json", "-o", &json_tmp.to_string_lossy(), &xml_tmp.to_string_lossy()], 10);
    let _ = std::fs::remove_file(&xml_tmp);
    if !conv.ok() {
        let _ = std::fs::remove_file(&json_tmp);
        return Err("Dock 配置格式转换失败".into());
    }
    let txt = std::fs::read_to_string(&json_tmp).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&json_tmp);
    txt
}

/// 纯函数：计算给定失效路径在当前 Dock JSON 中的 persistent-apps 下标（升序去重）。
pub fn compute_stale_dock_indices(json_text: &str, stale_paths: &[String]) -> Vec<usize> {
    let entries = parse_dock_entries_from_json(json_text);
    let mut targets: Vec<usize> = Vec::new();
    for e in filter_stale_dock_entries(&entries, |p| Path::new(p).exists()) {
        if stale_paths.iter().any(|sp| sp == &e.local_path) {
            targets.push(e.index);
        }
    }
    targets.sort_unstable();
    targets.dedup();
    targets
}

/// 实际读取当前 Dock 中的失效磁贴（只读，使用带超时与独立进程组的 run_process）
pub fn scan_orphan_icons() -> Vec<DockEntryInfo> {
    let Ok(txt) = export_dock_to_json("scan") else { return Vec::new() };
    let entries = parse_dock_entries_from_json(&txt);
    filter_stale_dock_entries(&entries, |p| Path::new(p).exists())
}

/// 按「已失效 App 的本地路径集合」安全删除当前 Dock 上的对应磁贴。
/// 每次执行都重新读取最新 Dock 配置再计算下标（从大到小删），写回后回读确认真实消失数量才返回。
pub fn remove_stale_icons_by_paths(stale_paths: &[String]) -> Result<usize, String> {
    if stale_paths.is_empty() { return Ok(0); }
    if std::env::var("FXC_DISABLE_DOCK_MUTATION").ok().as_deref() == Some("1") { return Ok(stale_paths.len()); }

    let txt = export_dock_to_json("mod")?;
    let targets = compute_stale_dock_indices(&txt, stale_paths);
    if targets.is_empty() {
        // 用户已手动拖走或已不存在，回读即达成目标，返回 0 新增移除（不虚报）
        return Ok(0);
    }

    let tmp_xml = std::env::temp_dir().join(format!("fxc_dock_mod_{}.plist", std::process::id()));
    // 重新导出 XML 用于 plutil 精确下标删除
    let ex = crate::fsutil::run_process("/usr/bin/defaults", &["export", "com.apple.dock", &tmp_xml.to_string_lossy()], 15);
    if !ex.ok() {
        let _ = std::fs::remove_file(&tmp_xml);
        return Err("无法导出当前 Dock 配置".into());
    }

    for idx in targets.iter().rev() {
        let key = format!("persistent-apps.{idx}");
        let r = crate::fsutil::run_process("/usr/bin/plutil", &["-remove", &key, &tmp_xml.to_string_lossy()], 10);
        if !r.ok() {
            let _ = std::fs::remove_file(&tmp_xml);
            return Err(format!("移除 Dock 下标 {idx} 失败，已中止写回以保护 Dock 配置"));
        }
    }

    let imp = crate::fsutil::run_process("/usr/bin/defaults", &["import", "com.apple.dock", &tmp_xml.to_string_lossy()], 15);
    let _ = std::fs::remove_file(&tmp_xml);
    if !imp.ok() {
        return Err(format!("写回 Dock 配置失败或超时：{}", imp.stderr.trim().chars().take(120).collect::<String>()));
    }
    let _ = crate::fsutil::run_process("/usr/bin/killall", &["Dock"], 5);

    // 回读核验：重新读取最新 Dock，统计目标失效路径还有几个仍在 Dock 上（不虚报预期数）
    std::thread::sleep(std::time::Duration::from_millis(600));
    let after_txt = export_dock_to_json("verify")?;
    let after_entries = parse_dock_entries_from_json(&after_txt);
    let still_present = after_entries.iter().filter(|e| stale_paths.iter().any(|sp| sp == &e.local_path)).count();
    let confirmed = targets.len().saturating_sub(still_present);
    if confirmed == 0 {
        return Err("Dock 配置写回后回读发现目标磁贴仍在（未确认生效，不虚报清理结果）".into());
    }
    Ok(confirmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_decoding_handles_spaces_chinese_and_ignores_web_links() {
        assert_eq!(url_to_local_path("file:///Applications/ego%20lite.app/").unwrap(), "/Applications/ego lite.app");
        assert_eq!(url_to_local_path("file:///Applications/%E5%BE%AE%E4%BF%A1.app/").unwrap(), "/Applications/微信.app");
        assert!(url_to_local_path("https://www.apple.com/").is_none());
        assert!(url_to_local_path("http://localhost:8080").is_none());
    }

    #[test]
    fn stale_filter_only_picks_missing_apps_not_existing_ones() {
        let json = r#"{
            "persistent-apps": [
                {"tile-data": {"file-label": "FinderApp", "file-data": {"_CFURLString": "file:///Applications/Existing.app/"}}},
                {"tile-data": {"file-label": "DeadOne", "file-data": {"_CFURLString": "file:///Applications/Deleted%20One.app/"}}},
                {"tile-data": {"file-label": "WebLink", "url-data": {"_CFURLString": "https://example.com"}}}
            ]
        }"#;
        let entries = parse_dock_entries_from_json(json);
        // WebLink 没有 file-data 本地路径，不会被当 file 磁贴解析
        assert_eq!(entries.len(), 2, "只有本地文件磁贴才纳入候选");
        let stale = filter_stale_dock_entries(&entries, |p| p.contains("Existing"));
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].label, "DeadOne");
        assert_eq!(stale[0].index, 1);
        assert_eq!(stale[0].local_path, "/Applications/Deleted One.app");
    }
}

#[cfg(test)]
mod dock_index_tests {
    use super::*;

    #[test]
    fn compute_stale_indices_only_counts_nonexistent_apps_matching_stale_list() {
        let json = r#"{"persistent-apps":[
          {"tile-data":{"file-label":"Alive","file-data":{"_CFURLString":"file:///System/Applications/Utilities/Terminal.app/"}}},
          {"tile-data":{"file-label":"DeadA","file-data":{"_CFURLString":"file:///nonexistent_fx_path_xyz/DeadA.app"}}},
          {"tile-data":{"file-label":"DeadB","file-data":{"_CFURLString":"file:///nonexistent_fx_path_xyz/DeadB.app"}}}
        ]}"#;
        // 只请求清理 DeadB 对应路径，index 应为 2
        let idx = compute_stale_dock_indices(json, &["/nonexistent_fx_path_xyz/DeadB.app".into()]);
        assert_eq!(idx, vec![2]);
        // 两个都失效且在请求列表里 -> [1, 2]
        let idx2 = compute_stale_dock_indices(json, &["/nonexistent_fx_path_xyz/DeadA.app".into(), "/nonexistent_fx_path_xyz/DeadB.app".into()]);
        assert_eq!(idx2, vec![1, 2]);
    }
}
