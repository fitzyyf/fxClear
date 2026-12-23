use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::fsutil;
use crate::matcher::{skip_deep_search, AppProfile, LeftoverMatcher};
use crate::models::{
    AppSource, AppTarget, LeftoverCategory, LeftoverItem, RemovalAction, RiskLevel, ScanOptions,
};
use crate::safety::{home_dir, lexical_standardize, normalize, shared_vendors, SafetyGuard};

struct Collector {
    items: HashMap<String, LeftoverItem>,
    pre_sized: HashSet<String>,
    safety: SafetyGuard,
}

impl Collector {
    fn new(safety: SafetyGuard) -> Self {
        Self { items: HashMap::new(), pre_sized: HashSet::new(), safety }
    }

    fn add_path(&mut self, path: &str, cat: LeftoverCategory, risk: RiskLevel, sel: bool, reason: impl Into<String>, conf: f64) {
        let std = lexical_standardize(path).to_string_lossy().into_owned();
        if self.safety.is_path_protected(&std) {
            return;
        }
        let mut item = LeftoverItem::new(&std, cat, risk, sel, reason, conf);
        item.needs_admin = !fsutil::can_remove_without_admin(&std);
        let key = item.id.clone();
        self.items.entry(key).or_insert(item);
    }

    fn add_pre_sized(&mut self, item: LeftoverItem, size_bytes: u64) {
        let key = item.id.clone();
        if !self.items.contains_key(&key) {
            let mut it = item;
            it.size_bytes = size_bytes;
            self.pre_sized.insert(key.clone());
            self.items.insert(key, it);
        }
    }

    fn snapshot(&self) -> Vec<LeftoverItem> {
        let mut v: Vec<LeftoverItem> = self.items.values().cloned().collect();
        sort_items(&mut v);
        v
    }
}

fn sort_items(v: &mut Vec<LeftoverItem>) {
    v.sort_by(|a, b| {
        a.category
            .order()
            .cmp(&b.category.order())
            .then(a.risk.order().cmp(&b.risk.order()))
            .then(b.size_bytes.cmp(&a.size_bytes))
            .then(b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal))
            .then(a.path.cmp(&b.path))
    });
}

struct SearchRoot {
    path: String,
    category: LeftoverCategory,
    allow_depth2: bool,
    inside_diag: bool,
}

/// 深度残留扫描：多路扫描 + 流式回调进度与结果
/// 回调签名：(阶段说明, 当前已发现条目快照, 是否全部完成)
pub fn scan_leftovers<F>(
    target: &AppTarget,
    options: ScanOptions,
    cancel: Arc<AtomicBool>,
    mut on_update: F,
) -> Vec<LeftoverItem>
where
    F: FnMut(&str, &[LeftoverItem], bool),
{
    let home_str = home_dir().to_string_lossy().into_owned();
    let safety = SafetyGuard::new(&home_str);
    let h = |rel: &str| -> String { Path::new(&home_str).join(rel).to_string_lossy().into_owned() };

    // 提取 codesign TeamID 与 App Groups（仅 .app）
    let (team_id, app_groups) = if target.path.ends_with(".app") && fsutil::exists_no_follow(&target.path) {
        fsutil::codesign_details(&target.path)
    } else {
        (None, Vec::new())
    };

    let profile = AppProfile::build(target, &home_str, team_id, app_groups);
    let matcher = LeftoverMatcher::new(profile);
    let mut c = Collector::new(SafetyGuard::new(&home_str));

    on_update("提取应用签名与特征标识…", &[], false);

    // ---------- Pass 0: 应用本体 / Homebrew 官方卸载动作 ----------
    let brew_exe = fsutil::find_executable("brew");
    let mut brew_handles_app = false;
    let target_std = lexical_standardize(&target.path).to_string_lossy().into_owned();

    if target.source == AppSource::HomebrewFormula {
        if let (Some(brew), Some(token)) = (&brew_exe, &target.brew_token) {
            if is_valid_brew_token(token) {
                let size = if target.size_known { target.size_bytes } else { fsutil::total_size(&target.path, &cancel) };
                let item = LeftoverItem::new(
                    &target.path,
                    LeftoverCategory::AppBundle,
                    RiskLevel::Standard,
                    true,
                    "通过 Homebrew 官方卸载 formula（同时清理链接与元数据）",
                    1.0,
                )
                .with_action(RemovalAction::Command(vec![brew.clone(), "uninstall".into(), token.clone()]), &format!("brew uninstall {token}"));
                c.add_pre_sized(item, size);
                brew_handles_app = true;
            }
        }
    } else if target.source == AppSource::HomebrewCask && target.brew_token.is_some() && brew_exe.is_some() {
        let token = target.brew_token.clone().unwrap();
        let brew = brew_exe.clone().unwrap();
        if is_valid_brew_token(&token) {
            let size = if target.size_known {
                target.size_bytes
            } else if target_std.ends_with(".app") {
                fsutil::total_size(&target_std, &cancel)
            } else {
                0
            };
            let item = LeftoverItem::new(
                &target.path,
                LeftoverCategory::AppBundle,
                RiskLevel::Standard,
                true,
                "通过 Homebrew 官方卸载 Cask（干净移除本体、pkg 回执与元数据）",
                1.0,
            )
            .with_action(
                RemovalAction::Command(vec![brew, "uninstall".into(), "--cask".into(), "--force".into(), token]),
                &format!("brew uninstall --cask {}", target.brew_token.as_deref().unwrap_or("")),
            );
            c.add_pre_sized(item, size);
            brew_handles_app = true;
        }
    }

    if !brew_handles_app && !target.path.is_empty() && fsutil::exists_no_follow(&target_std) && target_std.ends_with(".app") {
        let size = if target.size_known { Some(target.size_bytes) } else { None };
        let mut item = LeftoverItem::new(
            &target_std,
            LeftoverCategory::AppBundle,
            RiskLevel::Standard,
            !target.is_system,
            if target.is_system { "系统应用（受 macOS 保护，默认不勾选）" } else { "应用主程序包" },
            1.0,
        );
        item.needs_admin = !fsutil::can_remove_without_admin(&target_std);
        if let Some(s) = size {
            item.size_bytes = s;
            c.add_pre_sized(item, s);
        } else {
            let key = item.id.clone();
            c.items.insert(key, item);
        }
    }

    // ---------- Pass 1: UUID 容器元数据反查 + App Group 容器 ----------
    on_update("扫描 UUID 沙盒容器元数据与 App Group 声明…", &c.snapshot(), false);
    let containers_dir = h("Library/Containers");
    if fsutil::exists_no_follow(&containers_dir) {
        for dir in fsutil::list_dir(&containers_dir) {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let p = dir.to_string_lossy().into_owned();
            if !fsutil::is_dir_no_follow(&p) {
                continue;
            }
            if let Some(cid) = fsutil::container_bundle_id(&p) {
                let matched = (!matcher.profile.bundle_id.is_empty() && cid == matcher.profile.bundle_id)
                    || (!matcher.profile.base_bundle_id.is_empty() && cid == matcher.profile.base_bundle_id)
                    || (!matcher.profile.bundle_id.is_empty() && cid.starts_with(&format!("{}.", matcher.profile.bundle_id)));
                if matched {
                    c.add_path(
                        &p,
                        LeftoverCategory::Containers,
                        RiskLevel::Caution,
                        true,
                        format!("UUID/容器元数据 MCMMetadataIdentifier 精确识别 ({cid})"),
                        1.0,
                    );
                }
            }
        }
    }

    for group in &matcher.profile.app_groups {
        for sub in ["Library/Group Containers", "Library/Application Scripts"] {
            let dir = h(&format!("{sub}/{group}"));
            if fsutil::exists_no_follow(&dir) {
                let cat = if sub.ends_with("Group Containers") { LeftoverCategory::GroupContainers } else { LeftoverCategory::ApplicationScripts };
                c.add_path(&dir, cat, RiskLevel::Caution, true, format!("Entitlements 声明的 App Group ({group})"), 1.0);
            }
        }
    }

    // 系统 /Library/Group Containers 里的 App Groups（少见但存在）
    for group in &matcher.profile.app_groups {
        let dir = format!("/Library/Group Containers/{group}");
        if fsutil::exists_no_follow(&dir) {
            c.add_path(&dir, LeftoverCategory::GroupContainers, RiskLevel::Caution, true, "系统级 Group Container 与 App Group 匹配", 1.0);
        }
    }

    // ---------- Pass 2: 标准 + 深度目录扫描 ----------
    let mut roots: Vec<SearchRoot> = Vec::new();
    let mut add_root = |rel_or_abs: &str, cat: LeftoverCategory, depth2: bool, is_rel_home: bool, diag: bool| {
        let full = if is_rel_home { h(rel_or_abs) } else { rel_or_abs.to_string() };
        if fsutil::exists_no_follow(&full) {
            roots.push(SearchRoot { path: full, category: cat, allow_depth2: depth2, inside_diag: diag });
        }
    };

    add_root("Library/Application Support", LeftoverCategory::ApplicationSupport, true, true, false);
    add_root("Library/Application Support/CrashReporter", LeftoverCategory::Logs, false, true, true);
    add_root("Library/Caches", LeftoverCategory::Caches, true, true, false);
    add_root("Library/Logs", LeftoverCategory::Logs, false, true, false);
    add_root("Library/Logs/DiagnosticReports", LeftoverCategory::Logs, false, true, true);
    add_root("Library/Preferences", LeftoverCategory::Preferences, false, true, false);
    add_root("Library/Preferences/ByHost", LeftoverCategory::Preferences, false, true, false);
    add_root("Library/HTTPStorages", LeftoverCategory::HttpStorage, false, true, false);
    add_root("Library/WebKit", LeftoverCategory::WebKit, false, true, false);
    add_root("Library/Saved Application State", LeftoverCategory::SavedState, false, true, false);
    add_root("Library/Application Scripts", LeftoverCategory::ApplicationScripts, false, true, false);
    add_root("Library/Containers", LeftoverCategory::Containers, false, true, false);
    add_root("Library/Group Containers", LeftoverCategory::GroupContainers, false, true, false);
    add_root("Library/LaunchAgents", LeftoverCategory::LaunchAgents, false, true, false);
    add_root("Library/Application Support/com.apple.sharedfilelist/com.apple.LSSharedFileList.ApplicationRecentDocuments", LeftoverCategory::RecentFiles, false, true, false);

    for plug in [
        "Library/Internet Plug-Ins",
        "Library/PreferencePanes",
        "Library/QuickLook",
        "Library/Spotlight",
        "Library/Services",
        "Library/Input Methods",
        "Library/Extensions",
        "Library/Audio/Plug-Ins/Components",
        "Library/Audio/Plug-Ins/VST",
        "Library/Audio/Plug-Ins/VST3",
        "Library/Audio/Plug-Ins/CLAP",
        "Library/Audio/Plug-Ins/HAL",
    ] {
        add_root(plug, LeftoverCategory::Plugins, false, true, false);
    }

    if options.deep {
        for hidden in [".config", ".local/share", ".local/state"] {
            add_root(hidden, LeftoverCategory::HomeHidden, false, true, false);
        }
        add_root(".cache", LeftoverCategory::HomeHidden, true, true, false);
    }

    // 系统级目录
    for (p, cat, d2, diag) in [
        ("/Library/Application Support", LeftoverCategory::SystemSupport, true, false),
        ("/Library/Application Support/CrashReporter", LeftoverCategory::Logs, false, true),
        ("/Library/Caches", LeftoverCategory::Caches, true, false),
        ("/Library/Logs", LeftoverCategory::Logs, false, false),
        ("/Library/Logs/DiagnosticReports", LeftoverCategory::Logs, false, true),
        ("/Library/Preferences", LeftoverCategory::Preferences, false, false),
        ("/Library/LaunchAgents", LeftoverCategory::LaunchAgents, false, false),
        ("/Library/LaunchDaemons", LeftoverCategory::LaunchDaemons, false, false),
        ("/Library/PrivilegedHelperTools", LeftoverCategory::Helpers, false, false),
        ("/Library/Extensions", LeftoverCategory::Plugins, false, false),
        ("/Library/Internet Plug-Ins", LeftoverCategory::Plugins, false, false),
        ("/Library/PreferencePanes", LeftoverCategory::Plugins, false, false),
        ("/Library/QuickLook", LeftoverCategory::Plugins, false, false),
        ("/Library/Spotlight", LeftoverCategory::Plugins, false, false),
        ("/Library/Services", LeftoverCategory::Plugins, false, false),
        ("/Library/Input Methods", LeftoverCategory::Plugins, false, false),
        ("/Library/Audio/Plug-Ins/Components", LeftoverCategory::Plugins, false, false),
        ("/Library/Audio/Plug-Ins/VST", LeftoverCategory::Plugins, false, false),
        ("/Library/Audio/Plug-Ins/VST3", LeftoverCategory::Plugins, false, false),
        ("/Library/Audio/Plug-Ins/CLAP", LeftoverCategory::Plugins, false, false),
        ("/Library/Audio/Plug-Ins/HAL", LeftoverCategory::Plugins, false, false),
        ("/Users/Shared", LeftoverCategory::SystemSupport, false, false),
        ("/Users/Shared/Library/Application Support", LeftoverCategory::SystemSupport, true, false),
        ("/usr/local/bin", LeftoverCategory::SystemSupport, false, false),
        ("/usr/local/sbin", LeftoverCategory::SystemSupport, false, false),
        ("/usr/local/etc", LeftoverCategory::SystemSupport, false, false),
        ("/usr/local/share", LeftoverCategory::SystemSupport, false, false),
        ("/usr/local/lib", LeftoverCategory::SystemSupport, false, false),
        ("/usr/local/var", LeftoverCategory::SystemSupport, false, false),
        ("/opt/homebrew/etc", LeftoverCategory::SystemSupport, false, false),
        ("/opt/homebrew/var", LeftoverCategory::SystemSupport, false, false),
    ] {
        add_root(p, cat, d2, false, diag);
    }

    let root_count = roots.len();
    for (idx, root) in roots.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if idx % 15 == 0 {
            on_update(
                &format!("扫描目录 {}/{}：{}", idx + 1, root_count, shorten_path(&root.path, &home_str)),
                &c.snapshot(),
                false,
            );
        }
        scan_root_recursive(&root.path, root.category, root.allow_depth2 && options.deep, root.inside_diag, 1, &matcher, &mut c, brew_handles_app);
    }

    // 主目录顶层隐藏 dotfiles（.docker、.zed、.vscode 等）
    if options.deep {
        if let Ok(rd) = fs::read_dir(&home_str) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') || name.len() <= 1 || name == ".Trash" || name == ".DS_Store" {
                    continue;
                }
                let p = e.path().to_string_lossy().into_owned();
                if brew_handles_app && p == target_std {
                    continue;
                }
                if let Some(v) = matcher.evaluate(&p, LeftoverCategory::HomeHidden, false, false) {
                    c.add_path(&p, v.category, v.risk, v.default_selected, v.reason, v.confidence);
                }
            }
        }
    }

    on_update("检查后台守护进程与启动项内部引用…", &c.snapshot(), false);

    // ---------- Pass 3: LaunchAgents / LaunchDaemons 内容引用匹配 ----------
    if !matcher.profile.bundle_id.is_empty() || !matcher.profile.app_bundle_path.is_empty() {
        let launch_dirs = [
            (h("Library/LaunchAgents"), LeftoverCategory::LaunchAgents),
            ("/Library/LaunchAgents".to_string(), LeftoverCategory::LaunchAgents),
            ("/Library/LaunchDaemons".to_string(), LeftoverCategory::LaunchDaemons),
        ];
        for (dir, cat) in launch_dirs {
            for f in fsutil::list_dir(&dir) {
                let p = f.to_string_lossy().into_owned();
                let std = lexical_standardize(&p).to_string_lossy().into_owned();
                if c.items.contains_key(&format!("path:{std}")) {
                    continue;
                }
                let refs = fsutil::launch_plist_references(&p);
                let mut matched_reason: Option<String> = None;
                for r in &refs {
                    let rl = r.to_lowercase();
                    if !matcher.profile.bundle_id.is_empty() && rl.contains(&matcher.profile.bundle_id.to_lowercase()) {
                        matched_reason = Some(format!("启动项内部引用 Bundle ID ({})", matcher.profile.bundle_id));
                        break;
                    }
                    if !matcher.profile.app_bundle_path.is_empty() && r.starts_with(&format!("{}/", matcher.profile.app_bundle_path)) {
                        matched_reason = Some("启动项执行程序位于该应用 .app 包内部".into());
                        break;
                    }
                }
                if let Some(reason) = matched_reason {
                    c.add_path(&std, cat, RiskLevel::Standard, true, reason, 0.97);
                }
            }
        }
    }

    // ---------- Pass 4: 命令行软链接溯源（指向 .app 内部的 shim/CLI 链接） ----------
    if !matcher.profile.app_bundle_path.is_empty() {
        let bin_dirs = [
            "/usr/local/bin".to_string(),
            h(".local/bin"),
            "/opt/homebrew/bin".to_string(),
            h("Library/Application Support/JetBrains/Toolbox/scripts"),
        ];
        for bdir in bin_dirs {
            if !fsutil::exists_no_follow(&bdir) {
                continue;
            }
            for entry in fsutil::list_dir(&bdir) {
                let p = entry.to_string_lossy().into_owned();
                if !fsutil::is_symlink(&p) {
                    continue;
                }
                if let Ok(link) = fs::read_link(&p) {
                    let resolved_lex = if link.is_absolute() {
                        lexical_standardize(&link.to_string_lossy())
                    } else {
                        lexical_standardize(&entry.parent().unwrap_or(Path::new("/")).join(&link).to_string_lossy())
                    };
                    let lex_str = resolved_lex.to_string_lossy();
                    let inside_lex = lex_str.starts_with(&format!("{}/", matcher.profile.app_bundle_path));
                    let inside_real = fs::canonicalize(&resolved_lex)
                        .ok()
                        .map(|rp| rp.to_string_lossy().starts_with(&format!("{}/", matcher.profile.app_bundle_path)))
                        .unwrap_or(false);
                    if inside_lex || inside_real {
                        c.add_path(&p, LeftoverCategory::Symlinks, RiskLevel::Safe, true, format!("软链接指向应用内部 ({})", lex_str), 1.0);
                    }
                }
            }
        }
    }

    // ---------- Pass 5: Spotlight 补充搜索（全部经过安全过滤） ----------
    if options.use_spotlight && options.deep && !cancel.load(Ordering::Relaxed) {
        on_update("执行 Spotlight 元数据补充搜索…", &c.snapshot(), false);
        spotlight_supplement(&matcher, &h, brew_handles_app, &target_std, &mut c, &cancel);
    }

    // ---------- Pass 6: PKG 回执与安装清单 ----------
    if !cancel.load(Ordering::Relaxed) {
        on_update("检查 pkgutil 安装包回执与安装清单…", &c.snapshot(), false);
        collect_pkg_receipts(&matcher, &target_std, &mut c, &cancel);
    }

    // ---------- 后处理 A: 强制包含已知专属目录 ----------
    for p in matcher.profile.force_include_paths.clone() {
        if !fsutil::exists_no_follow(&p) || safety.is_path_protected(&p) {
            continue;
        }
        if brew_handles_app && p == target_std {
            continue;
        }
        let cat = matcher.category_for_path(&p);
        let (risk, sel) = matcher.adjust_risk(cat, &p, RiskLevel::Standard, true);
        c.add_path(&p, cat, risk, sel, "已知专属配置/数据目录规则命中", 0.98);
    }

    // ---------- 后处理 B: 厂商目录提升（仅当父目录下所有子项都属于本应用） ----------
    promote_vendor_parents(&mut c);

    // ---------- 补充：容器/开发引擎跨目录专项残留（~/.kiri、Docker context、/etc/resolver） ----------
    let extra_cli: Vec<String> = target.extra_tokens.clone();
    for item in crate::engine_residue::extra_residues_for_uninstall(&target.name, &target.bundle_id, &extra_cli) {
        let key = item.id.clone();
        if !c.items.contains_key(&key) {
            c.items.insert(key, item);
        }
    }

    // ---------- 后处理 C: 祖先折叠（父目录已包含时移除子项，避免重复计数） ----------
    collapse_descendants(&mut c);

    // ---------- 体积统计（分批并发，流式推送） ----------
    on_update("匹配完成，正在并发统计各项磁盘占用…", &c.snapshot(), false);
    let mut to_measure: Vec<String> = c
        .items
        .values()
        .filter(|it| !c.pre_sized.contains(&it.id) && matches!(it.action, RemovalAction::Path(_)))
        .map(|it| it.path.clone())
        .collect();
    to_measure.sort();

    let mut last_emit = Instant::now() - Duration::from_secs(1);
    for chunk in to_measure.chunks(10) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let res = fsutil::compute_sizes_parallel(chunk.to_vec(), Arc::clone(&cancel), |_, _| {});
        for (p, size) in res {
            let key = format!("path:{p}");
            if let Some(it) = c.items.get_mut(&key) {
                it.size_bytes = size;
            }
        }
        if last_emit.elapsed() >= Duration::from_millis(120) {
            last_emit = Instant::now();
            on_update("正在统计各项磁盘占用…", &c.snapshot(), false);
        }
    }

    let final_items = c.snapshot();
    let total_bytes: u64 = final_items.iter().map(|i| i.size_bytes).sum();
    on_update(
        &format!("扫描完成：共发现 {} 项，合计 {}（可逐项核对勾选）", final_items.len(), crate::models::format_bytes(total_bytes)),
        &final_items,
        true,
    );
    final_items
}

fn is_valid_brew_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 128
        && !token.starts_with('-')
        && token.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '+' | '-' | '/'))
}

fn shorten_path(p: &str, home: &str) -> String {
    if let Some(rest) = p.strip_prefix(home) {
        format!("~{rest}")
    } else {
        p.to_string()
    }
}

fn scan_root_recursive(
    dir: &str,
    category: LeftoverCategory,
    allow_depth2: bool,
    inside_diag: bool,
    level: usize,
    matcher: &LeftoverMatcher,
    c: &mut Collector,
    brew_handles_app: bool,
) {
    for entry in fsutil::list_dir(dir) {
        let p = entry.to_string_lossy().into_owned();
        let std = lexical_standardize(&p).to_string_lossy().into_owned();
        if brew_handles_app && std == lexical_standardize(&matcher.profile.app_bundle_path) {
            // brew 命令已负责本体卸载时不重复添加本体
            continue;
        }
        if let Some(v) = matcher.evaluate(&std, category, level >= 2, inside_diag) {
            c.add_path(&std, v.category, v.risk, v.default_selected, v.reason, v.confidence);
            // 已作为整体命中项加入，不再深入其内部制造重复子项
            continue;
        }

        // 二层厂商子目录下钻：例如 Application Support/Google -> Chrome
        if level == 1 && allow_depth2 {
            let name = entry.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') || skip_deep_search().contains(name.as_str()) {
                continue;
            }
            // 只深入目录或看起来像厂商目录的项
            if fsutil::is_dir_no_follow(&std) {
                scan_root_recursive(&std, category, false, inside_diag, 2, matcher, c, brew_handles_app);
            }
        }
    }
}

fn spotlight_supplement(
    matcher: &LeftoverMatcher,
    h: &dyn Fn(&str) -> String,
    brew_handles_app: bool,
    target_std: &str,
    c: &mut Collector,
    cancel: &AtomicBool,
) {
    let home = h("");
    let mut queries: Vec<String> = Vec::new();
    if !matcher.profile.bundle_id.is_empty() && matcher.profile.bundle_id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-') {
        queries.push(format!("kMDItemCFBundleIdentifier == '{}'", matcher.profile.bundle_id));
    }
    let name_token = matcher
        .profile
        .target_name
        .split_whitespace()
        .next()
        .unwrap_or("")
        .replace('\'', "")
        .replace('"', "");
    if name_token.chars().count() >= 4 {
        queries.push(format!("kMDItemDisplayName CONTAINS[cd] '{}'", name_token));
    }

    let personal_markers = ["/Documents/", "/Desktop/", "/Downloads/", "/Pictures/", "/Movies/", "/Music/", "/Mail/"];

    for q in queries {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let res = fsutil::run_process("/usr/bin/mdfind", &["-onlyin", &home, &q], 6);
        if !res.ok() {
            continue;
        }
        for (count, line) in res.stdout.lines().enumerate() {
            if count >= 350 || cancel.load(Ordering::Relaxed) {
                break;
            }
            let p = lexical_standardize(line.trim()).to_string_lossy().into_owned();
            if p.is_empty() || c.items.contains_key(&format!("path:{p}")) {
                continue;
            }
            if brew_handles_app && p == target_std {
                continue;
            }
            if p.starts_with("/System/") || p.starts_with("/Volumes/") {
                continue;
            }
            if personal_markers.iter().any(|m| p.contains(m)) {
                continue;
            }
            if matcher.safety.is_path_protected(&p) {
                continue;
            }
            let item_name = Path::new(&p).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if matcher.is_excluded_by_rules(&p, &item_name) || matcher.profile.is_other_channel_variant(&item_name.to_lowercase()) {
                continue;
            }
            if !matcher.profile.is_apple_app && (item_name.to_lowercase().starts_with("com.apple") || normalize(&item_name).starts_with("comapple")) {
                continue;
            }

            // Spotlight 按 Bundle ID 精确命中的：允许识别名字不含应用名的深层支持文件
            let is_meta_exact = q.starts_with("kMDItemCFBundleIdentifier");
            let inside_library = p.starts_with(&format!("{}/Library/", h(""))) || p.starts_with("/Library/");
            if is_meta_exact {
                if !inside_library {
                    continue;
                }
                // 绝不把 /Applications 下其他独立 .app 当成残留
                if p.ends_with(".app") && (p.starts_with("/Applications/") || p.starts_with(&format!("{}/Applications/", h("")))) {
                    continue;
                }
                let cat = matcher.category_for_path(&p);
                let (risk, sel) = matcher.adjust_risk(cat, &p, RiskLevel::Standard, true);
                c.add_path(&p, cat, risk, sel, format!("Spotlight 元数据 kMDItemCFBundleIdentifier 精确归属 ({})", matcher.profile.bundle_id), 0.93);
            } else if let Some(v) = matcher.evaluate(&p, LeftoverCategory::Other, false, false) {
                c.add_path(&p, v.category, v.risk, v.default_selected, format!("{}（Spotlight 补充定位）", v.reason), v.confidence);
            }
        }
    }
}

fn collect_pkg_receipts(matcher: &LeftoverMatcher, target_std: &str, c: &mut Collector, cancel: &AtomicBool) {
    let receipts_dir = "/private/var/db/receipts";
    let mut pkg_ids: Vec<String> = Vec::new();
    for f in fsutil::list_dir(receipts_dir) {
        let name = f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let pkgid = if let Some(s) = name.strip_suffix(".bom") {
            s.to_string()
        } else if let Some(s) = name.strip_suffix(".plist") {
            s.to_string()
        } else {
            continue;
        };
        if !SafetyGuard::is_valid_pkg_identifier(&pkgid) {
            continue;
        }
        let pl = pkgid.to_lowercase();
        let matched = (!matcher.profile.bundle_id.is_empty()
            && matcher.profile.bundle_id.chars().count() >= 5
            && pl.starts_with(&matcher.profile.bundle_id.to_lowercase()))
            || (!matcher.profile.base_bundle_id.is_empty()
                && matcher.profile.base_bundle_id.chars().count() >= 6
                && pl.starts_with(&matcher.profile.base_bundle_id.to_lowercase()));
        if matched {
            pkg_ids.push(pkgid);
        }
    }
    pkg_ids.sort();
    pkg_ids.dedup();

    let mut file_probe_count = 0;
    for pkgid in pkg_ids {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let bom = format!("{receipts_dir}/{pkgid}.bom");
        let bom_size = fs::symlink_metadata(&bom).map(|m| m.len()).unwrap_or(0);
        let mut item = LeftoverItem::new(
            &bom,
            LeftoverCategory::Receipts,
            RiskLevel::Standard,
            true,
            format!("安装包回执（通过 pkgutil --forget {pkgid} 安全注销，保留系统账本一致）"),
            0.97,
        )
        .with_action(RemovalAction::PkgutilForget(pkgid.clone()), &pkgid);
        item.needs_admin = true;
        c.add_pre_sized(item, bom_size);

        // 查询 pkg 安装清单中非 .app 的系统目录（取顶层归属目录，避免列出成千上万个内部文件）
        if file_probe_count < 6 {
            file_probe_count += 1;
            let res = fsutil::run_process("/usr/sbin/pkgutil", &["--files", &pkgid], 6);
            if res.ok() {
                let mut top_dirs: HashSet<String> = HashSet::new();
                for rel in res.stdout.lines().take(5000) {
                    let rel = rel.trim();
                    if rel.is_empty() {
                        continue;
                    }
                    let full = format!("/{rel}");
                    if !full.starts_with("/Library/") && !full.starts_with("/usr/local/") {
                        continue;
                    }
                    if full.contains(".app/") || full == target_std {
                        continue;
                    }
                    // 取 /Library/Application Support/X/Y 或 /Library/Sub/X 或 /usr/local/X 这种高层目录测试归属
                    let parts: Vec<&str> = full.trim_start_matches('/').split('/').collect();
                    let candidate = if parts.len() >= 3 && parts[0] == "Library" && parts[1] == "Application Support" {
                        // 若 parts[2] 是厂商名，尝试 parts[2]/parts[3]
                        if parts.len() >= 4 && shared_vendors().contains(parts[2].to_lowercase().as_str()) {
                            format!("/Library/Application Support/{}/{}", parts[2], parts[3])
                        } else {
                            format!("/Library/Application Support/{}", parts[2])
                        }
                    } else if parts.len() >= 2 && parts[0] == "usr" {
                        format!("/usr/local/{}", parts.get(2).unwrap_or(&""))
                    } else if parts.len() >= 2 {
                        format!("/Library/{}", parts.get(1).unwrap_or(&""))
                    } else {
                        continue;
                    };
                    if candidate.ends_with('/') || c.items.contains_key(&format!("path:{candidate}")) {
                        continue;
                    }
                    if matcher.evaluate(&candidate, LeftoverCategory::SystemSupport, false, false).is_some() {
                        top_dirs.insert(candidate);
                    }
                }
                for td in top_dirs {
                    if fsutil::exists_no_follow(&td) {
                        c.add_path(&td, LeftoverCategory::SystemSupport, RiskLevel::Caution, true, format!("pkg 包 {pkgid} 安装清单记录写入"), 0.9);
                    }
                }
            }
        }
    }
}

fn promote_vendor_parents(c: &mut Collector) {
    // 找出位于 Application Support 一层的非保护父目录
    let mut parents: HashSet<String> = HashSet::new();
    for item in c.items.values() {
        let p = Path::new(&item.path);
        if let Some(parent) = p.parent() {
            let parent_str = parent.to_string_lossy().into_owned();
            if let Some(grand) = parent.parent() {
                let g = grand.to_string_lossy();
                if (g.ends_with("Application Support") || g.ends_with("Caches")) && !parent_str.ends_with(".app") {
                    parents.insert(parent_str);
                }
            }
        }
    }

    for parent in parents {
        if c.items.contains_key(&format!("path:{parent}")) || c.safety.is_path_protected(&parent) {
            continue;
        }
        // 共享 SDK/框架缓存目录（如 SentryCrash）只做子项清理，不合并父目录
        let pnorm = normalize(&parent);
        if ["sentrycrash", "crashlytics", "comcrashlytics", "crashreporter", "sparkle", "orgsparkleproject", "keystone"]
            .contains(&pnorm.as_str())
        {
            continue;
        }
        if !fsutil::is_dir_no_follow(&parent) {
            continue;
        }
        let children = fsutil::list_dir(&parent);
        if children.is_empty() {
            continue;
        }
        let all_matched = children.iter().all(|ch| {
            let chs = lexical_standardize(&ch.to_string_lossy()).to_string_lossy().into_owned();
            c.items.contains_key(&format!("path:{chs}"))
        });
        if !all_matched {
            continue;
        }
        let mut cat = LeftoverCategory::ApplicationSupport;
        for ch in &children {
            let chs = lexical_standardize(&ch.to_string_lossy()).to_string_lossy().into_owned();
            if let Some(it) = c.items.remove(&format!("path:{chs}")) {
                cat = it.category;
            }
        }
        c.add_path(&parent, cat, RiskLevel::Caution, true, "所属厂商目录下仅有该应用的内容（合并整个厂商目录清理）", 0.94);
    }
}

fn collapse_descendants(c: &mut Collector) {
    let mut path_items: Vec<(String, String)> = c
        .items
        .iter()
        .filter(|(_, it)| matches!(it.action, RemovalAction::Path(_)))
        .map(|(k, it)| (it.path.clone(), k.clone()))
        .collect();
    path_items.sort_by(|a, b| a.0.len().cmp(&b.0.len()).then(a.0.cmp(&b.0)));

    let mut accepted: Vec<String> = Vec::new();
    let mut to_remove: Vec<String> = Vec::new();
    for (p, key) in path_items {
        let redundant = accepted.iter().any(|parent| p.starts_with(&format!("{parent}/")));
        if redundant {
            to_remove.push(key);
        } else {
            accepted.push(p);
        }
    }
    for k in to_remove {
        c.items.remove(&k);
        c.pre_sized.remove(&k);
    }
}
