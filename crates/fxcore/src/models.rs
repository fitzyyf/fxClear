use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppSource {
    UserApp,
    SystemApp,
    HomebrewCask,
    HomebrewFormula,
    CustomPath,
}

impl AppSource {
    pub fn label(self) -> &'static str {
        match self {
            AppSource::UserApp => "应用",
            AppSource::SystemApp => "系统应用",
            AppSource::HomebrewCask => "Brew Cask",
            AppSource::HomebrewFormula => "Brew Formula",
            AppSource::CustomPath => "自定义",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppTarget {
    pub id: String,
    pub name: String,
    pub bundle_id: String,
    pub version: String,
    pub path: String,
    pub size_bytes: u64,
    pub size_known: bool,
    pub source: AppSource,
    pub is_system: bool,
    pub is_running: bool,
    pub team_id: Option<String>,
    pub extra_tokens: Vec<String>,
    pub brew_token: Option<String>,
}

impl AppTarget {
    pub fn is_brew_formula(&self) -> bool {
        self.source == AppSource::HomebrewFormula
    }

    pub fn from_path(path: &str) -> Self {
        Self {
            id: path.to_string(),
            name: String::new(),
            bundle_id: String::new(),
            version: String::new(),
            path: path.to_string(),
            size_bytes: 0,
            size_known: false,
            source: AppSource::CustomPath,
            is_system: false,
            is_running: false,
            team_id: None,
            extra_tokens: Vec::new(),
            brew_token: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LeftoverCategory {
    AppBundle,
    Preferences,
    ApplicationSupport,
    Caches,
    Logs,
    Containers,
    GroupContainers,
    LaunchAgents,
    LaunchDaemons,
    Helpers,
    HttpStorage,
    WebKit,
    SavedState,
    ApplicationScripts,
    Receipts,
    Symlinks,
    Plugins,
    RecentFiles,
    HomeHidden,
    SystemSupport,
    Other,
}

impl LeftoverCategory {
    pub fn title(self) -> &'static str {
        match self {
            Self::AppBundle => "应用本体",
            Self::Preferences => "偏好与配置文件",
            Self::ApplicationSupport => "应用支持数据",
            Self::Caches => "缓存文件",
            Self::Logs => "日志与崩溃报告",
            Self::Containers => "沙盒容器（含 UUID 隐藏容器）",
            Self::GroupContainers => "群组共享容器",
            Self::LaunchAgents => "用户后台启动项",
            Self::LaunchDaemons => "系统守护进程",
            Self::Helpers => "特权助手工具",
            Self::HttpStorage => "网络与 Cookie 存储",
            Self::WebKit => "WebKit 数据",
            Self::SavedState => "窗口与状态恢复",
            Self::ApplicationScripts => "应用脚本",
            Self::Receipts => "安装包回执 (pkgutil)",
            Self::Symlinks => "指向应用的命令行软链接",
            Self::Plugins => "插件与扩展组件",
            Self::RecentFiles => "最近打开记录",
            Self::HomeHidden => "主目录隐藏配置",
            Self::SystemSupport => "系统级支持目录",
            Self::Other => "其他深度匹配",
        }
    }

    pub fn order(self) -> u32 {
        match self {
            Self::AppBundle => 0,
            Self::Preferences => 1,
            Self::ApplicationSupport => 2,
            Self::Caches => 3,
            Self::Containers => 4,
            Self::GroupContainers => 5,
            Self::LaunchAgents => 6,
            Self::LaunchDaemons => 7,
            Self::Helpers => 8,
            Self::Logs => 9,
            Self::HttpStorage => 10,
            Self::WebKit => 11,
            Self::SavedState => 12,
            Self::ApplicationScripts => 13,
            Self::Symlinks => 14,
            Self::Plugins => 15,
            Self::RecentFiles => 16,
            Self::HomeHidden => 17,
            Self::SystemSupport => 18,
            Self::Receipts => 19,
            Self::Other => 20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskLevel {
    Safe,
    Standard,
    Caution,
    Sensitive,
}

impl RiskLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Safe => "缓存/可重建",
            Self::Standard => "常规残留",
            Self::Caution => "含用户数据",
            Self::Sensitive => "谨慎核对",
        }
    }

    pub fn order(self) -> u8 {
        match self {
            Self::Safe => 0,
            Self::Standard => 1,
            Self::Caution => 2,
            Self::Sensitive => 3,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemovalAction {
    Path(String),
    Command(Vec<String>),
    PkgutilForget(String),
    DockRemove(String),
}

impl RemovalAction {
    pub fn key(&self) -> String {
        match self {
            Self::Path(p) => format!("path:{p}"),
            Self::Command(c) => format!("cmd:{}", c.join(" ")),
            Self::PkgutilForget(id) => format!("pkg:{id}"),
            Self::DockRemove(p) => format!("dock:{p}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeftoverItem {
    pub id: String,
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub category: LeftoverCategory,
    pub risk: RiskLevel,
    pub default_selected: bool,
    pub reason: String,
    pub confidence: f64,
    pub action: RemovalAction,
    pub needs_admin: bool,
}

impl LeftoverItem {
    pub fn new(
        path: &str,
        category: LeftoverCategory,
        risk: RiskLevel,
        default_selected: bool,
        reason: impl Into<String>,
        confidence: f64,
    ) -> Self {
        let name = std::path::Path::new(path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string());
        Self {
            id: format!("path:{path}"),
            path: path.to_string(),
            name,
            size_bytes: 0,
            category,
            risk,
            default_selected,
            reason: reason.into(),
            confidence,
            action: RemovalAction::Path(path.to_string()),
            needs_admin: false,
        }
    }

    pub fn with_action(mut self, action: RemovalAction, display_name: &str) -> Self {
        self.id = action.key();
        self.action = action;
        self.name = display_name.to_string();
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DevGroup {
    PackageManager,
    LanguageRuntime,
    IdeBuild,
    SdkRuntime,
    ContainerVm,
    AiModels,
}

impl DevGroup {
    pub fn title(self) -> &'static str {
        match self {
            Self::PackageManager => "包管理器缓存",
            Self::LanguageRuntime => "语言与依赖仓库",
            Self::IdeBuild => "IDE 与构建产物",
            Self::SdkRuntime => "SDK 与运行时版本",
            Self::ContainerVm => "容器与虚拟化",
            Self::AiModels => "AI 模型与数据缓存",
        }
    }

    pub fn all() -> [Self; 6] {
        [
            Self::PackageManager,
            Self::LanguageRuntime,
            Self::IdeBuild,
            Self::SdkRuntime,
            Self::ContainerVm,
            Self::AiModels,
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevCleanItem {
    pub id: String,
    pub group: DevGroup,
    pub title: String,
    pub detail: String,
    pub paths: Vec<String>,
    pub command: Option<Vec<String>>,
    pub command_note: Option<String>,
    pub size_bytes: u64,
    pub size_known: bool,
    pub risk: RiskLevel,
    pub default_selected: bool,
    pub use_owner_command: bool,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

impl DevCleanItem {
    pub fn new(id: &str, group: DevGroup, title: &str, detail: &str, risk: RiskLevel, default_selected: bool) -> Self {
        Self {
            id: id.to_string(),
            group,
            title: title.to_string(),
            detail: detail.to_string(),
            paths: Vec::new(),
            command: None,
            command_note: None,
            size_bytes: 0,
            size_known: false,
            risk,
            default_selected,
            use_owner_command: false,
            enabled: true,
            disabled_reason: None,
        }
    }

    pub fn with_paths(mut self, paths: Vec<String>) -> Self {
        self.paths = paths.into_iter().filter(|p| path_exists(p)).collect();
        self
    }

    pub fn with_command(mut self, cmd: Vec<String>, note: &str) -> Self {
        self.command = Some(cmd);
        self.command_note = Some(note.to_string());
        self.use_owner_command = true;
        self
    }

    pub fn is_applicable(&self) -> bool {
        self.command.is_some() || !self.paths.is_empty()
    }
}

pub fn path_exists(p: &str) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrphanItem {
    pub id: String,
    pub path: String,
    pub name: String,
    pub inferred_identifier: String,
    pub size_bytes: u64,
    pub size_known: bool,
    pub reason: String,
    pub confidence: f64,
    pub needs_admin: bool,
    pub kind_label: String,
    #[serde(default)]
    pub verdict: u8, // 0=推荐清理（铁证） 1=核对后可删（较确定） 2=拿不准的猜测（默认隐藏）
    #[serde(default)]
    pub plain_source: String, // 人话来源软件名，如 Kiri、XMind、深信服 aTrust
    #[serde(default)]
    pub plain_what: String,    // 人话一句话解释它是什么、删了会怎样
    #[serde(default)]
    pub last_modified_ts: i64, // 最后写入/修改时间戳（秒），用于时间画像与近期活跃保护
    /// 执行动作（真实路径文件为 Path，已卸载回执为 PkgutilForget，Dock 失效图标为 DockRemove）
    #[serde(default = "default_path_action")]
    pub action: RemovalAction,
}
fn default_path_action() -> RemovalAction { RemovalAction::Path(String::new()) }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub id: String,
    pub timestamp: i64,
    pub date_text: String,
    pub title: String,
    pub mode: String,
    pub requested_count: usize,
    pub trashed_count: usize,
    pub deleted_count: usize,
    pub failed_count: usize,
    pub freed_bytes: u64,
    pub trashed_bytes: u64,
    #[serde(default)]
    pub vault_stored_count: usize,
    #[serde(default)]
    pub vault_stored_bytes: u64,
    pub failures: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RemovalReport {
    pub requested_count: usize,
    pub removed_count: usize,
    pub trashed_count: usize,
    pub deleted_count: usize,
    pub failed_count: usize,
    pub freed_bytes: u64,
    pub trashed_bytes: u64,
    pub vault_stored_count: usize,
    pub vault_stored_bytes: u64,
    pub vault_batch_id: Option<String>,
    pub failures: Vec<String>,
    pub admin_cancelled: bool,
}

impl RemovalReport {
    pub fn summary_text(&self) -> String {
        let mut parts = vec![format!("处理 {} 项", self.requested_count)];
        if self.vault_stored_count > 0 {
            parts.push(format!("已放入保险箱暂存 {} 项（{}，可在清理记录中一键还原）", self.vault_stored_count, format_bytes(self.vault_stored_bytes)));
        }
        if self.trashed_count > 0 {
            parts.push(format!("移入废纸篓 {} 项（{}，清倒废纸篓后释放）", self.trashed_count, format_bytes(self.trashed_bytes)));
        }
        if self.deleted_count > 0 {
            parts.push(format!("直接清除 {} 项（已释放 {}）", self.deleted_count, format_bytes(self.freed_bytes)));
        }
        if self.failed_count > 0 {
            parts.push(format!("失败/跳过 {} 项", self.failed_count));
        }
        parts.join("；")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ScanOptions {
    pub deep: bool,
    pub use_spotlight: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self { deep: true, use_spotlight: true }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalMode {
    Vault,
    Trash,
    Permanent,
}

impl RemovalMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Vault => "保险箱暂存（随时一键还原）",
            Self::Trash => "移到废纸篓（可恢复）",
            Self::Permanent => "直接彻底删除",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlannedItem {
    pub label: String,
    pub action: RemovalAction,
    pub size_bytes: u64,
}

/// 仅用于 Scripts/ablation_study.py 消融实验的单因子关闭开关；正常启动未设置 FXC_ABLATION_DISABLE 时恒返回 true。
pub fn ablation_factor_enabled(factor: &str) -> bool {
    match std::env::var("FXC_ABLATION_DISABLE") {
        Ok(list) => !list.split(',').any(|x| x.trim() == factor),
        Err(_) => true,
    }
}

/// 可再生性：决定一项数据能否自动清理、是否值得放进保险箱暂存的唯一底线属性。
/// 与「GoalPolicy（磁盘优先等目标权重）」解耦：目标只影响排序，绝不突破这里的安全底线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Regenerability {
    /// 纯缓存/运行日志：系统可自行重建，直接物理回收，进保险箱等 30 天只会造成「假释放」
    PureCache,
    /// 可重下但成本较高的依赖仓库（store / repo / GOMODCACHE 等）：手动可清，自动守护禁入
    RebuildableCostly,
    /// 可快照还原的配置与用户数据：必须带快照（保险箱）才允许改动
    Snapshotable,
    /// 不可再生数据（聊天库、文档、会话记录等）：默认不触碰
    Irreplaceable,
}

impl Regenerability {
    pub fn allows_vaultless_purge(self) -> bool {
        matches!(self, Self::PureCache)
    }

    pub fn allows_auto_guard(self) -> bool {
        matches!(self, Self::PureCache)
    }
}

/// 严格判断路径是否为「非 Apple 应用的纯缓存或日志文件」，用于保险箱模式下的直接回收分流。
/// 保守白名单：仅 `<home>/Library/Caches/<非 com.apple 域>` 子目录（或其内部路径）与 `<home>/Library/Logs/...`，
/// 绝不包含 Preferences、Application Support、Containers、Group Containers、包管理器 store 与数据库文件。
pub fn is_renewable_cache_path(path: &str, home: &str) -> bool {
    let p = std::path::Path::new(path);
    if p.extension().and_then(|s| s.to_str()).map(|e| matches!(e.to_ascii_lowercase().as_str(), "sqlite" | "sqlite3" | "db" | "db3")) == Some(true) {
        return false;
    }
    if path.ends_with("-wal") || path.ends_with("-shm") {
        return false;
    }
    let home_norm = home.trim_end_matches('/');
    let caches_prefix = format!("{home_norm}/Library/Caches/");
    if let Some(rest) = path.strip_prefix(&caches_prefix) {
        let first_seg = rest.split('/').next().unwrap_or("");
        // 必须是某个具体应用的缓存子目录（或其内部路径），不能是 Caches 根目录本身；排除 Apple 系统缓存与隐藏目录
        return !first_seg.is_empty() && first_seg != ".." && !first_seg.starts_with("com.apple") && !first_seg.starts_with('.');
    }
    let logs_prefix = format!("{home_norm}/Library/Logs/");
    if let Some(rest) = path.strip_prefix(&logs_prefix) {
        let first_seg = rest.split('/').next().unwrap_or("");
        return !first_seg.is_empty() && !first_seg.starts_with("com.apple") && !first_seg.starts_with('.');
    }
    false
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit < UNITS.len() - 1 {
        val /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1}\u{00A0}{}", UNITS[unit])
    }
}

pub fn normalize_lexical(path: &PathBuf) -> PathBuf {
    path.clone()
}


#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentCacheKind {
    PureCache,      // 纯缓存/编译缓存（默认勾）
    Log,            // 运行日志（默认勾）
    SessionHistory, // 会话历史记录（默认不勾，支持保留最近 N 天）
    FileSnapshot,   // 文件修改历史快照（默认不勾，谨慎）
}

impl AgentCacheKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::PureCache => "纯缓存",
            Self::Log => "运行日志",
            Self::SessionHistory => "会话历史",
            Self::FileSnapshot => "文件快照",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCacheItem {
    pub id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub kind: AgentCacheKind,
    pub title: String,
    pub detail: String,
    pub paths: Vec<String>,
    pub size_bytes: u64,
    pub size_known: bool,
    pub default_selected: bool,
    pub risk: RiskLevel,
    /// 会话历史类专用：只包含这些目录下匹配扩展名的文件，按天数过滤
    pub scan_extensions: Vec<String>,
}


#[cfg(test)]
mod regenerability_tests {
    use super::*;

    #[test]
    fn pure_cache_path_only_whitelists_user_caches_and_logs() {
        let home = "/Users/tester";
        assert!(is_renewable_cache_path("/Users/tester/Library/Caches/com.example.app/chunks/a.tmp", home));
        assert!(is_renewable_cache_path("/Users/tester/Library/Caches/org.mozilla.firefox", home));
        assert!(is_renewable_cache_path("/Users/tester/Library/Logs/MyApp/debug.log", home));
        // Caches 根目录本身不直删；具体应用缓存目录整体可直删
        assert!(!is_renewable_cache_path("/Users/tester/Library/Caches", home));
        // Apple 系统缓存与隐藏目录不碰
        assert!(!is_renewable_cache_path("/Users/tester/Library/Caches/com.apple.Safari/x", home));
        assert!(!is_renewable_cache_path("/Users/tester/Library/Caches/.private/x", home));
        // 配置、容器、个人数据、数据库绝不进纯缓存直删
        assert!(!is_renewable_cache_path("/Users/tester/Library/Preferences/com.example.app.plist", home));
        assert!(!is_renewable_cache_path("/Users/tester/Library/Application Support/App/data", home));
        assert!(!is_renewable_cache_path("/Users/tester/Library/Containers/com.example.app", home));
        assert!(!is_renewable_cache_path("/Users/tester/Library/Group Containers/TEAM.app", home));
        assert!(!is_renewable_cache_path("/Users/tester/Library/Caches/com.example.app/db.sqlite", home));
        assert!(!is_renewable_cache_path("/Users/tester/Library/Caches/com.example.app/x.sqlite3-wal", home));
        assert!(!Regenerability::RebuildableCostly.allows_vaultless_purge());
        assert!(Regenerability::PureCache.allows_vaultless_purge());
        assert!(!Regenerability::Irreplaceable.allows_auto_guard());
    }

    #[test]
    fn history_row_size_label_never_counts_staged_as_freed() {
        let mut r = crate::models::HistoryRecord {
            id: "1".into(), timestamp: 1, date_text: "2026".into(), title: "t".into(), mode: "保险箱暂存".into(),
            requested_count: 1, trashed_count: 0, deleted_count: 0, failed_count: 0, freed_bytes: 0,
            trashed_bytes: 0, vault_stored_count: 1, vault_stored_bytes: 50 * 1024 * 1024, failures: vec![],
        };
        assert_eq!(crate::history::history_row_size_label(&r), "已暂存");
        assert!(crate::history::space_summary_line(&r).contains("保险箱暂存"));
        r.vault_stored_bytes = 0;
        r.trashed_bytes = 10 * 1024 * 1024;
        r.mode = "移到废纸篓".into();
        assert_eq!(crate::history::history_row_size_label(&r), "待清倒");
        r.mode = "彻底删除".into();
        r.freed_bytes = 1024 * 1024;
        assert_eq!(crate::history::history_row_size_label(&r), crate::models::format_bytes(1024 * 1024));
        r.mode = "结束进程".into();
        r.freed_bytes = 0;
        r.vault_stored_bytes = 0;
        assert_eq!(crate::history::history_row_size_label(&r), "未结束");
        r.deleted_count = 1;
        assert_eq!(crate::history::history_row_size_label(&r), "已结束");
    }
}
