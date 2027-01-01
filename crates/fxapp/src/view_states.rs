//! 各功能页面的内聚状态结构体（从 FxClearApp 巨型结构体收编拆分）。
use std::collections::HashSet;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use fxcore::git_cleaner::{GitBackupRecord, GitCleanResult, GitLargeBlob, GitRepoInfo};

use fxcore::models::{OrphanItem, DevCleanItem};
use fxcore::port_mgr::PortBinding;

pub struct GitViewState {    pub mode_idx: usize,

    pub path_input: String,
    pub repo: Option<GitRepoInfo>,
    pub blobs: Vec<GitLargeBlob>,
    pub checked: HashSet<String>,
    pub min_mb: u32,
    pub scanning: bool,
    pub scan_stage: String,
    pub cancel: Arc<AtomicBool>,
    pub error: String,
    pub cleaning: bool,
    pub clean_stage: String,
    pub clean_cancel: Arc<AtomicBool>,
    pub last_result: Option<GitCleanResult>,
    pub last_summary: String,
    pub backups: Vec<GitBackupRecord>,
    pub action_running: bool,
    pub del_disk: bool,
    pub add_ignore: bool,
    pub pending_auto_scan: Option<String>,
    pub show_confirm: bool,
    pub pending_confirm_shas: HashSet<String>,
    pub auto_stash: bool,
    pub legacy_backup_refs: usize,
}

impl Default for GitViewState {
    fn default() -> Self {
        Self {
            path_input: String::new(),
            repo: None,
            blobs: Vec::new(),
            checked: HashSet::new(),
            min_mb: 10,
            scanning: false,
            scan_stage: String::new(),
            cancel: Arc::new(AtomicBool::new(false)),
            error: String::new(),
            cleaning: false,
            clean_stage: String::new(),
            clean_cancel: Arc::new(AtomicBool::new(false)),
            last_result: None,
            last_summary: String::new(),
            backups: Vec::new(),
            action_running: false,
            del_disk: false,
            add_ignore: true,
            pending_auto_scan: None,
            show_confirm: false,
            pending_confirm_shas: HashSet::new(),
            auto_stash: true,
            legacy_backup_refs: 0,
            mode_idx: 0,
        }
    }
}

pub struct ThreadViewState {
    pub target_pid: Option<i32>,
    pub target_name: String,
    pub live_list: Vec<fxcore::thread_analyzer::ThreadInfo>,
    pub live_loading: bool,
    pub live_auto: bool,
    pub live_gen: u64,
    pub stacks_gen: u64,
    pub diag_gen: u64,
    pub last_live_at: Option<std::time::Instant>,
    pub live_err: String,
    pub search: String,
    pub only_active: bool,
    pub stacks: std::collections::HashMap<u64, fxcore::thread_analyzer::SampledThread>,
    pub stacks_at: Option<std::time::Instant>,
    pub stacks_loading: bool,
    pub diag_loading: bool,
    pub diag_stage: String,
    pub diag: Option<fxcore::thread_analyzer::DeadlockDiagnosis>,
    pub selected_tid: Option<u64>,
}

impl Default for ThreadViewState {
    fn default() -> Self {
        Self {
            target_pid: None,
            target_name: String::new(),
            live_list: Vec::new(),
            live_loading: false,
            live_auto: true,
            live_gen: 0,
            stacks_gen: 0,
            diag_gen: 0,
            last_live_at: None,
            live_err: String::new(),
            search: String::new(),
            only_active: false,
            stacks: std::collections::HashMap::new(),
            stacks_at: None,
            stacks_loading: false,
            diag_loading: false,
            diag_stage: String::new(),
            diag: None,
            selected_tid: None,
        }
    }
}

pub struct BrewMarketViewState {
    pub market_items: Vec<fxcore::brew_market::BrewItem>,
    pub search_results: Vec<fxcore::brew_market::BrewItem>,
    pub market_loaded: bool,
    pub market_loading: bool,
    pub search_loading: bool,
    pub search_query: String,
    pub last_searched_query: String,
    pub tab_idx: usize,
    pub category_filter: String,
    pub only_uninstalled: bool,
    pub action_running: bool,
    pub action_label: String,
    pub action_logs: Vec<String>,
    pub log_expanded: bool,
    pub pending_uninstall: Option<(fxcore::brew_market::BrewKind, String, String)>,
    pub cancel_flag: Arc<AtomicBool>,
    pub dry_run: bool,
    pub dry_run_actions: Vec<(String, fxcore::brew_market::BrewKind, String)>,
}

impl Default for BrewMarketViewState {
    fn default() -> Self {
        Self {
            market_items: Vec::new(),
            search_results: Vec::new(),
            market_loaded: false,
            market_loading: false,
            search_loading: false,
            search_query: String::new(),
            last_searched_query: String::new(),
            tab_idx: 0,
            category_filter: String::new(),
            only_uninstalled: false,
            action_running: false,
            action_label: String::new(),
            action_logs: Vec::new(),
            log_expanded: true,
            pending_uninstall: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            dry_run: false,
            dry_run_actions: Vec::new(),
        }
    }
}

pub struct PortViewState {
    pub list: Vec<PortBinding>,
    pub auto: bool,
    pub search: String,
    pub only_listen: bool,
    pub listen_tab: usize,
    pub only_lan: bool,
    pub map_selected: String,
    pub only_external: bool,
    pub flow_only: bool,
    pub pending_kill: Option<(i32, u16)>,
    pub map_screen_nodes: Vec<(String, f32, f32)>,
    pub map_hovered: Option<String>,
    pub auto_refresh_paused: bool,
    pub protocols: std::collections::HashMap<String, fxcore::net_info::ProtocolAnalysis>,
    pub protocol_probing: bool,
    pub proto_next_try: Option<std::time::Instant>,
    pub star_collapsed: bool,
}

impl Default for PortViewState {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            auto: false,
            search: String::new(),
            only_listen: true,
            listen_tab: 1,
            only_lan: false,
            map_selected: String::new(),
            only_external: false,
            flow_only: false,
            pending_kill: None,
            map_screen_nodes: Vec::new(),
            map_hovered: None,
            auto_refresh_paused: false,
            protocols: std::collections::HashMap::new(),
            protocol_probing: false,
            proto_next_try: None,
            star_collapsed: false,
        }
    }
}

pub struct DedupViewState {    pub mode_idx: usize,
    pub dirs_input: String,
    pub keep_idx: usize,
    pub min_size_idx: usize,
    pub checked: HashSet<String>,

    pub groups: Vec<fxcore::dedup_cleaner::DuplicateGroup>,
    pub loading: bool,
    pub started: bool,
    pub stage: String,
    pub search: String,
    pub keep_policy_applied: usize,
    pub cancel: Arc<AtomicBool>,
}

impl Default for DedupViewState {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            loading: false,
            started: false,
            stage: String::new(),
            search: String::new(),
            keep_policy_applied: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            checked: HashSet::new(),
            min_size_idx: 0,
            keep_idx: 0,
            dirs_input: String::new(),
            mode_idx: 0,
        }
    }
}

pub struct OrphanViewState {
    pub items: Vec<OrphanItem>,
    pub checked: HashSet<String>,
    pub job_gen: u64,
    pub cancel: Arc<AtomicBool>,
    pub scanning: bool,
    pub stage: String,
    pub search: String,
    pub mode_idx: usize,
    pub peek_target: Option<(OrphanItem, Vec<String>)>,
    pub started: bool,
    pub excavate_kw: String,
    pub excavating: bool,
    pub excavate_stage: String,
    pub excavate_cancel: Arc<AtomicBool>,
    pub excavate_active: bool,
    pub excavate_items: Vec<OrphanItem>,
    pub family_open: HashSet<String>,
    pub perm_blocked_count: usize,
}

impl Default for OrphanViewState {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            checked: HashSet::new(),
            job_gen: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            scanning: false,
            stage: String::new(),
            search: String::new(),
            mode_idx: 0,
            peek_target: None,
            started: false,
            excavate_kw: String::new(),
            excavating: false,
            excavate_stage: String::new(),
            excavate_cancel: Arc::new(AtomicBool::new(false)),
            excavate_active: false,
            excavate_items: Vec::new(),
            family_open: HashSet::new(),
            perm_blocked_count: 0,
        }
    }
}

pub struct DevViewState {    pub sub_tab: usize,
    pub group_filter: usize,

    pub items: Vec<DevCleanItem>,
    pub checked: HashSet<String>,
    pub job_gen: u64,
    pub cancel: Arc<AtomicBool>,
    pub loading: bool,
    pub started: bool,
    pub search: String,
    pub only_recommended: bool,
    pub mode_idx: usize,
}

impl Default for DevViewState {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            checked: HashSet::new(),
            job_gen: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            loading: false,
            started: false,
            search: String::new(),
            only_recommended: false,
            mode_idx: 0,
            group_filter: 0,
            sub_tab: 0,
        }
    }
}

/// 「扫描清理」聚合页状态：动画图形舞台 + 分类筛选胶囊 + 可就地展开的无框单行列表。
pub struct ScanHubViewState {
    pub started: bool,
    pub scanning: bool,
    pub job_gen: u64,
    pub cancel: std::sync::Arc<AtomicBool>,
    pub stage: String,
    pub active_cat: Option<fxcore::scan_hub::ScanCategory>,
    pub enabled: [bool; 6],
    pub done_cats: std::collections::HashSet<fxcore::scan_hub::ScanCategory>,
    pub entries: Vec<fxcore::scan_hub::ScanEntry>,
    pub checked: HashSet<String>,
    pub mode_idx: usize,
    pub search: String,
    /// None = 推荐视图（只列纯缓存/日志推荐项）；Some(cat) = 该类别全部条目
    pub filter: Option<fxcore::scan_hub::ScanCategory>,
    /// 当前就地展开详情说明的条目 id
    pub expanded: HashSet<String>,
    /// 当前筛选列表是否展开全部条目（默认最多展示前 50 条）
    pub show_all: bool,
    pub pending_clean_ids: HashSet<String>,
}

impl Default for ScanHubViewState {
    fn default() -> Self {
        Self {
            started: false,
            scanning: false,
            job_gen: 0,
            cancel: std::sync::Arc::new(AtomicBool::new(false)),
            stage: String::new(),
            active_cat: None,
            enabled: [true; 6],
            done_cats: std::collections::HashSet::new(),
            entries: Vec::new(),
            checked: HashSet::new(),
            mode_idx: 0,
            search: String::new(),
            filter: None,
            expanded: HashSet::new(),
            show_all: false,
            pending_clean_ids: HashSet::new(),
        }
    }
}

impl ScanHubViewState {
    pub fn recommended_ids(&self) -> HashSet<String> {
        self.entries.iter().filter(|e| e.default_selected).map(|e| e.id.clone()).collect()
    }

    pub fn prune_missing(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        self.entries.retain(|e| e.still_on_disk());
        let alive: HashSet<&str> = self.entries.iter().map(|e| e.id.as_str()).collect();
        self.checked.retain(|id| alive.contains(id.as_str()));
        self.expanded.retain(|id| alive.contains(id.as_str()));
    }

    pub fn on_clean_done(&mut self, report: &fxcore::models::RemovalReport) {
        let submitted = std::mem::take(&mut self.pending_clean_ids);
        if !submitted.is_empty() {
            self.entries.retain(|e| {
                if !submitted.contains(&e.id) {
                    return true;
                }
                if report.admin_cancelled && e.needs_admin {
                    return true;
                }
                let has_path = e.planned.iter().any(|p| matches!(&p.action, fxcore::models::RemovalAction::Path(path) if !path.is_empty()));
                if has_path { e.still_on_disk() } else { false }
            });
        }
        self.prune_missing();
        let alive: HashSet<&str> = self.entries.iter().map(|e| e.id.as_str()).collect();
        self.checked.retain(|id| alive.contains(id.as_str()));
    }
}
