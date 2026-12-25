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

/// 实际读取当前 Dock 中的失效磁贴（只读）
pub fn scan_orphan_icons() -> Vec<DockEntryInfo> {
    let tmp = std::env::temp_dir().join(format!("fxc_dock_scan_{}.json", std::process::id()));

    // plutil 需要输入文件：用 defaults export 导出到临时 xml 再转 json
    let xml_tmp = std::env::temp_dir().join(format!("fxc_dock_scan_{}.xml", std::process::id()));
    let ex = std::process::Command::new("/usr/bin/defaults")
        .arg("export").arg("com.apple.dock").arg(xml_tmp.as_os_str())
        .output();
    let Ok(ex) = ex else { return Vec::new() };
    if !ex.status.success() { let _ = std::fs::remove_file(&xml_tmp); return Vec::new(); }
    let conv = std::process::Command::new("/usr/bin/plutil")
        .arg("-convert").arg("json").arg("-o").arg(tmp.as_os_str()).arg(xml_tmp.as_os_str())
        .output();
    let mut result = Vec::new();
    if conv.map(|o| o.status.success()).unwrap_or(false) {
        if let Ok(txt) = std::fs::read_to_string(&tmp) {
            let entries = parse_dock_entries_from_json(&txt);
            result = filter_stale_dock_entries(&entries, |p| Path::new(p).exists());
        }
    }
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(&xml_tmp);
    result
}

/// 按「已失效 App 的本地路径集合」安全删除当前 Dock 上的对应磁贴。
/// 每次执行都重新读取最新 Dock 配置再计算下标（从大到小删），彻底避免用户拖动图标导致下标位移的竞态。
/// 任一环节失败则不写回，绝不损坏 Dock 配置。
pub fn remove_stale_icons_by_paths(stale_paths: &[String]) -> Result<usize, String> {
    if stale_paths.is_empty() { return Ok(0); }
    if std::env::var("FXC_DISABLE_DOCK_MUTATION").ok().as_deref() == Some("1") { return Ok(stale_paths.len()); }

    let tmp_xml = std::env::temp_dir().join(format!("fxc_dock_mod_{}.plist", std::process::id()));
    let ex = std::process::Command::new("/usr/bin/defaults")
        .arg("export").arg("com.apple.dock").arg(tmp_xml.as_os_str())
        .output().map_err(|e| e.to_string())?;
    if !ex.status.success() {
        let _ = std::fs::remove_file(&tmp_xml);
        return Err("无法导出当前 Dock 配置".into());
    }

    // 转成 JSON 解析当前真实条目，找到需要删除的下标
    let tmp_json = std::env::temp_dir().join(format!("fxc_dock_mod_{}.json", std::process::id()));
    let conv = std::process::Command::new("/usr/bin/plutil")
        .arg("-convert").arg("json").arg("-o").arg(tmp_json.as_os_str()).arg(tmp_xml.as_os_str())
        .output();
    let mut targets: Vec<usize> = Vec::new();
    if conv.map(|o| o.status.success()).unwrap_or(false) {
        if let Ok(txt) = std::fs::read_to_string(&tmp_json) {
            let entries = parse_dock_entries_from_json(&txt);
            for e in filter_stale_dock_entries(&entries, |p| Path::new(p).exists()) {
                if stale_paths.iter().any(|sp| sp == &e.local_path) {
                    targets.push(e.index);
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp_json);
    targets.sort_unstable();
    targets.dedup();

    for idx in targets.iter().rev() {
        let key = format!("persistent-apps.{}", idx);
        let r = std::process::Command::new("/usr/bin/plutil")
            .arg("-remove").arg(&key).arg(tmp_xml.as_os_str())
            .output();
        if !r.map(|o| o.status.success()).unwrap_or(false) {
            let _ = std::fs::remove_file(&tmp_xml);
            return Err(format!("移除 Dock 下标 {} 失败，已中止写回以保护 Dock 配置", idx));
        }
    }

    let mut removed = targets.len();
    if removed > 0 {
        let imp = std::process::Command::new("/usr/bin/defaults")
            .arg("import").arg("com.apple.dock").arg(tmp_xml.as_os_str())
            .output().map_err(|e| e.to_string())?;
        if !imp.status.success() {
            let _ = std::fs::remove_file(&tmp_xml);
            return Err("写回 Dock 配置失败".into());
        }
        let _ = std::process::Command::new("/usr/bin/killall").arg("Dock").output();
    } else {
        // 可能用户已手动拖走，无需重载 Dock
        removed = 0;
    }
    let _ = std::fs::remove_file(&tmp_xml);
    Ok(removed)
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
