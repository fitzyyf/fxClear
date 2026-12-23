//! macOS 系统自带应用与系统更新检测：
//! - 系统自带应用（Safari、备忘录、日历、邮件、终端、信息等）随 `softwareupdate`（macOS / Safari 独立补丁）升级；
//! - App Store 应用若有 `mas` 则用 `mas outdated` 做精准版本比对；
//! - Sparkle 自更新应用（SUFeedURL）通过 appcast XML 真实比对最新版本号，只返回确实有新版本的项。

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use regex::Regex;

use crate::fsutil;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemUpdateCategory {
    MacOs,      // macOS 系统更新（同时更新 Safari 及所有内置应用）
    Safari,     // Safari 浏览器独立补丁
    DevTools,   // Command Line Tools for Xcode
    Other,      // 其他系统组件（固件/安全响应/辅助更新）
}

impl SystemUpdateCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::MacOs => "macOS 与内置应用",
            Self::Safari => "Safari 浏览器",
            Self::DevTools => "开发者工具 (CLT)",
            Self::Other => "系统组件",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SystemUpdateItem {
    pub label: String,       // softwareupdate --install 用的精确 Label
    pub title: String,       // 展示标题，如 "macOS Tahoe" / "Safari浏览器"
    pub version: String,
    pub size_bytes: u64,
    pub recommended: bool,
    pub restart_required: bool,
    pub category: SystemUpdateCategory,
}

#[derive(Debug, Clone, Default)]
pub struct SystemUpdateScanResult {
    pub items: Vec<SystemUpdateItem>,
    pub history: Vec<(String, String, String)>, // (名称, 版本, 日期)
    pub current_macos_version: String,
    pub current_build: String,
    pub current_safari_version: String,
    pub cached_only: bool, // 是否来自 --no-scan 缓存
}

pub fn current_macos_versions() -> (String, String) {
    if let Some(d) = fsutil::read_plist_dict("/System/Library/CoreServices/SystemVersion.plist") {
        let ver = d.get("ProductVersion").and_then(|v| v.as_string()).map(str::to_string).unwrap_or_else(|| "未知".into());
        let build = d.get("ProductBuildVersion").and_then(|v| v.as_string()).map(str::to_string).unwrap_or_default();
        return (ver, build);
    }
    let r = fsutil::run_process("/usr/bin/sw_vers", &[] as &[&str], 5);
    let mut ver = String::new();
    let mut build = String::new();
    for l in r.stdout.lines() {
        if let Some(v) = l.strip_prefix("ProductVersion:") { ver = v.trim().into(); }
        if let Some(b) = l.strip_prefix("BuildVersion:") { build = b.trim().into(); }
    }
    if ver.is_empty() { ver = "未知".into(); }
    (ver, build)
}

pub fn current_safari_version() -> String {
    for p in ["/Applications/Safari.app/Contents/Info.plist", "/System/Applications/Safari.app/Contents/Info.plist"] {
        if let Some(d) = fsutil::read_plist_dict(p) {
            if let Some(v) = d.get("CFBundleShortVersionString") {
                return v.as_string().map(str::to_string).unwrap_or_default();
            }
        }
    }
    String::new()
}

pub fn read_update_history() -> Vec<(String, String, String)> {
    let r = fsutil::run_process("/usr/sbin/softwareupdate", &["--history"], 8);
    parse_softwareupdate_history(&r.stdout)
}

/// 解析 `softwareupdate --history` 固定宽度输出，返回最近 5 条去重记录（最新在前）
pub fn parse_softwareupdate_history(text: &str) -> Vec<(String, String, String)> {
    let date_re = Regex::new(r"^\d{4}/\d{2}/\d{2}$").unwrap();
    let time_re = Regex::new(r"^\d{2}:\d{2}:\d{2}$").unwrap();
    let mut out: Vec<(String, String, String)> = Vec::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 || line.trim_start().starts_with("Display") || line.trim_start().starts_with("---") {
            continue;
        }
        let d = cols[cols.len() - 2];
        let t = cols[cols.len() - 1];
        if !date_re.is_match(d) || !time_re.is_match(t) { continue; }
        let ver = cols[cols.len() - 3];
        let name = cols[..cols.len() - 3].join(" ");
        if !out.iter().any(|(n, v, _)| n == &name && v == ver) {
            out.push((name, ver.to_string(), format!("{d} {t}")));
        }
    }
    out.reverse();
    out.truncate(5);
    out
}

fn extract_version_from_label(label: &str) -> String {
    // 取第一个后紧跟数字的 '-' 之后的版本段（忽略末尾 -24E246 之类的 Build 号）
    for (idx, _) in label.match_indices('-') {
        let rest = &label[idx + 1..];
        if rest.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            return rest.split('-').next().unwrap_or(rest).to_string();
        }
    }
    String::new()
}

fn classify_system_item(title: &str, label: &str) -> SystemUpdateCategory {
    let tl = title.to_lowercase();
    let ll = label.to_lowercase();
    if tl.starts_with("safari") || ll.starts_with("safari") {
        SystemUpdateCategory::Safari
    } else if tl.contains("command line tools") || ll.contains("command line tools") || tl.starts_with("xcode") {
        SystemUpdateCategory::DevTools
    } else if tl.starts_with("macos") || tl.starts_with("mac os") || ll.starts_with("macos") {
        SystemUpdateCategory::MacOs
    } else {
        SystemUpdateCategory::Other
    }
}

fn parse_size_kib_field(seg: &str) -> u64 {
    // 匹配 "Size: 125800KiB" 或纯数字 KiB 段
    let re = Regex::new(r"(\d+)\s*(KiB|KB|K|MiB|M|GiB|G)").unwrap();
    if let Some(c) = re.captures(seg) {
        let n: u64 = c[1].parse().unwrap_or(0);
        let unit = c[2].to_lowercase();
        let mul = match unit.as_str() {
            "mib" | "m" => 1024 * 1024,
            "gib" | "g" => 1024 * 1024 * 1024,
            _ => 1024, // KiB / KB / K
        };
        return n.saturating_mul(mul);
    }
    0
}

/// 解析 `softwareupdate --list` 输出（兼容现代 `* Label:` 多行式与传统单行 `* name-version, sizeK, restart` 格式）
pub fn parse_softwareupdate_list(text: &str) -> Vec<SystemUpdateItem> {
    let mut out: Vec<SystemUpdateItem> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("* Label:") {
            let label = rest.trim().trim_end_matches(',').to_string();
            let mut title = label.split('-').next().unwrap_or(&label).trim().to_string();
            let mut version = String::new();
            let mut size_bytes = 0u64;
            let mut recommended = false;
            let mut restart_required = false;

            // 同一 item 的后续详情行（直到下一个 * Label: 或非缩进行）
            let mut j = i + 1;
            while j < lines.len() {
                let nl = lines[j];
                if nl.trim_start().starts_with("* ") || (!nl.starts_with('\t') && !nl.starts_with(' ') && !nl.trim().is_empty()) {
                    break;
                }
                let nt = nl.trim();
                if nt.starts_with("Title:") || nt.contains("Version:") {
                    // 形如：Title: macOS Tahoe, Version: 26.3, Size: 5123123KiB, Recommended: YES, Action: restart,
                    for part in nt.split(',') {
                        let p = part.trim();
                        if let Some(v) = p.strip_prefix("Title:") {
                            title = v.trim().to_string();
                        } else if let Some(v) = p.strip_prefix("Version:") {
                            version = v.trim().to_string();
                        } else if p.starts_with("Size:") {
                            size_bytes = parse_size_kib_field(p);
                        } else if let Some(v) = p.strip_prefix("Recommended:") {
                            recommended = v.trim().eq_ignore_ascii_case("YES");
                        } else if let Some(v) = p.strip_prefix("Action:") {
                            let a = v.trim().to_lowercase();
                            restart_required = a.contains("restart") || a.contains("shutdown");
                        }
                    }
                }
                j += 1;
            }
            if version.is_empty() {
                // 从 label 末尾如 "macOS-15.3" / "Safari-18.2" 兜底提取版本
                version = extract_version_from_label(&label);
            }
            let category = classify_system_item(&title, &label);
            if !label.is_empty() && !out.iter().any(|x| x.label == label) {
                out.push(SystemUpdateItem { label, title, version, size_bytes, recommended, restart_required, category });
            }
            i = j;
            continue;
        } else if let Some(legacy) = t.strip_prefix("* ") {
            // 传统格式：* macOS Monterey-12.6.3, 1234567K, restart: ...
            let body = legacy.split(':').next().unwrap_or(legacy).trim();
            let parts: Vec<&str> = body.split(',').map(|s| s.trim()).collect();
            if !parts.is_empty() {
                let first = parts[0];
                let version = extract_version_from_label(first);
                let label = first.to_string();
                let title = label.split('-').next().unwrap_or(&label).to_string();
                let size_bytes = parts.iter().find(|p| p.ends_with('K') || p.ends_with("KiB")).map(|p| parse_size_kib_field(p)).unwrap_or(0);
                let restart_required = parts.iter().any(|p| p.to_lowercase().contains("restart"));
                let category = classify_system_item(&title, &label);
                out.push(SystemUpdateItem { label, title, version, size_bytes, recommended: true, restart_required, category });
            }
        }
        i += 1;
    }
    out
}

/// 联网扫描 softwareupdate（支持取消、进程组隔离杀树，超时 150 秒）
pub fn scan_softwareupdate_network(cancel: &Arc<AtomicBool>) -> Result<Vec<SystemUpdateItem>, String> {
    run_softwareupdate_list(cancel, false, 150)
}

/// 读取上次缓存的扫描结果（--no-scan，秒级返回）
pub fn scan_softwareupdate_cached() -> Result<Vec<SystemUpdateItem>, String> {
    let cancel = AtomicBool::new(false);
    run_softwareupdate_list(&cancel, true, 15)
}

fn run_softwareupdate_list(cancel: &AtomicBool, no_scan: bool, timeout_secs: u64) -> Result<Vec<SystemUpdateItem>, String> {
    use std::io::Read;
    use std::sync::Mutex;
    let mut cmd = Command::new("/usr/sbin/softwareupdate");
    cmd.arg("--list");
    if no_scan { cmd.arg("--no-scan"); }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("启动 softwareupdate 失败：{e}"))?;
    let pgid = child.id() as i32;

    let out_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let err_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    if let Some(mut out) = child.stdout.take() {
        let ob = Arc::clone(&out_buf);
        std::thread::spawn(move || {
            let mut c = [0u8; 4096];
            loop {
                match out.read(&mut c) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => { if let Ok(mut g) = ob.lock() { g.extend_from_slice(&c[..n]); } }
                }
            }
        });
    }
    if let Some(mut err) = child.stderr.take() {
        let eb = Arc::clone(&err_buf);
        std::thread::spawn(move || {
            let mut c = [0u8; 4096];
            loop {
                match err.read(&mut c) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => { if let Ok(mut g) = eb.lock() { g.extend_from_slice(&c[..n]); } }
                }
            }
        });
    }

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if cancel.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(timeout_secs) {
                    unsafe { libc::kill(-pgid, libc::SIGKILL); }
                    let _ = child.kill();
                    let _ = child.wait();
                    let is_cancel = cancel.load(Ordering::Relaxed);
                    return Err(if is_cancel { "已取消系统更新检查".into() } else { "系统更新检查超时（网络较慢，可稍后重试）".into() });
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(format!("查询进程状态失败：{e}")),
        }
    }
    std::thread::sleep(Duration::from_millis(40)); // 给读取线程排空最后字节
    let out = out_buf.lock().map(|g| String::from_utf8_lossy(&g).into_owned()).unwrap_or_default();
    let err = err_buf.lock().map(|g| String::from_utf8_lossy(&g).into_owned()).unwrap_or_default();
    let items = parse_softwareupdate_list(&format!("{out}\n{err}"));
    Ok(items)
}

// ===================== App Store (mas) 精准版本比对 =====================

#[derive(Debug, Clone, PartialEq)]
pub struct MasOutdatedItem {
    pub adam_id: String,
    pub name: String,
    pub current_version: String,
    pub latest_version: String,
}

pub fn find_mas_executable() -> Option<String> {
    fsutil::find_executable("mas")
}

/// 解析 `mas outdated` 输出，例如：`497799835 Xcode (15.2 -> 16.1)` 或 `409183694 Keynote (12.0 -> 13.2)`
pub fn parse_mas_outdated(text: &str) -> Vec<MasOutdatedItem> {
    let re = Regex::new(r"^\s*(\d+)\s+(.+?)\s*\(([^()]+)\s*->\s*([^()]+)\)\s*$").unwrap();
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(c) = re.captures(line.trim()) {
            out.push(MasOutdatedItem {
                adam_id: c[1].to_string(),
                name: c[2].trim().to_string(),
                current_version: c[3].trim().to_string(),
                latest_version: c[4].trim().to_string(),
            });
        }
    }
    out
}

/// 若本机安装了 mas，运行 `mas outdated` 返回真实过期项；未安装 mas 返回 None
pub fn check_mas_outdated() -> Option<Result<Vec<MasOutdatedItem>, String>> {
    let exe = find_mas_executable()?;
    let r = fsutil::run_process(&exe, &["outdated"], 45);
    if r.ok() || r.stdout.contains("->") {
        Some(Ok(parse_mas_outdated(&r.stdout)))
    } else {
        Some(Err(format!("mas outdated 执行失败：{}", r.stderr.trim().chars().take(160).collect::<String>())))
    }
}

// ===================== Sparkle 自更新应用版本比对 =====================

#[derive(Debug, Clone, PartialEq)]
pub struct SparkleCandidate {
    pub name: String,
    pub path: String,
    pub bundle_id: String,
    pub current_version: String,
    pub feed_url: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SparkleOutdatedItem {
    pub name: String,
    pub path: String,
    pub bundle_id: String,
    pub current_version: String,
    pub latest_version: String,
    pub size_bytes: u64,
}

/// 提取 appcast XML 中所有 item 的版本号并选出语义上最大的版本号
pub fn parse_sparkle_latest_version(xml: &str) -> Option<String> {
    // 匹配 enclosure 上的 sparkle:shortVersionString="..." 或 sparkle:version="..."
    let re_short = Regex::new(r#"sparkle:shortVersionString\s*=\s*["']([^"']+)["']"#).unwrap();
    let re_ver = Regex::new(r#"sparkle:version\s*=\s*["']([^"']+)["']"#).unwrap();
    let mut versions: Vec<String> = Vec::new();
    for c in re_short.captures_iter(xml) {
        versions.push(c[1].trim().to_string());
    }
    if versions.is_empty() {
        for c in re_ver.captures_iter(xml) {
            versions.push(c[1].trim().to_string());
        }
    }
    versions.into_iter().filter(|v| !v.is_empty()).max_by(|a, b| compare_versions(a, b)).map(|s| s)
}

/// 数字段语义版本比较：a > b 返回 Greater
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let pa: Vec<u64> = a.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect();
    let pb: Vec<u64> = b.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(|s| s.parse().unwrap_or(0)).collect();
    let max_len = pa.len().max(pb.len());
    for i in 0..max_len {
        let va = pa.get(i).copied().unwrap_or(0);
        let vb = pb.get(i).copied().unwrap_or(0);
        if va != vb { return va.cmp(&vb); }
    }
    std::cmp::Ordering::Equal
}

pub fn version_is_newer(cur: &str, latest: &str) -> bool {
    if cur.trim().is_empty() || latest.trim().is_empty() { return false; }
    compare_versions(latest, cur) == std::cmp::Ordering::Greater
}

fn fetch_url_text(url: &str) -> Option<String> {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args(["-sSL", "--fail", "--max-time", "8", "--connect-timeout", "5"]);
    cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    if let Some(proxy) = crate::self_update::detect_system_proxy() {
        cmd.env("HTTPS_PROXY", &proxy).env("HTTP_PROXY", &proxy);
    }
    cmd.arg(url).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0);
    let mut child = cmd.spawn().ok()?;
    let out = child.stdout.take()?;
    let t = std::thread::spawn(move || {
        use std::io::Read;
        let mut buf = Vec::new();
        let mut r: Box<dyn std::io::Read> = Box::new(out);
        let mut c = [0u8; 8192];
        while let Ok(n) = r.read(&mut c) {
            if n == 0 { break; }
            buf.extend_from_slice(&c[..n]);
            if buf.len() > 2 * 1024 * 1024 { break; } // 最多读 2MB，防超大 feed
        }
        buf
    });
    let status = child.wait().ok()?;
    let buf = t.join().unwrap_or_default();
    if status.success() { String::from_utf8(buf).ok() } else { None }
}

/// 并发检查多个 Sparkle App 的 SUFeedURL，只返回确实有新版本的项
pub fn check_sparkle_outdated(candidates: Vec<SparkleCandidate>) -> Vec<SparkleOutdatedItem> {
    if candidates.is_empty() { return Vec::new(); }
    let chunk_size = (candidates.len() + 7) / 8; // 最多 8 并发
    let mut out = Vec::new();
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for chunk in candidates.chunks(chunk_size.max(1)) {
            let ch = chunk.to_vec();
            handles.push(s.spawn(move || {
                let mut local = Vec::new();
                for c in ch {
                    if let Some(xml) = fetch_url_text(&c.feed_url) {
                        if let Some(latest) = parse_sparkle_latest_version(&xml) {
                            if version_is_newer(&c.current_version, &latest) {
                                local.push(SparkleOutdatedItem {
                                    name: c.name, path: c.path, bundle_id: c.bundle_id,
                                    current_version: c.current_version, latest_version: latest,
                                    size_bytes: c.size_bytes,
                                });
                            }
                        }
                    }
                }
                local
            }));
        }
        for h in handles {
            if let Ok(mut l) = h.join() { out.append(&mut l); }
        }
    });
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 打开系统设置「软件更新」面板
pub fn open_system_software_update_settings() -> bool {
    let r = fsutil::run_process("/usr/bin/open", &["x-apple.systempreferences:com.apple.preferences.softwareupdate"], 10);
    r.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_modern_softwareupdate_list_handles_labels_details_and_sizes() {
        let text = "Software Update Tool\n\nFinding available software\nSoftware Update found the following new or updated software:\n\
* Label: Safari18.4-18.4\n\tTitle: Safari浏览器, Version: 18.4, Size: 152340KiB, Recommended: YES, Action: ,\n\
* Label: macOS Sequoia-15.4-24E246\n\tTitle: macOS Sequoia, Version: 15.4, Size: 14253600KiB, Recommended: YES, Action: restart,\n\
* Label: Command Line Tools for Xcode-16.3\n\tTitle: Command Line Tools for Xcode, Version: 16.3, Size: 845120KiB, Recommended: NO, Action: ,\n";
        let items = parse_softwareupdate_list(text);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].category, SystemUpdateCategory::Safari);
        assert_eq!(items[0].version, "18.4");
        assert_eq!(items[0].size_bytes, 152340 * 1024);
        assert!(items[0].recommended && !items[0].restart_required);

        assert_eq!(items[1].category, SystemUpdateCategory::MacOs);
        assert_eq!(items[1].title, "macOS Sequoia");
        assert_eq!(items[1].version, "15.4");
        assert!(items[1].restart_required, "Action: restart 必须识别为需要重启");
        assert_eq!(items[1].label, "macOS Sequoia-15.4-24E246");

        assert_eq!(items[2].category, SystemUpdateCategory::DevTools);
        assert!(!items[2].recommended);
    }

    #[test]
    fn parse_up_to_date_and_legacy_softwareupdate_text() {
        let up_to_date = "Software Update Tool\n\nFinding available software\nNo new software available.\n";
        assert!(parse_softwareupdate_list(up_to_date).is_empty());

        let legacy = "* macOS Monterey-12.6.5-21G531, 2923410K, restart: macOS\n* Safari-16.4, 145210K: Safari\n";
        let items = parse_softwareupdate_list(legacy);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].version, "12.6.5");
        assert!(items[0].restart_required);
    }

    #[test]
    fn parse_history_dedups_and_sorts_latest() {
        let h = "Display Name                                       Version    Date                  \n\
------------                                       -------    ----                  \n\
macOS 26.3                                         26.3       2026/02/12 11:00:00   \n\
Command Line Tools for Xcode                       16.3       2026/04/01 10:40:00   \n\
Command Line Tools for Xcode                       16.3       2026/04/01 10:41:00   \n";
        let out = parse_softwareupdate_history(h);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], ("Command Line Tools for Xcode".into(), "16.3".into(), "2026/04/01 10:40:00".into()));
    }

    #[test]
    fn mas_outdated_and_sparkle_version_parsing_and_numeric_compare() {
        let mas_text = "497799835 Xcode (15.2 -> 16.1)\n409183694 Keynote (13.1 -> 14.0)\nBad line\n";
        let m = parse_mas_outdated(mas_text);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].current_version, "15.2");
        assert_eq!(m[0].latest_version, "16.1");

        let xml = r#"<rss><channel><item><enclosure sparkle:version="121" sparkle:shortVersionString="1.10.2"/></item><item><enclosure sparkle:version="120" sparkle:shortVersionString="1.9.9"/></item></channel></rss>"#;
        assert_eq!(parse_sparkle_latest_version(xml), Some("1.10.2".into()));
        assert!(version_is_newer("1.9.9", "1.10.2"), "语义版本必须按数字比，1.10.2 > 1.9.9");
        assert!(!version_is_newer("1.10.2", "1.10.2"), "同版本不应提示更新");
        assert!(!version_is_newer("1.10.2", "1.9.9"), "本机更新不应误报新版本");
    }
}
