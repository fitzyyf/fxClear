//! pkg 安装残留猎手（从零重写 · 单一职责 · 无中间模型转换层）
//!
//! 直接产出标准 `OrphanItem`：
//! - 主 App 已不在时，pkg 写入 `.app` 包外的隐藏文件 → `RemovalAction::Path`（逐项单文件清理，绝不整删共享目录）；
//! - 只剩死回执 → `RemovalAction::PkgutilForget`（走官方 `pkgutil --forget` 注销，`path` 保持为空字符串，不冒充文件路径）。
//!
//! 保护铁律：
//! 1. Apple 系统包一律不碰；Office 在装时所有 `com.microsoft.*`（授权守护、DFonts 字体、框架）一律保护；
//! 2. `LaunchDaemons` 中 plist 指向的可执行文件仍在磁盘 → 后台守护还活着，保护不列；
//! 3. 正确拼接 `pkgutil --pkg-info` 的 `volume + location` 前缀（修老代码丢 location 的 bug），并拦截 `..` 路径穿越。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::fsutil;
use crate::models::{OrphanItem, RemovalAction};
use crate::safety::{lexical_standardize, SafetyGuard};

#[derive(Debug, Clone)]
pub struct PkgMeta {
    pub pkgid: String,
    pub version: String,
    pub volume: String,
    pub location: String,
}

pub fn parse_pkg_info_text(pkgid: &str, text: &str) -> PkgMeta {
    let mut version = String::new();
    let mut volume = "/".to_string();
    let mut location = "/".to_string();
    for l in text.lines() {
        if let Some((k, v)) = l.split_once(':') {
            match k.trim() {
                "version" => version = v.trim().to_string(),
                "volume" => volume = v.trim().to_string(),
                "location" | "install-location" => location = v.trim().to_string(),
                _ => {}
            }
        }
    }
    PkgMeta { pkgid: pkgid.to_string(), version, volume, location }
}

pub fn resolve_pkg_file_path(meta: &PkgMeta, rel: &str) -> Option<PathBuf> {
    let rel_clean = rel.trim().trim_start_matches("./");
    if rel_clean.is_empty() || rel_clean.split('/').any(|s| s == "..") { return None; }
    let vol = lexical_standardize(meta.volume.trim());
    let loc = lexical_standardize(meta.location.trim());
    let loc_rel = loc.strip_prefix("/").unwrap_or(&loc);
    let full = if loc_rel.to_string_lossy().is_empty() {
        PathBuf::from(&vol).join(rel_clean)
    } else {
        PathBuf::from(&vol).join(loc_rel).join(rel_clean)
    };
    Some(lexical_standardize(&full.to_string_lossy()))
}

pub fn enclosing_app_bundle(full: &Path) -> Option<PathBuf> {
    let s = full.to_string_lossy();
    if let Some(pos) = s.find(".app") {
        let end = pos + 4;
        let b = s.as_bytes();
        if end == b.len() || b[end] == b'/' {
            return Some(PathBuf::from(&s[..end]));
        }
    }
    None
}

fn is_suite_protected(pkgid: &str, office_present: bool) -> bool {
    let low = pkgid.to_lowercase();
    if low.starts_with("com.apple.") || low.starts_with("com.apple.files") { return true; }
    if office_present && (low.starts_with("com.microsoft.") || low.contains("microsoft.office")) { return true; }
    false
}

fn human_name_for(pkgid: &str) -> String {
    let low = pkgid.to_lowercase();
    for (k, nice) in [
        ("todesk", "ToDesk 远程控制"), ("sunlogin", "向日葵远程控制"), ("parallels", "Parallels 虚拟机"),
        ("sangfor", "深信服 EasyConnect / aTrust"), ("mygreatcompany", "深信服（TopSAP）"),
        ("jin10", "金十数据"), ("longshot", "Longshot 截图"), ("deskshop", "DeskShop"),
        ("goodsnooze", "MacWhisper 语音转写"), ("rime", "鼠须管输入法 (Squirrel)"),
        ("fcapp", "FCApp 客户端"), ("fcclient", "FCClient 客户端"), ("smslit", "timeGO 工具"),
    ] {
        if low.contains(k) { return nice.to_string(); }
    }
    let last = pkgid.rsplit('.').next().unwrap_or(pkgid);
    let clean = last.strip_prefix("pkg").unwrap_or(last).trim_matches('_');
    if clean.is_empty() { pkgid.to_string() } else { clean.to_string() }
}

fn launchd_target_alive(plist_path: &str) -> bool {
    let h = plist_path.bytes().fold(0u64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64)) % 1_000_000;
    let tmp = std::env::temp_dir().join(format!("fxc_ld_{}_{}.json", std::process::id(), h));
    let ok = fsutil::run_process("/usr/bin/plutil", &["-convert", "json", "-o", &tmp.to_string_lossy(), plist_path], 4).ok();
    let mut alive = false;
    if ok {
        if let Ok(txt) = std::fs::read_to_string(&tmp) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                let prog = v.get("Program").and_then(|x| x.as_str()).map(|s| s.to_string())
                    .or_else(|| v.get("ProgramArguments").and_then(|a| a.as_array()).and_then(|arr| arr.first()).and_then(|x| x.as_str()).map(|s| s.to_string()));
                if let Some(p) = prog {
                    if !p.is_empty() && Path::new(&p).exists() { alive = true; }
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    alive
}

fn is_orphan_file_allowed(full: &str, safety: &SafetyGuard) -> bool {
    let root_ok = full.starts_with("/Library/") || full.starts_with("/usr/local/") || full.starts_with("/opt/") || full.starts_with("/etc/paths.d/");
    root_ok && !safety.is_path_protected(full)
}

/// 纯函数：对单个包已探测的数据分类，返回 0..N 个孤儿项（主程序在或受保护则返回空 Vec）
pub fn items_for_pkg(
    meta: &PkgMeta,
    existing_non_app_files: &HashMap<String, u64>, // rel -> size
    live_app_count: usize,
    daemon_alive: bool,
    office_present: bool,
    installed_bids: &[String],
    safety: &SafetyGuard,
) -> Vec<OrphanItem> {
    if is_suite_protected(&meta.pkgid, office_present) { return Vec::new(); }

    let low_pkg = meta.pkgid.to_lowercase();
    let bid_alive = installed_bids.iter().any(|bid| {
        let b = bid.to_lowercase();
        if b.chars().count() < 6 { return false; }
        if low_pkg == b || low_pkg.starts_with(&format!("{b}.")) { return true; }
        let bp: Vec<&str> = b.split('.').collect();
        let pp: Vec<&str> = low_pkg.split('.').collect();
        bp.len() >= 2 && pp.len() >= 2 && bp[0] == pp[0] && bp[1] == pp[1] && bp[0] != "com"
    });
    if live_app_count > 0 || bid_alive || daemon_alive { return Vec::new(); }

    let human = human_name_for(&meta.pkgid);
    let mut out = Vec::new();
    for (rel, &sz) in existing_non_app_files {
        let Some(full_pb) = resolve_pkg_file_path(meta, rel) else { continue };
        if enclosing_app_bundle(&full_pb).is_some() { continue; }
        let full = full_pb.to_string_lossy().into_owned();
        if !is_orphan_file_allowed(&full, safety) { continue; }
        let is_plist = full.ends_with(".plist");
        out.push(OrphanItem {
            id: format!("path:{full}"),
            name: Path::new(&full).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| full.clone()),
            path: full.clone(),
            inferred_identifier: meta.pkgid.clone(),
            size_bytes: sz,
            size_known: true,
            reason: format!("pkg 安装包 {} 写入的残留文件（主程序已卸载）", meta.pkgid),
            confidence: 0.95,
            needs_admin: !fsutil::can_remove_without_admin(&full),
            kind_label: if is_plist { "pkg 残留配置".into() } else { "pkg 隐藏文件".into() },
            verdict: if is_plist { 1 } else { 0 },
            plain_source: human.clone(),
            plain_what: if is_plist {
                format!("{} 遗留的配置文件。点「看看」确认内容，若已不再使用可清理。", human)
            } else {
                format!("{} 安装时写入的独立文件。主程序已卸载，只清理这一个文件本身，不动同目录其他文件。", human)
            },
            last_modified_ts: fsutil::mtime_of(&full).unwrap_or(0),
            action: RemovalAction::Path(full),
        });
    }

    // 死账本本身（回执仍存在系统账本库中）
    out.push(OrphanItem {
        id: format!("pkgforget:{}", meta.pkgid),
        name: format!("安装账本 {}", meta.pkgid),
        path: String::new(), // 非普通文件项，不填伪路径
        inferred_identifier: meta.pkgid.clone(),
        size_bytes: 0,
        size_known: true,
        reason: format!("已卸载软件 {} 的系统安装账本（v{}）", human, meta.version),
        confidence: 0.97,
        needs_admin: true,
        kind_label: "残留安装账本".into(),
        verdict: 0,
        plain_source: human.clone(),
        plain_what: format!("{} 早已卸载，但 macOS 安装账本里还留着它的登记记录。清理时用官方 pkgutil --forget 安全注销这条记录，不影响其他软件。", human),
        last_modified_ts: 0,
        action: RemovalAction::PkgutilForget(meta.pkgid.clone()),
    });
    out
}

/// 真实只读扫描本机 pkg 安装账本并直接返回孤儿项列表（不含受保护项）
pub fn scan_pkg_orphan_items(cancel: &AtomicBool) -> Vec<OrphanItem> {
    let r = fsutil::run_process("/usr/sbin/pkgutil", &["--pkgs"], 15);
    if !r.ok() { return Vec::new(); }
    let all_pkgs: Vec<String> = r.stdout.lines().map(|s| s.trim().to_string())
        .filter(|s| SafetyGuard::is_valid_pkg_identifier(s)).collect();

    // 6 线程并行解析 pkg-info（保持顺序，避免逐个串行 114 次慢查）
    let metas: Vec<PkgMeta> = parallel_map(&all_pkgs, 6, |pkgid| {
        if cancel.load(Ordering::Relaxed) { return None; }
        let ri = fsutil::run_process("/usr/sbin/pkgutil", &["--pkg-info", pkgid], 8);
        if ri.ok() { Some(parse_pkg_info_text(pkgid, &ri.stdout)) } else { None }
    }).into_iter().flatten().collect();

    let office_present = ["/Applications/Microsoft Word.app", "/Applications/Microsoft Excel.app", "/Applications/Microsoft PowerPoint.app"]
        .iter().any(|p| Path::new(p).exists());
    let safety = SafetyGuard::system_default();
    let bids: Vec<String> = crate::app_inventory::list_installed_apps(true).into_iter().map(|a| a.bundle_id).filter(|b| !b.is_empty()).collect();

    let lists = parallel_map(&metas, 6, |meta| -> Vec<OrphanItem> {
        if cancel.load(Ordering::Relaxed) || is_suite_protected(&meta.pkgid, office_present) { return Vec::new(); }
        let rf = fsutil::run_process("/usr/sbin/pkgutil", &["--files", &meta.pkgid], 10);
        if !rf.ok() { return Vec::new(); }

        let mut files: HashMap<String, u64> = HashMap::new();
        let mut checked_apps: HashSet<String> = HashSet::new();
        let mut live_apps = 0usize;
        let mut daemon_alive = false;

        for line in rf.stdout.lines() {
            if cancel.load(Ordering::Relaxed) { return Vec::new(); }
            let Some(full) = resolve_pkg_file_path(meta, line) else { continue };
            if let Some(app_root) = enclosing_app_bundle(&full) {
                let ar = app_root.to_string_lossy().into_owned();
                if checked_apps.insert(ar) && app_root.is_dir() { live_apps += 1; }
                continue;
            }
            // 若在 LaunchDaemons 下，检查其指向程序是否仍存活
            let full_s = full.to_string_lossy().into_owned();
            if !daemon_alive && full_s.starts_with("/Library/LaunchDaemons/") && full_s.ends_with(".plist") && full.is_file() {
                daemon_alive = launchd_target_alive(&full_s);
            }
            if let Ok(md) = std::fs::symlink_metadata(&full) {
                if md.file_type().is_file() {
                    files.insert(line.trim().to_string(), md.len());
                }
            }
        }

        items_for_pkg(meta, &files, live_apps, daemon_alive, office_present, &bids, &safety)
    });

    lists.into_iter().flatten().collect()
}

fn parallel_map<T, R, F>(items: &[T], workers: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    if items.is_empty() { return Vec::new(); }
    let nw = workers.clamp(1, 16).min(items.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<R>>> = (0..items.len()).map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..nw {
            let (f_ref, slots_ref, next_ref) = (&f, &slots, &next);
            s.spawn(move || loop {
                let i = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= items.len() { break; }
                if let Ok(mut slot) = slots_ref[i].lock() { *slot = Some(f_ref(&items[i])); }
            });
        }
    });
    slots.into_iter().map(|m| m.into_inner().unwrap().expect("parallel_map slot")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_location_prefix_and_blocks_traversal() {
        let m = parse_pkg_info_text("com.test", "volume: /\nlocation: /Library/sangfor/SDP\n");
        assert_eq!(resolve_pkg_file_path(&m, "./A.app/Info.plist").unwrap().to_string_lossy(), "/Library/sangfor/SDP/A.app/Info.plist");
        assert!(resolve_pkg_file_path(&m, "../../etc/passwd").is_none());
    }

    #[test]
    fn produces_typed_actions_and_protects_microsoft_and_live_daemons() {
        let safety = SafetyGuard::system_default();
        let bids = vec!["com.youqu.todesk".to_string()];

        // 1. Microsoft pkg.licensing 在 Office 在装时保护
        let m_lic = parse_pkg_info_text("com.microsoft.pkg.licensing", "volume: /\nlocation: /");
        let mut lic = HashMap::new();
        lic.insert("Library/PrivilegedHelperTools/ms.helper".to_string(), 100u64);
        assert!(items_for_pkg(&m_lic, &lic, 0, false, true, &[], &safety).is_empty(), "Office 在装时微软授权组件绝不能列孤儿");

        // 2. LaunchDaemon 指向的可执行仍存活时保护
        let m_pkg = parse_pkg_info_text("cn.demo.tool", "volume: /\nlocation: /");
        assert!(items_for_pkg(&m_pkg, &lic, 0, true, false, &[], &safety).is_empty(), "守护仍存活不能列孤儿");

        // 3. 已安装 BundleID 仍匹配时保护
        assert!(items_for_pkg(&parse_pkg_info_text("com.youqu.todesk.mac", "volume: /\nlocation: /"), &lic, 0, false, false, &bids, &safety).is_empty(), "BundleID 前缀匹配存活 App 时不能列孤儿");

        // 4. 真孤儿：产出 1 个真实路径项（Path）+ 1 个账本项（PkgutilForget 且 path 为空）
        let mut files = HashMap::new();
        files.insert("Library/Audio/Plug-Ins/HAL/Driver.driver/Contents/MacOS/Driver".to_string(), 1000u64);
        files.insert("Library/Audio/Plug-Ins/HAL/Driver.driver/Contents/Info.plist".to_string(), 200u64);
        let out = items_for_pkg(&parse_pkg_info_text("cn.demo.tool", "volume: /\nlocation: /"), &files, 0, false, false, &[], &safety);
        assert_eq!(out.len(), 3);
        let receipt = out.iter().find(|i| i.id.starts_with("pkgforget:")).unwrap();
        assert!(receipt.path.is_empty(), "账本项绝不填伪文件路径");
        assert!(matches!(&receipt.action, RemovalAction::PkgutilForget(id) if id == "cn.demo.tool"));
        let file_items: Vec<_> = out.iter().filter(|i| matches!(&i.action, RemovalAction::Path(_))).collect();
        assert_eq!(file_items.len(), 2);
        assert!(file_items.iter().all(|i| i.path.starts_with("/Library/")));
    }
}
