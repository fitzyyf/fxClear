use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;

use crate::models::{AppTarget, LeftoverCategory, RiskLevel};
use crate::safety::{
    generic_tokens, is_usable_token, lexical_standardize, normalize, shared_vendors,
    strip_trailing_version, SafetyGuard,
};
use crate::special_rules::{extra_tokens_for, rules_for, SpecialRule};

#[derive(Debug, Clone)]
pub struct AppProfile {
    pub target_name: String,
    pub home: String,
    pub bundle_id: String,
    pub base_bundle_id: String,
    pub normalized_bundle_id: String,
    pub normalized_base_bundle_id: String,
    pub last_two_norm: String,
    pub team_id: Option<String>,
    pub app_groups: Vec<String>,
    pub tokens: Vec<String>,
    pub boundary_regex: Option<Regex>,
    pub deep_tokens: Vec<String>,
    pub force_include_paths: Vec<String>,
    pub force_exclude_paths: Vec<String>,
    pub rules: Vec<SpecialRule>,
    pub is_apple_app: bool,
    pub app_bundle_path: String,
    pub extra_tokens: Vec<String>,
}

impl AppProfile {
    pub fn build(target: &AppTarget, home: &str, extra_team_id: Option<String>, extra_groups: Vec<String>) -> Self {
        let h = lexical_standardize(home).to_string_lossy().into_owned();
        let bid = target.bundle_id.trim().to_string();
        let normalized_bundle_id = normalize(&bid);
        let is_apple_app = bid.to_lowercase().starts_with("com.apple.");

        let suffixes: HashSet<&str> = [
            "helper", "agent", "daemon", "service", "xpc", "launcher", "updater",
            "installer", "uninstaller", "login", "loginhelper", "extension", "plugin",
            "shipit", "renderer", "gpu", "utility",
        ]
        .into_iter()
        .collect();

        let mut comps: Vec<String> = bid.split('.').map(|s| s.to_string()).filter(|s| !s.is_empty()).collect();
        let mut stripped = false;
        for _ in 0..2 {
            if comps.len() >= 3 {
                if let Some(last) = comps.last().map(|s| s.to_lowercase()) {
                    if suffixes.contains(last.as_str()) {
                        comps.pop();
                        stripped = true;
                    }
                }
            }
        }
        let base_bundle_id = if stripped { comps.join(".") } else { bid.clone() };
        let normalized_base_bundle_id = normalize(&base_bundle_id);

        let raw_parts: Vec<String> = bid
            .split('.')
            .filter(|p| *p != "-" && !p.is_empty())
            .map(|s| s.to_lowercase())
            .collect();
        let last_two_raw: String = raw_parts.iter().rev().take(2).rev().cloned().collect::<Vec<_>>().join("");
        let last_two_norm = if last_two_raw.len() >= 5 { last_two_raw } else { String::new() };

        let path_base = Path::new(&target.path)
            .file_name()
            .map(|s| s.to_string_lossy().replace(".app", ""))
            .unwrap_or_default();
        let stripped_version = strip_trailing_version(&path_base);
        let bundle_last = bid.split('.').next_back().unwrap_or("");

        let rules = rules_for(target);
        let extra_tokens = extra_tokens_for(target);
        let mut raw_candidates: Vec<String> = vec![
            target.name.clone(),
            path_base.clone(),
            stripped_version.clone(),
            bundle_last.to_string(),
        ];
        raw_candidates.extend(target.extra_tokens.clone());
        raw_candidates.extend(extra_tokens.iter().cloned());

        let mut strong: HashSet<String> = HashSet::new();
        for raw in &raw_candidates {
            let n = normalize(raw);
            if is_usable_token(&n, 3) {
                strong.insert(n);
            }
        }
        if normalized_bundle_id.chars().count() >= 5 {
            strong.insert(normalized_bundle_id.clone());
        }
        if base_bundle_id.chars().count() >= 5 {
            strong.insert(normalized_base_bundle_id.clone());
        }
        let mut tokens: Vec<String> = strong.into_iter().collect();
        tokens.sort();

        let deep_tokens: Vec<String> = tokens
            .iter()
            .filter(|t| t.chars().count() >= 6 && **t != normalized_bundle_id && **t != normalized_base_bundle_id)
            .cloned()
            .collect();

        // 编译一个组合边界正则：前后不能紧挨英文字母（数字、点、横线、空格都是边界）
        let mut patterns: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for raw in &raw_candidates {
            let trimmed = raw.trim().to_lowercase();
            if trimmed.is_empty() {
                continue;
            }
            let letters = trimmed.chars().filter(|c| c.is_ascii_alphabetic()).count();
            let norm = normalize(&trimmed);
            if generic_tokens().contains(norm.as_str()) || shared_vendors().contains(norm.as_str()) {
                continue;
            }
            if letters < 3 && norm.chars().count() < 4 {
                continue;
            }
            if !seen.insert(trimmed.clone()) {
                continue;
            }
            patterns.push(format!("(?:{})", regex::escape(&trimmed)));
        }
        let boundary_regex = if patterns.is_empty() {
            None
        } else {
            Regex::new(&format!(r"(?:^|[^a-z])(?:{})(?:$|[^a-z])", patterns.join("|"))).ok()
        };

        let mut force_include: Vec<String> = Vec::new();
        let mut force_exclude: Vec<String> = Vec::new();
        let expand_with_home = |p: &str| -> String {
            let full = if let Some(rest) = p.strip_prefix("~/") {
                format!("{h}/{rest}")
            } else if p == "~" {
                h.clone()
            } else {
                p.to_string()
            };
            lexical_standardize(&full).to_string_lossy().into_owned()
        };
        for r in &rules {
            for p in &r.include_force_paths {
                force_include.push(expand_with_home(p));
            }
            for p in &r.exclude_force_paths {
                force_exclude.push(expand_with_home(p));
            }
        }
        if target.path.ends_with(".app") && !target.is_brew_formula() {
            let tp = lexical_standardize(&target.path).to_string_lossy().into_owned();
            force_include.insert(0, tp.clone());
        }
        force_include.sort();
        force_include.dedup();
        force_exclude.sort();
        force_exclude.dedup();

        let app_bundle_path = if target.path.ends_with(".app") {
            lexical_standardize(&target.path).to_string_lossy().into_owned()
        } else {
            String::new()
        };

        Self {
            target_name: target.name.clone(),
            home: h,
            bundle_id: bid,
            base_bundle_id,
            normalized_bundle_id,
            normalized_base_bundle_id,
            last_two_norm,
            team_id: extra_team_id.or_else(|| target.team_id.clone()),
            app_groups: {
                let mut g = extra_groups;
                g.sort();
                g.dedup();
                g
            },
            tokens,
            boundary_regex,
            deep_tokens,
            force_include_paths: force_include,
            force_exclude_paths: force_exclude,
            rules,
            is_apple_app,
            app_bundle_path,
            extra_tokens,
        }
    }

    /// 检查是否属于同名的其他发行渠道（如卸载 Chrome 稳定版时不能命中 Chrome Canary）
    pub fn is_other_channel_variant(&self, lower_name: &str) -> bool {
        const CHANNELS: [&str; 10] = [
            "canary", "beta", "nightly", "insiders", "preview", "eap", "unstable", "alpha", "dev", "insider",
        ];
        let self_text = format!("{} {}", self.bundle_id.to_lowercase(), self.target_name.to_lowercase());
        // 以非字母数字切分，避免字母词内子串误判
        let tokens: Vec<&str> = lower_name
            .split(|c: char| !c.is_ascii_alphabetic())
            .filter(|s| !s.is_empty())
            .collect();
        for ch in CHANNELS {
            if tokens.contains(&ch) && !self_text.contains(ch) {
                return true;
            }
        }
        false
    }

    pub fn matches_bundle_id(&self, raw_item_name: &str) -> (bool, bool, String) {
        if self.bundle_id.chars().count() < 5 && self.base_bundle_id.chars().count() < 5 {
            return (false, false, String::new());
        }
        let lower = raw_item_name.to_lowercase();
        let mut core = lower;
        const STRIP: [&str; 8] = [".plist", ".savedstate", ".binarycookies", ".sfl3", ".sfl2", ".sfl", ".lck", ".lock"];
        for _ in 0..3 {
            let mut did = false;
            for e in STRIP {
                if core.ends_with(e) {
                    core.truncate(core.len() - e.len());
                    did = true;
                    break;
                }
            }
            if !did {
                break;
            }
        }

        let matches_core = |b: &str| -> bool {
            let bl = b.to_lowercase();
            if bl.chars().count() < 4 {
                return false;
            }
            if core == bl {
                return true;
            }
            for sep in [".", "-", "_"] {
                if core.starts_with(&format!("{bl}{sep}")) || core.ends_with(&format!("{sep}{bl}")) {
                    return true;
                }
            }
            for sep1 in [".", "-"] {
                for sep2 in [".", "-"] {
                    if core.contains(&format!("{sep1}{bl}{sep2}")) {
                        return true;
                    }
                }
            }
            false
        };

        if !self.bundle_id.is_empty() && matches_core(&self.bundle_id) {
            return (true, false, format!("Bundle ID 精确匹配 ({})", self.bundle_id));
        }
        if self.base_bundle_id != self.bundle_id && matches_core(&self.base_bundle_id) {
            return (true, true, format!("基础 Bundle ID 匹配 ({})", self.base_bundle_id));
        }
        (false, false, String::new())
    }
}

#[derive(Debug, Clone)]
pub struct MatchVerdict {
    pub category: LeftoverCategory,
    pub risk: RiskLevel,
    pub confidence: f64,
    pub reason: String,
    pub default_selected: bool,
}

pub fn standard_library_subdirs() -> &'static HashSet<&'static str> {
    static S: OnceLock<HashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| {
        [
            "Application Scripts", "Application Support", "Caches", "Containers",
            "Group Containers", "HTTPStorages", "Internet Plug-Ins", "LaunchAgents",
            "LaunchDaemons", "Logs", "Preferences", "PreferencePanes", "PrivilegedHelperTools",
            "Saved Application State", "Services", "WebKit", "Extensions", "Frameworks",
            "ByHost", "Fonts", "Keychains", "Mail", "Messages",
        ]
        .into_iter()
        .collect()
    })
}

pub fn skip_deep_search() -> &'static HashSet<&'static str> {
    static S: OnceLock<HashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| {
        [
            "Apple", "Audio", "Bluetooth", "ColorSync", "Components", "CoreAnalytics",
            "CoreMediaIO", "DirectoryServices", "Filesystems", "GPUBundles", "Graphics",
            "KernelCollections", "OSAnalytics", "OpenDirectory", "Sandbox", "Security",
            "SystemExtensions", "SystemMigration", "SystemProfiler", "StagedDriverExtensions",
            "StagedExtensions", "StartupItems", "Accessibility", "Accounts", "AppleMediaServices",
            "Assistant", "Assistants", "Autosave Information", "Biome", "Calendars", "CallServices",
            "CloudStorage", "Contacts", "Cookies", "DataAccess", "DataDeliveryServices",
            "DoNotDisturb", "DuetExpertCenter", "Finance", "FinanceBackup", "FrontBoard", "GameKit",
            "GroupContainersAlias", "HomeKit", "IdentityServices", "IntelligencePlatform",
            "Intents", "KeyboardServices", "LanguageModeling", "LockdownMode", "Mail",
            "MediaAnalysis", "Messages", "Metadata", "Mobile Documents", "MobileDevice",
            "News", "Passes", "PersonalizationPortrait", "Photos", "PrivateCloudCompute",
            "Reminders", "ResponseKit", "Safari", "SafariSafeBrowsing", "SafariSandboxBroker",
            "ScreenRecordings", "StatusKit", "Suggestions", "SyncedPreferences", "Translation",
            "UnifiedAssetFramework", "Weather", "homeenergyd", "studentd", "Developer",
            "Perl", "Ruby", "Java", "Python", "Catacomb", "InstallerSandboxes", "Trial",
            "Updates", "Staging", "ContainerManager", "Daemon Containers", "ColorPickers",
            "Colors", "Compositions", "Contextual Menu Items", "Documentation", "DriverExtensions",
            "Favorites", "FontCollections", "Fonts", "Image Capture", "Input Methods", "Jupyter",
            "Keyboard", "Keyboard Layouts", "Keychains", "Managed Preferences", "PDF Services",
            "Printers", "QuickLook", "Receipts", "Screen Savers", "ScriptingAdditions", "Scripts",
            "Sharing", "Shortcuts", "Sounds", "Speech", "Spelling", "Spotlight", "User Pictures",
            "User Template", "Video", "WebServer", "Workflows",
        ]
        .into_iter()
        .collect()
    })
}

pub struct LeftoverMatcher {
    pub profile: AppProfile,
    pub safety: SafetyGuard,
}

impl LeftoverMatcher {
    pub fn new(profile: AppProfile) -> Self {
        let safety = SafetyGuard::new(&profile.home);
        Self { profile, safety }
    }

    fn always_skip_norm(norm: &str) -> bool {
        matches!(
            norm,
            "dsstore" | "mobiledocuments" | "shared" | "default" | "users" | "library"
                | "caches" | "cache" | "logs" | "log" | "applications" | "application"
                | "temp" | "tmp" | "plist" | "json" | "support" | "recentdocuments"
        )
    }

    pub fn is_uuid_string(s: &str) -> bool {
        let b = s.as_bytes();
        if b.len() != 36 {
            return false;
        }
        for (i, ch) in b.iter().enumerate() {
            let ok = match i {
                8 | 13 | 18 | 23 => *ch == b'-',
                _ => ch.is_ascii_hexdigit(),
            };
            if !ok {
                return false;
            }
        }
        true
    }

    pub fn is_excluded_by_rules(&self, path: &str, item_name: &str) -> bool {
        let std = lexical_standardize(path).to_string_lossy().into_owned();
        for ex in &self.profile.force_exclude_paths {
            if std == *ex || std.starts_with(&format!("{ex}/")) {
                return true;
            }
        }
        let norm = normalize(item_name);
        for rule in &self.profile.rules {
            if rule.exclude_keywords.iter().any(|kw| norm.contains(kw)) {
                return true;
            }
        }
        false
    }

    pub fn category_for_path(&self, path: &str) -> LeftoverCategory {
        let p = path.to_lowercase();
        if p == self.profile.app_bundle_path.to_lowercase() && !self.profile.app_bundle_path.is_empty() {
            return LeftoverCategory::AppBundle;
        }
        if p.contains("/launchdaemons/") {
            return LeftoverCategory::LaunchDaemons;
        }
        if p.contains("/launchagents/") {
            return LeftoverCategory::LaunchAgents;
        }
        if p.contains("/privilegedhelpertools/") {
            return LeftoverCategory::Helpers;
        }
        if p.contains("/group containers/") {
            return LeftoverCategory::GroupContainers;
        }
        if p.contains("/containers/") {
            return LeftoverCategory::Containers;
        }
        if p.contains("lssharedfilelist") {
            return LeftoverCategory::RecentFiles;
        }
        if p.contains("/preferences/") || p.ends_with(".plist") {
            return LeftoverCategory::Preferences;
        }
        if p.contains("/httpstorages/") {
            return LeftoverCategory::HttpStorage;
        }
        if p.contains("/webkit/") {
            return LeftoverCategory::WebKit;
        }
        if p.contains("/saved application state/") {
            return LeftoverCategory::SavedState;
        }
        if p.contains("/application scripts/") {
            return LeftoverCategory::ApplicationScripts;
        }
        if p.contains("/logs/") || p.contains("diagnosticreports") {
            return LeftoverCategory::Logs;
        }
        if p.contains("/caches/") || p.contains("/cache/") {
            return LeftoverCategory::Caches;
        }
        if p.contains("/application support/") {
            if p.starts_with("/library/") || p.contains("/users/shared/") {
                return LeftoverCategory::SystemSupport;
            }
            return LeftoverCategory::ApplicationSupport;
        }
        let home_dot = format!("{}/.", self.profile.home.to_lowercase());
        if p.starts_with(&home_dot) {
            return LeftoverCategory::HomeHidden;
        }
        if p.starts_with("/usr/local/") || p.starts_with("/opt/homebrew/") || p.starts_with("/library/") || p.starts_with("/users/shared") {
            return LeftoverCategory::SystemSupport;
        }
        LeftoverCategory::Other
    }

    pub fn adjust_risk(&self, category: LeftoverCategory, path: &str, risk: RiskLevel, default_selected: bool) -> (RiskLevel, bool) {
        let p = path.to_lowercase();
        if (p.starts_with("/usr/local/var/") || p.starts_with("/opt/homebrew/var/")) && p.contains("/var/") {
            return (RiskLevel::Caution, false);
        }
        if p.starts_with(&format!("{}/documents", self.profile.home.to_lowercase()))
            || p.starts_with(&format!("{}/desktop", self.profile.home.to_lowercase()))
        {
            return (RiskLevel::Caution, false);
        }
        if p.ends_with("/.kube") || p.ends_with("/.aws") {
            return (RiskLevel::Caution, false);
        }
        match category {
            LeftoverCategory::Caches | LeftoverCategory::Logs | LeftoverCategory::Symlinks | LeftoverCategory::RecentFiles => {
                (RiskLevel::Safe, true)
            }
            LeftoverCategory::ApplicationSupport
            | LeftoverCategory::Containers
            | LeftoverCategory::GroupContainers
            | LeftoverCategory::WebKit
            | LeftoverCategory::HomeHidden
                if risk != RiskLevel::Safe =>
            {
                (RiskLevel::Caution, default_selected)
            }
            _ => (risk, default_selected),
        }
    }

    pub fn evaluate(
        &self,
        path: &str,
        context_category: LeftoverCategory,
        is_second_level_vendor_child: bool,
        inside_diagnostic_reports: bool,
    ) -> Option<MatchVerdict> {
        let std = lexical_standardize(path).to_string_lossy().into_owned();
        if self.safety.is_path_protected(&std) {
            return None;
        }
        if std.contains("/.Trash/") || std.ends_with("/.DS_Store") {
            return None;
        }

        let item_name = Path::new(&std)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let norm = normalize(&item_name);
        let lower_name = item_name.to_lowercase();

        if norm.is_empty() || Self::always_skip_norm(&norm) {
            return None;
        }
        if self.profile.is_other_channel_variant(&lower_name) {
            return None;
        }
        if Self::is_uuid_string(&item_name) {
            // UUID 命名的容器只由元数据扫描精确认领
            return None;
        }

        if !self.profile.is_apple_app {
            if lower_name.starts_with("com.apple") || lower_name.starts_with("apple.") || norm.starts_with("comapple") {
                return None;
            }
            if std.starts_with("/Library/Apple") || std.contains("/com.apple.") {
                return None;
            }
        }

        if self.is_excluded_by_rules(&std, &item_name) {
            return None;
        }

        // 已知专属精确路径直接命中（如 VS Code 的 Application Support/Code、~/.vscode）
        if self.profile.force_include_paths.iter().any(|inc| *inc == std) {
            let cat = self.category_for_path(&std);
            let (risk, sel) = self.adjust_risk(cat, &std, RiskLevel::Standard, true);
            return Some(MatchVerdict {
                category: cat,
                risk,
                confidence: 0.99,
                reason: "已知专属配置/数据目录规则命中".into(),
                default_selected: sel,
            });
        }

        let base_cat = if context_category == LeftoverCategory::Other {
            self.category_for_path(&std)
        } else {
            context_category
        };
        let mut verdict: Option<MatchVerdict> = None;

        // 1. Bundle ID / baseBundleID
        let (hit, is_base, reason) = self.profile.matches_bundle_id(&item_name);
        if hit {
            verdict = Some(MatchVerdict {
                category: base_cat,
                risk: if matches!(base_cat, LeftoverCategory::Caches | LeftoverCategory::Logs) { RiskLevel::Safe } else { RiskLevel::Standard },
                confidence: if is_base { 0.95 } else { 1.0 },
                reason,
                default_selected: true,
            });
        }

        // 1b. 最近打开记录
        if verdict.is_none() && context_category == LeftoverCategory::RecentFiles {
            if !self.profile.normalized_bundle_id.is_empty() && norm.starts_with(&self.profile.normalized_bundle_id) {
                verdict = Some(MatchVerdict {
                    category: LeftoverCategory::RecentFiles,
                    risk: RiskLevel::Safe,
                    confidence: 1.0,
                    reason: "最近打开记录与 Bundle ID 对应".into(),
                    default_selected: true,
                });
            }
        }

        // 2. App Groups 命中文件名
        if verdict.is_none() {
            for g in &self.profile.app_groups {
                if g.chars().count() < 5 {
                    continue;
                }
                let gl = g.to_lowercase();
                if lower_name == gl || lower_name.starts_with(&format!("{gl}.")) || lower_name.contains(&format!("{gl}.")) {
                    verdict = Some(MatchVerdict {
                        category: base_cat,
                        risk: RiskLevel::Caution,
                        confidence: 0.98,
                        reason: format!("匹配应用声明的 App Group ({g})"),
                        default_selected: true,
                    });
                    break;
                }
            }
        }

        // 3. Team ID + 应用标识组合
        if verdict.is_none() {
            if let Some(tid) = &self.profile.team_id {
                let tidl = tid.to_lowercase();
                if tid.chars().count() >= 6 && lower_name.starts_with(&format!("{tidl}.")) {
                    let rem = &lower_name[tidl.len() + 1..];
                    let rem_norm = normalize(rem);
                    if self.profile.tokens.iter().any(|t| t.chars().count() >= 3 && rem_norm.contains(t)) {
                        verdict = Some(MatchVerdict {
                            category: base_cat,
                            risk: RiskLevel::Caution,
                            confidence: 0.95,
                            reason: format!("Team ID ({tid}) + 应用标识组合匹配"),
                            default_selected: true,
                        });
                    }
                }
            }
        }

        // 4. 特殊规则 include 关键词
        if verdict.is_none() {
            for rule in &self.profile.rules {
                if rule.exclude_keywords.iter().any(|kw| norm.contains(kw)) {
                    continue;
                }
                if rule.include_keywords.iter().any(|kw| kw.chars().count() >= 5 && norm.contains(kw)) {
                    verdict = Some(MatchVerdict {
                        category: base_cat,
                        risk: RiskLevel::Standard,
                        confidence: 0.9,
                        reason: "已知应用专属命名规则命中".into(),
                        default_selected: true,
                    });
                    break;
                }
            }
        }

        // 5. 应用名/产品词边界匹配
        if verdict.is_none() {
            if let Some(re) = &self.profile.boundary_regex {
                if re.is_match(&lower_name) {
                    let risk = match base_cat {
                        LeftoverCategory::Caches | LeftoverCategory::Logs => RiskLevel::Safe,
                        LeftoverCategory::ApplicationSupport
                        | LeftoverCategory::Containers
                        | LeftoverCategory::HomeHidden
                        | LeftoverCategory::SystemSupport => RiskLevel::Caution,
                        _ => RiskLevel::Standard,
                    };
                    verdict = Some(MatchVerdict {
                        category: base_cat,
                        risk,
                        confidence: if is_second_level_vendor_child { 0.92 } else { 0.86 },
                        reason: "应用名称边界匹配（避免子串误伤）".into(),
                        default_selected: true,
                    });
                }
            }
        }

        // 6. 长强词无分隔包含（>=6 字符）
        if verdict.is_none() {
            for t in &self.profile.deep_tokens {
                if norm.contains(t) {
                    verdict = Some(MatchVerdict {
                        category: base_cat,
                        risk: if matches!(base_cat, LeftoverCategory::Caches | LeftoverCategory::Logs) { RiskLevel::Safe } else { RiskLevel::Caution },
                        confidence: 0.78,
                        reason: format!("深度模式：长特征词包含匹配 ({t})"),
                        default_selected: true,
                    });
                    break;
                }
            }
        }

        // 7. Bundle ID 后两段组合
        if verdict.is_none() && !self.profile.last_two_norm.is_empty() && self.profile.last_two_norm.chars().count() >= 8 {
            if norm.contains(&self.profile.last_two_norm) {
                verdict = Some(MatchVerdict {
                    category: base_cat,
                    risk: RiskLevel::Standard,
                    confidence: 0.85,
                    reason: "Bundle ID 末两段组合匹配".into(),
                    default_selected: true,
                });
            }
        }

        // 8. 崩溃报告目录文件名前缀
        if verdict.is_none() && inside_diagnostic_reports {
            let path_stem = Path::new(self.profile.app_bundle_path.as_str())
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            for raw in [&self.profile.target_name, &path_stem] {
                let p = raw.to_lowercase();
                if p.chars().count() >= 4
                    && (lower_name.starts_with(&format!("{p} "))
                        || lower_name.starts_with(&format!("{p}-"))
                        || lower_name.starts_with(&format!("{p}.")))
                {
                    verdict = Some(MatchVerdict {
                        category: LeftoverCategory::Logs,
                        risk: RiskLevel::Safe,
                        confidence: 0.92,
                        reason: "崩溃/诊断报告文件名前缀匹配".into(),
                        default_selected: true,
                    });
                    break;
                }
            }
        }

        verdict.map(|mut v| {
            let (r, s) = self.adjust_risk(v.category, &std, v.risk, v.default_selected);
            v.risk = r;
            v.default_selected = s;
            v
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AppSource;

    fn make_target(name: &str, bid: &str, path: &str) -> AppTarget {
        AppTarget {
            id: path.into(),
            name: name.into(),
            bundle_id: bid.into(),
            version: "1.0".into(),
            path: path.into(),
            size_bytes: 0,
            size_known: true,
            source: AppSource::UserApp,
            is_system: false,
            is_running: false,
            team_id: None,
            extra_tokens: vec![],
            brew_token: None,
        }
    }

    #[test]
    fn vscode_matches_code_support_but_not_insiders_or_vendor_root() {
        let t = make_target("Visual Studio Code", "com.microsoft.VSCode", "/Applications/Visual Studio Code.app");
        let m = LeftoverMatcher::new(AppProfile::build(&t, "/Users/tester", None, vec![]));
        let h = "/Users/tester/Library";

        assert!(m.evaluate(&format!("{h}/Application Support/Code"), LeftoverCategory::ApplicationSupport, false, false).is_some());
        assert!(m.evaluate(&format!("{h}/Caches/com.microsoft.VSCode"), LeftoverCategory::Caches, false, false).is_some());
        // VS Code Insiders 不能匹配
        assert!(m.evaluate(&format!("{h}/Application Support/Code - Insiders"), LeftoverCategory::ApplicationSupport, false, false).is_none());
        assert!(m.evaluate(&format!("{h}/Application Support/Code Insiders"), LeftoverCategory::ApplicationSupport, false, false).is_none());
        // 共享厂商根目录 Microsoft 绝不能匹配
        assert!(m.evaluate(&format!("{h}/Application Support/Microsoft"), LeftoverCategory::ApplicationSupport, false, false).is_none());
        assert!(m.evaluate("/Library/Application Support/Microsoft", LeftoverCategory::SystemSupport, false, false).is_none());
    }

    #[test]
    fn chrome_matches_vendor_subfolder_not_sibling_or_canary() {
        let t = make_target("Google Chrome", "com.google.Chrome", "/Applications/Google Chrome.app");
        let m = LeftoverMatcher::new(AppProfile::build(&t, "/Users/tester", None, vec![]));
        let h = "/Users/tester/Library";

        assert!(m.evaluate(&format!("{h}/Application Support/Google/Chrome"), LeftoverCategory::ApplicationSupport, true, false).is_some());
        // Google 其他产品不能匹配
        assert!(m.evaluate(&format!("{h}/Application Support/Google/DriveFS"), LeftoverCategory::ApplicationSupport, true, false).is_none());
        assert!(m.evaluate(&format!("{h}/Application Support/Google/Google Earth"), LeftoverCategory::ApplicationSupport, true, false).is_none());
        // Chrome Canary 是不同应用
        assert!(m.evaluate(&format!("{h}/Preferences/com.google.Chrome.canary.plist"), LeftoverCategory::Preferences, false, false).is_none());
        assert!(m.evaluate(&format!("{h}/Preferences/com.google.Chrome.plist"), LeftoverCategory::Preferences, false, false).is_some());
    }

    #[test]
    fn generic_tokens_never_substring_match() {
        let t = make_target("Go", "org.golang.go", "/usr/local/go/bin/go");
        let m = LeftoverMatcher::new(AppProfile::build(&t, "/Users/tester", None, vec![]));
        let h = "/Users/tester/Library";
        assert!(m.evaluate(&format!("{h}/Application Support/django"), LeftoverCategory::ApplicationSupport, false, false).is_none());
    }

    #[test]
    fn launchd_base_bundle_and_jetbrains_versions_match() {
        let t = make_target("Bartender 6", "com.surteesstudios.Bartender", "/Applications/Bartender 6.app");
        let m = LeftoverMatcher::new(AppProfile::build(&t, "/Users/tester", None, vec![]));
        assert!(m.evaluate("/Library/LaunchDaemons/com.surteesstudios.BartenderHelper.plist", LeftoverCategory::LaunchDaemons, false, false).is_some());

        let ij = make_target("IntelliJ IDEA", "com.jetbrains.intellij", "/Applications/IntelliJ IDEA.app");
        let m2 = LeftoverMatcher::new(AppProfile::build(&ij, "/Users/tester", None, vec![]));
        assert!(m2.evaluate("/Users/tester/Library/Application Support/JetBrains/IntelliJIdea2024.3", LeftoverCategory::ApplicationSupport, true, false).is_some());
        assert!(m2.evaluate("/Users/tester/Library/Application Support/JetBrains/PyCharm2024.3", LeftoverCategory::ApplicationSupport, true, false).is_none());
        assert!(m2.evaluate("/Users/tester/Library/Application Support/JetBrains", LeftoverCategory::ApplicationSupport, false, false).is_none());
    }
}
