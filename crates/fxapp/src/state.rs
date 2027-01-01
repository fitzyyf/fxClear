use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use cpui::Waker;
use fxcore::app_inventory::{custom_app_target, list_installed_apps};
use fxcore::dev_cleaner::list_dev_items;
use fxcore::fsutil;
use fxcore::history::{append_history, load_history, make_record};
use fxcore::leftover_scanner::scan_leftovers;
use fxcore::models::{
    AgentCacheItem, AppTarget, DevCleanItem, HistoryRecord, LeftoverItem, ScanOptions,
};
use fxcore::launch_tweaks::{LaunchItem, SimpleToggle};
use fxcore::network_flow::NetworkFlowMonitor;
use fxcore::tcc_cleaner::{NotificationOrphan, TccOrphanRow};
use fxcore::vault::VaultBatch;
use fxcore::config::{load_config, AppConfig};
use fxcore::docker_mgr::{DockerImage, DockerStatus};
use fxcore::process_mgr::ProcessInfo;
use fxcore::updater::UpdateCandidate;
use fxcore::removal::execute_removal;

use crate::icons::IconCache;
use crate::worker::{ExecKind, PendingExec, WorkerMsg};

#[derive(Debug, Clone, PartialEq)]
pub enum ClusterPending {
    Quit { name: String, pids: Vec<i32>, force: bool },
    Restart { name: String, app_path: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum RouterPendingAction {
    DeleteMap { port: u16, proto: String },
    RebootUpnp,
    RebootHuawei,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NetFixPending {
    Action(fxcore::net_diag::NetworkActionKind),
    RestoreLatest,
}

pub struct FxClearApp {
    pub git: crate::view_states::GitViewState,
    pub threads: crate::view_states::ThreadViewState,
    pub brew: crate::view_states::BrewMarketViewState,
    pub port: crate::view_states::PortViewState,
    pub dedup: crate::view_states::DedupViewState,
    pub orphan_view: crate::view_states::OrphanViewState,
    pub scan_hub: crate::view_states::ScanHubViewState,
    /// 跨页通用行详情展开集合（key 带页面命名空间前缀），让所有专页共享「详情就地展开、不常驻长文」模型
    pub expanded_rows: HashSet<String>,
    /// 本机 App 使用频率数据（path -> (最后打开 Unix 时间戳, 累计打开次数)），由后台 mdls + atime 扫描填充
    pub app_usage_map: HashMap<String, (i64, u64)>,
    pub app_usage_loaded: bool,
    pub app_usage_loading: bool,
    pub dev: crate::view_states::DevViewState,
    pub tx: Sender<WorkerMsg>,
    pub rx: Receiver<WorkerMsg>,
    pub waker: Option<Waker>,
    pub icons: IconCache,

    pub page: usize,
    pub config: AppConfig,

    pub apps: Vec<AppTarget>,
    pub apps_loading: bool,
    pub pending_select_query: Option<String>,
    pub apps_gen: u64,
    pub apps_cancel: Arc<AtomicBool>,
    pub app_search: String,
    pub app_filter: usize, // 0 全部 1 普通应用 2 Brew / 运行中
    pub selected_app: Option<AppTarget>,
    pub size_cache: HashMap<String, u64>,
    pub manual_err: String,

    pub leftovers: Vec<LeftoverItem>,
    pub leftover_gen: u64,
    pub leftover_cancel: Arc<AtomicBool>,
    pub scanning: bool,
    pub scan_stage: String,
    pub checked: HashSet<String>,
    pub unchecked_manual: HashSet<String>,
    pub checked_initialized: bool,
    pub app_mode_idx: usize,



    pub exec_running: bool,
    /// 本次清理/卸载的视觉目标（用于粒子消散舞台展示名称与真实图标路径）
    pub exec_visual_name: String,
    pub exec_visual_path: String,
    /// 用户在清理/升级进行中请求退出（点红叉或 ⌘Q）时弹出二次确认窗
    pub quit_confirm_open: bool,
    /// 用户已在弹窗中明确点「仍然退出」（或确认时任务已结束）后放行退出，避免再次拦截
    pub force_quit_approved: bool,
    pub exec_cancel: Arc<AtomicBool>,
    pub exec_started_at: Option<Instant>,
    pub exec_gen: u64,
    pub exec_stage: String,
    pub exec_done: usize,
    pub exec_total: usize,
    pub pending_exec: Option<PendingExec>,
    pub open_confirm_now: bool,
    pub last_failures: Vec<String>,
    pub show_failures: bool,
    pub history: Vec<HistoryRecord>,
    pub history_open: HashSet<String>,
    pub toasts: Vec<(String, u8)>,
    pub disk_bytes: u64,
    pub disk_checked_at: Option<Instant>,
    pub fda: bool,
    pub updates: Vec<UpdateCandidate>,
    pub updates_loaded: bool,
    pub updates_checking: bool,
    pub updates_stage: String,
    pub updates_gen: u64,
    pub updates_only_brew: bool,
    pub update_search: String,
    pub update_checked: HashSet<String>,
    pub upgrading: bool,
    pub upgrade_cancel: Arc<AtomicBool>,
    pub upgrade_logs: Vec<String>,
    pub upgrade_scroll_bottom: bool,
    pub upgrades_done: usize,
    pub upgrades_total: usize,

    pub docker_status: Option<DockerStatus>,
    pub docker_images: Vec<DockerImage>,
    pub docker_loading: bool,
    pub docker_started: bool,
    pub docker_prune_checked: HashSet<String>,
    pub docker_img_checked: HashSet<String>,
    pub docker_contexts: Vec<fxcore::docker_mgr::EngineContext>,
    pub docker_selected_context: String,
    pub confirm_remove_context: Option<(String, Vec<String>)>,
    pub docker_search: String,

    pub procs: Vec<ProcessInfo>,
    pub proc_footprints: std::collections::HashMap<i32, (u64, u64)>,
    /// 0=按应用簇聚合（真实 footprint） 1=单进程列表
    pub proc_list_mode: usize,
    pub mem_pressure: Option<fxcore::mem_mgr::MemoryPressureInfo>,
    pub mem_pressure_loading: bool,
    pub mem_pressure_last: Option<Instant>,
    pub cluster_confirm: Option<ClusterPending>,
    pub mem_action_running: bool,
    pub net_diag: Option<fxcore::net_diag::NetDiagReport>,
    pub router_info: Option<fxcore::router_mgr::RouterInfo>,
    pub router_info_loading: bool,
    pub router_auto_started: bool,
    pub router_session: Option<fxcore::router_mgr::HuaweiSession>,
    pub router_session_info: Option<fxcore::router_mgr::RouterInfo>,
    pub router_session_loading: bool,
    pub router_action_running: bool,
    pub router_show_login: bool,
    pub router_show_add_map: bool,
    pub router_user: String,
    pub router_pass: String,
    pub router_map_ext: String,
    pub router_map_int: String,
    pub router_map_proto_tcp: bool,
    pub router_confirm: Option<RouterPendingAction>,
    pub router_tune: Option<fxcore::router_tune::TuneReport>,
    pub last_fda_guide_action: Option<bool>,
    pub router_tune_loading: bool,
    pub router_tune_auto_started: bool,
    pub mtu_original: Option<(String, u32)>,
    pub tune_confirm: Option<fxcore::router_tune::TuneAction>,
    pub tune_action_running: bool,
    pub net_diag_detail_open: bool,
    pub net_diag_loading: bool,
    pub net_diag_gen: u64,
    pub net_fix_running: bool,
    pub net_fix_confirm: Option<NetFixPending>,
    pub net_snapshots: Vec<fxcore::net_diag::NetFixSnapshotRecord>,
    pub net_snapshots_loaded: bool,
    pub procs_loading: bool,
    pub proc_auto: bool,
    pub last_proc_refresh: Option<Instant>,
    pub proc_search: String,
    pub proc_sort: usize,
    pub proc_only_apps: bool,
    pub confirm_kill: Option<(i32, bool, String)>,
    pub ports_loading: bool,
    pub ports_started: bool,
    pub last_port_refresh: Option<Instant>,
    pub vault_batches: Vec<VaultBatch>,
    pub vault_task_running: bool,
    pub confirm_purge_vault: Option<String>,
    pub agent_items: Vec<AgentCacheItem>,
    pub agent_checked: HashSet<String>,
    pub agent_loading: bool,
    pub agent_started: bool,
    pub agent_gen: u64,
    pub agent_cancel: Arc<AtomicBool>,
    pub agent_retention_days: u32,
    pub agent_mode_idx: usize,

    pub restart_requested: bool,
    pub theme_applied_key: String,
    pub launch_items: Vec<LaunchItem>,
    pub launch_loading: bool,
    pub launch_started: bool,
    pub launch_busy: bool,
    pub launch_show_apple: bool,
    pub launch_search: String,
    pub launch_filter_tab: usize,
    pub launch_status: Option<(String, bool)>,

    pub priv_started: bool,
    pub priv_loading: bool,
    pub priv_busy: bool,
    pub priv_tab: usize,
    pub priv_status: Option<(String, bool)>,
    pub priv_fda_ok: bool,
    pub notif_orphans: Vec<NotificationOrphan>,
    pub notif_checked: HashSet<usize>,
    pub tcc_rows: Vec<TccOrphanRow>,
    pub tcc_checked: HashSet<String>,
    pub tcc_manual_bid: String,

    pub simple_toggles: Vec<SimpleToggle>,
    pub toggles_loading: bool,
    pub tweaks_gk_anywhere: bool,
    pub tweaks_gk_supported: bool,
    pub quarantined_apps: Vec<(String, String)>,
    pub dequarantine_running: bool,
    pub dequarantine_toast: Option<(String, bool)>,
    pub tweaks_dark: bool,
    pub tweaks_accent: i32,
    pub tweaks_csr_text: String,
    pub confirm_gk_anywhere: bool,
    pub quit_for_hot_reload: bool,
    pub _hot_restored: bool,
    pub system_fonts: Vec<String>,
    pub system_fonts_loading: bool,
    pub font_select_value: usize,
    pub font_search_filter: String,
    pub flow_monitor: NetworkFlowMonitor,
    pub flow_rx: Option<std::sync::mpsc::Receiver<(f64, f64)>>,
    pub flow_cancel: Option<Arc<AtomicBool>>,
    pub flow_particles: Vec<FlowParticle>,
    pub flow_spawn_rx_accum: f32,
    pub flow_spawn_tx_accum: f32,
    pub flow_last_elapsed: f32,
    pub fda_effective: bool,
    pub fda_poll_last: Option<std::time::Instant>,
    pub confirm_reset_fda: bool,
    pub confirm_clear_history: bool,
    pub last_port_rates: std::collections::HashMap<i32, (f64, f64)>,
    pub update_checking: bool,
    pub update_info: Option<fxcore::self_update::RemoteRelease>,
    pub update_msg: String,
    pub update_running: bool,
    pub update_logs: Vec<String>,
    pub update_ready_tag: String,
    pub confirm_purge_legacy_backups: bool,
    pub social_items: Vec<fxcore::social_cleaner::SocialItem>,
    pub social_checked: std::collections::HashSet<String>,
    pub social_loading: bool,
    pub social_started: bool,
    pub social_filter: String,
    pub social_mode_idx: usize,
    pub social_quitting: bool,
    pub social_db_busy: bool,
    /// 暂停外部真实进程状态对 social_running_cache 的覆盖（测试隔离用，正式使用默认 false）
    pub social_running_auto_paused: bool,
    pub social_reset_target: Option<(String, Vec<String>)>,
    pub social_reset_confirm_text: String,
    pub social_status_msg: String,
    pub social_cancel: Arc<AtomicBool>,
    pub social_running_cache: std::collections::HashMap<String, bool>,
    pub social_running_last_poll: Option<std::time::Instant>,
    pub celebration: Option<crate::warmth::CelebrationState>,
    pub last_rendered_page: usize,
    pub page_switch_started: Option<std::time::Instant>,
    pub exec_mode_label_vault: bool,
    pub public_ip_info: Option<fxcore::net_info::PublicIpInfo>,
    pub net_routes: Option<fxcore::net_info::NetworkRoutesInfo>,
    pub upload_snapshot: Option<fxcore::upload_monitor::UploadSnapshot>,
    pub upload_worker_started: bool,
    pub upload_paused: bool,
    pub upload_only_uploaded: bool,
    pub upload_sort_idx: usize,
    pub upload_search: String,
    pub upload_pending_kill: Option<(i32, String)>,
    pub upload_running_flag: Arc<AtomicBool>,
    pub upload_paused_flag: Arc<AtomicBool>,
    pub upload_reset_flag: Arc<AtomicBool>,
    pub upload_tick_count: u64,
    pub zombie_items: Vec<fxcore::zombie_projects::ZombieBuildDir>,
    pub zombie_checked: HashSet<String>,
    pub zombie_loading: bool,
    pub zombie_started: bool,
    pub zombie_stage: String,
    pub zombie_search: String,
    pub zombie_min_idle_days: u32, // 30/60/90/180 默认 60
    pub zombie_only_recommended: bool,
    pub zombie_roots_input: String, // 自定义扫描目录（逗号分隔），空则自动检测常见项目根目录
    pub zombie_mode_idx: usize,
    pub zombie_cancel: Arc<AtomicBool>,
    pub vault_purge_days_idx: usize, // 0: 7天 1: 30天 2: 90天 3: 180天
    pub vault_confirm_purge_ids: Option<Vec<String>>, // 批量释放超期批次确认（存批次ID列表快照）
    pub vault_auto_purge_checked: bool,
    pub proc_view_tab: usize,
    pub guard: crate::feature_state::GuardHubState,
    pub sentinel: crate::feature_state::SentinelViewState,
    pub ledger: crate::feature_state::LedgerViewState,
    pub dep_slim: crate::feature_state::DepSlimViewState,
    pub apps_sub_tab: usize, // 应用管理子模块：0=应用卸载 1=应用更新 2=软件市场
    // 进程页视图切换：0=资源占用 1=线程与死锁
    pub sys_update_items: Vec<fxcore::system_update::SystemUpdateItem>,
    pub sys_update_history: Vec<(String, String, String)>,
    pub sys_update_checking: bool,
    pub sys_update_loaded: bool,
    pub sys_update_stage: String,
    pub sys_update_error: String,
    pub sys_update_cancel: Arc<AtomicBool>,
    pub mas_check_done: bool,
    pub mas_installed: bool,
    pub mas_outdated_items: Vec<fxcore::system_update::MasOutdatedItem>,
    pub mas_error: String,
    pub app_store_app_count: usize,
    pub public_ip_loading: bool,
    pub public_ip_error: String,
    pub public_ip_fetched_at: Option<std::time::Instant>,
    pub lan_ips: Vec<fxcore::net_info::LanIpInfo>,
}

impl FxClearApp {
    pub fn new_with_args(initial_page: usize, select_query: Option<String>) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let config = load_config();
        let mode_idx = (config.default_mode).min(2) as usize;
        let proc_auto = config.proc_auto_refresh;
let mut app = Self {
            git: crate::view_states::GitViewState::default(),
            threads: crate::view_states::ThreadViewState::default(),
            brew: crate::view_states::BrewMarketViewState::default(),
            port: crate::view_states::PortViewState::default(),
            dedup: crate::view_states::DedupViewState::default(),
            orphan_view: crate::view_states::OrphanViewState::default(),
            scan_hub: crate::view_states::ScanHubViewState::default(),
            expanded_rows: HashSet::new(),
            app_usage_map: HashMap::new(),
            app_usage_loaded: false,
            app_usage_loading: false,
            dev: crate::view_states::DevViewState::default(),
            tx: tx,
            rx: rx,
            waker: None,
            icons: IconCache::new(),
            page: initial_page,
            config: config,
            apps: Vec::new(),
            apps_loading: false,
            pending_select_query: select_query,
            apps_gen: 0,
            apps_cancel: Arc::new(AtomicBool::new(false)),
            app_search: String::new(),
            app_filter: 0,
            selected_app: None,
            size_cache: HashMap::new(),
            manual_err: String::new(),
            leftovers: Vec::new(),
            leftover_gen: 0,
            leftover_cancel: Arc::new(AtomicBool::new(false)),
            scanning: false,
            scan_stage: String::new(),
            checked: HashSet::new(),
            unchecked_manual: HashSet::new(),
            checked_initialized: false,
            app_mode_idx: mode_idx,
            exec_running: false,
            exec_visual_name: String::new(),
            exec_visual_path: String::new(),
            quit_confirm_open: false,
            force_quit_approved: false,
            exec_cancel: Arc::new(AtomicBool::new(false)),
            exec_started_at: None,
            exec_gen: 0,
            exec_stage: String::new(),
            exec_done: 0,
            exec_total: 0,
            pending_exec: None,
            open_confirm_now: false,
            last_failures: Vec::new(),
            show_failures: false,
            history: load_history(),
            history_open: HashSet::new(),
            toasts: Vec::new(),
            disk_bytes: fsutil::available_disk_bytes(),
            disk_checked_at: None,
            fda: fsutil::has_full_disk_access(),
            updates: Vec::new(),
            updates_loaded: false,
            updates_checking: false,
            updates_stage: String::new(),
            updates_gen: 0,
            updates_only_brew: true,
            update_search: String::new(),
            update_checked: HashSet::new(),
            upgrading: false,
            upgrade_cancel: Arc::new(AtomicBool::new(false)),
            upgrade_logs: Vec::new(),
            upgrade_scroll_bottom: false,
            upgrades_done: 0,
            upgrades_total: 0,
            docker_status: None,
            docker_images: Vec::new(),
            docker_loading: false,
            docker_started: false,
            docker_prune_checked: { let mut s = HashSet::new(); s.insert("builder".to_string()); s.insert("dangling".to_string()); s },
            docker_img_checked: HashSet::new(),
            docker_contexts: Vec::new(),
            docker_selected_context: String::new(),
            confirm_remove_context: None,
            docker_search: String::new(),
            procs: Vec::new(),
            proc_footprints: std::collections::HashMap::new(),
            proc_list_mode: 0,
            mem_pressure: None,
            mem_pressure_loading: false,
            mem_pressure_last: None,
            cluster_confirm: None,
            mem_action_running: false,
            net_diag: None,
            router_info: None,
            router_info_loading: false,
            router_auto_started: false,
            router_session: None,
            router_session_info: None,
            router_session_loading: false,
            router_action_running: false,
            router_show_login: false,
            router_show_add_map: false,
            router_user: String::new(),
            router_pass: String::new(),
            router_map_ext: String::new(),
            router_map_int: String::new(),
            router_map_proto_tcp: true,
            router_confirm: None,
            router_tune: None,
            last_fda_guide_action: None,
            router_tune_loading: false,
            router_tune_auto_started: false,
            mtu_original: None,
            tune_confirm: None,
            tune_action_running: false,
            net_diag_detail_open: false,
            net_diag_loading: false,
            net_diag_gen: 0,
            net_fix_running: false,
            net_fix_confirm: None,
            net_snapshots: Vec::new(),
            net_snapshots_loaded: false,
            procs_loading: false,
            proc_auto: proc_auto,
            last_proc_refresh: None,
            proc_search: String::new(),
            proc_sort: 0,
            proc_only_apps: false,
            confirm_kill: None,
            ports_loading: false,
            ports_started: false,
            last_port_refresh: None,
            vault_batches: fxcore::vault::list_vault_batches(),
            vault_task_running: false,
            confirm_purge_vault: None,
            agent_items: Vec::new(),
            agent_checked: HashSet::new(),
            agent_loading: false,
            agent_started: false,
            agent_gen: 0,
            agent_cancel: Arc::new(AtomicBool::new(false)),
            agent_retention_days: 30,
            agent_mode_idx: mode_idx,
            restart_requested: false,
            theme_applied_key: String::new(),
            launch_items: Vec::new(),
            launch_loading: false,
            launch_started: false,
            launch_busy: false,
            launch_show_apple: false,
            launch_search: String::new(),
            launch_filter_tab: 0,
            launch_status: None,
            priv_started: false,
            priv_loading: false,
            priv_busy: false,
            priv_tab: 0,
            priv_status: None,
            priv_fda_ok: false,
            notif_orphans: Vec::new(),
            notif_checked: HashSet::new(),
            tcc_rows: Vec::new(),
            tcc_checked: HashSet::new(),
            tcc_manual_bid: String::new(),
            simple_toggles: Vec::new(),
            toggles_loading: false,
            tweaks_gk_anywhere: false,
            tweaks_gk_supported: false,
            quarantined_apps: Vec::new(),
            dequarantine_running: false,
            dequarantine_toast: None,
            tweaks_dark: false,
            tweaks_accent: 0,
            tweaks_csr_text: String::new(),
            confirm_gk_anywhere: false,
            quit_for_hot_reload: false,
            _hot_restored: false,
            system_fonts: Vec::new(),
            system_fonts_loading: false,
            font_select_value: 0,
            font_search_filter: String::new(),
            flow_monitor: NetworkFlowMonitor::new(),
            flow_rx: None,
            flow_cancel: None,
            flow_particles: Vec::new(),
            flow_spawn_rx_accum: 0.0,
            flow_spawn_tx_accum: 0.0,
            flow_last_elapsed: 0.0,
            fda_effective: fxcore::fda::check_fda_effective() == fxcore::fda::FdaState::Effective,
            fda_poll_last: None,
            confirm_reset_fda: false,
            confirm_clear_history: false,
            last_port_rates: std::collections::HashMap::new(),
            update_checking: false,
            update_info: None,
            update_msg: String::new(),
            update_running: false,
            update_logs: Vec::new(),
            update_ready_tag: String::new(),
            confirm_purge_legacy_backups: false,
            social_items: Vec::new(),
            social_checked: std::collections::HashSet::new(),
            social_loading: false,
            social_started: false,
            social_filter: String::new(),
            social_mode_idx: 0,
            social_quitting: false,
            social_db_busy: false,
            social_running_auto_paused: false,
            social_reset_target: None,
            social_reset_confirm_text: String::new(),
            social_status_msg: String::new(),
            social_cancel: Arc::new(AtomicBool::new(false)),
            social_running_cache: std::collections::HashMap::new(),
            social_running_last_poll: None,
            celebration: None,
            last_rendered_page: 0,
            page_switch_started: None,
            exec_mode_label_vault: false,
            public_ip_info: None,
            net_routes: None,
            upload_snapshot: None,
            upload_worker_started: false,
            upload_paused: false,
            upload_only_uploaded: true,
            upload_sort_idx: 0,
            upload_search: String::new(),
            upload_pending_kill: None,
            upload_running_flag: Arc::new(AtomicBool::new(true)),
            upload_paused_flag: Arc::new(AtomicBool::new(false)),
            upload_reset_flag: Arc::new(AtomicBool::new(false)),
            upload_tick_count: 0,
            zombie_items: Vec::new(),
            zombie_checked: HashSet::new(),
            zombie_loading: false,
            zombie_started: false,
            zombie_stage: String::new(),
            zombie_search: String::new(),
            zombie_min_idle_days: 60,
            zombie_only_recommended: false,
            zombie_roots_input: String::new(),
            zombie_mode_idx: 0,
            zombie_cancel: Arc::new(AtomicBool::new(false)),
            vault_purge_days_idx: 1,
            vault_confirm_purge_ids: None,
            vault_auto_purge_checked: false,
            proc_view_tab: 0,
            guard: crate::feature_state::GuardHubState::default(),
            sentinel: crate::feature_state::SentinelViewState::default(),
            ledger: crate::feature_state::LedgerViewState::default(),
            dep_slim: crate::feature_state::DepSlimViewState::default(),
            apps_sub_tab: 0,
            sys_update_items: Vec::new(),
            sys_update_history: Vec::new(),
            sys_update_checking: false,
            sys_update_loaded: false,
            sys_update_stage: String::new(),
            sys_update_error: String::new(),
            sys_update_cancel: Arc::new(AtomicBool::new(false)),
            mas_check_done: false,
            mas_installed: false,
            mas_outdated_items: Vec::new(),
            mas_error: String::new(),
            app_store_app_count: 0,
            public_ip_loading: false,
            public_ip_error: String::new(),
            public_ip_fetched_at: None,
            lan_ips: Vec::new(),
        };
        app.dev.mode_idx = mode_idx;
        app.orphan_view.mode_idx = mode_idx;
        app
    }

    pub fn start_inventory(&mut self, waker: Waker) {
        self.apps_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.apps_cancel = Arc::clone(&cancel);
        self.apps_gen += 1;
        let job_gen = self.apps_gen;
        self.apps_loading = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut apps = list_installed_apps(false);
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            // 初次按名称排好序直接展示，大小由后台继续流式补齐
            let _ = tx.send(WorkerMsg::AppsLoaded { job_gen, apps: apps.clone() });
            for a in &mut apps {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if fxcore::models::path_exists(&a.path) {
                    a.size_bytes = fsutil::total_size(&a.path, &cancel);
                    if !cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(WorkerMsg::AppSize { job_gen, id: a.id.clone(), size: a.size_bytes });
                        waker.wake();
                    }
                }
            }
            waker.wake();
        });
    }

    /// 若当前有清理/升级/安装任务在跑，返回面向用户的中断提示摘要（多任务同时跑时拼接全部）。
    pub fn active_task_summary(&self) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if self.exec_running {
            if self.exec_total > 0 {
                parts.push(format!("卸载/清理任务正在进行（进度 {}/{} 项，{}）", self.exec_done, self.exec_total, self.exec_stage));
            } else {
                parts.push("卸载/清理任务正在进行".to_string());
            }
        }
        if self.upgrading {
            if self.upgrades_total > 0 {
                parts.push(format!("软件升级正在进行（已完成 {}/{} 款）", self.upgrades_done, self.upgrades_total));
            } else {
                parts.push("软件升级正在进行".to_string());
            }
        }
        if self.mem_action_running { parts.push("正在优雅退出/重启应用簇".to_string()); }
        if self.net_fix_running { parts.push("正在执行网络设置变更".to_string()); }
        if self.router_action_running { parts.push("正在下发并核验路由器配置".to_string()); }
        if self.router_session_loading { parts.push("正在登录路由器会话".to_string()); }
        if self.tune_action_running { parts.push("正在执行网络与路由器调优".to_string()); }
        if self.brew.action_running {
            let lbl = if self.brew.action_label.trim().is_empty() { "安装/卸载中".to_string() } else { self.brew.action_label.clone() };
            parts.push(format!("软件市场任务进行中（{lbl}）"));
        }
        if parts.is_empty() { None } else { Some(parts.join("；")) }
    }

    /// 关闭窗口 / ⌘Q 拦截守卫：返回 true 表示允许退出，false 表示已拦截并弹出确认框。
    pub fn request_quit_guard(&mut self) -> bool {
        if self.force_quit_approved {
            return true;
        }
        if self.active_task_summary().is_some() {
            self.quit_confirm_open = true;
            return false;
        }
        self.quit_confirm_open = false;
        true
    }

    pub fn start_app_usage_scan(&mut self) {
        if self.app_usage_loading {
            return;
        }
        self.app_usage_loading = true;
        let paths: Vec<String> = self.apps.iter().filter(|a| a.path.ends_with(".app")).map(|a| a.path.clone()).collect();
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let map = fxcore::fsutil::scan_app_usage_info(&paths);
            let _ = tx.send(crate::worker::WorkerMsg::AppUsageLoaded(map));
            if let Some(w) = waker { w.wake(); }
        });
    }

    pub fn select_app(&mut self, target: AppTarget) {
        self.selected_app = Some(target.clone());
        self.page = 0;
        self.apps_sub_tab = 0;
        if let Some(w) = self.waker.clone() {
            self.start_leftover_scan(target, w);
        }
    }

    pub fn add_custom_app_path(&mut self, path: &Path) {
        self.manual_err.clear();
        if !path.to_string_lossy().ends_with(".app") || !path.is_dir() {
            self.manual_err = format!("不是有效的 .app 应用包：{}", path.display());
            return;
        }
        let std_path = path.to_string_lossy().into_owned();
        if let Some(existing) = self.apps.iter().find(|a| a.path == std_path).cloned() {
            self.select_app(existing);
            return;
        }
        if let Some(mut target) = custom_app_target(path) {
            // 尝试从已有 brew 列表合并来源
            target.is_system = target.path.starts_with("/System/");
            self.apps.insert(0, target.clone());
            self.apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            self.app_filter = 0;
            self.app_search.clear();
            self.select_app(target);
        } else {
            self.manual_err = "读取 .app 信息失败（缺少 Contents/Info.plist？）".into();
        }
    }

    pub fn start_leftover_scan(&mut self, target: AppTarget, waker: Waker) {
        self.leftover_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.leftover_cancel = Arc::clone(&cancel);
        self.leftover_gen += 1;
        let job_gen = self.leftover_gen;
        self.leftovers.clear();
        self.checked.clear();
        self.unchecked_manual.clear();
        self.checked_initialized = false;
        self.scanning = true;
        self.scan_stage = format!("开始深度扫描 {} …", target.name);
        let tx = self.tx.clone();
        let t_name = target.name.clone();
        let use_spot = self.config.scan_use_spotlight;
        std::thread::spawn(move || {
            let _ = tx.send(WorkerMsg::LeftoverUpdate {
                job_gen,
                stage: format!("正在扫描 {t_name} 的隐藏目录与容器…"),
                items: Vec::new(),
                done: false,
            });
            waker.wake();
            let w_cb = waker.clone();
            scan_leftovers(&target, ScanOptions { deep: true, use_spotlight: use_spot }, cancel, move |stage, items, done| {
                if tx.send(WorkerMsg::LeftoverUpdate { job_gen, stage: stage.to_string(), items: items.to_vec(), done }).is_err() {
                    return;
                }
                w_cb.wake();
            });
            waker.wake();
        });
    }

    pub fn start_dev_load(&mut self) {
        let Some(waker) = self.waker.clone() else { return };
        self.dev.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.dev.cancel = Arc::clone(&cancel);
        self.dev.job_gen += 1;
        let job_gen = self.dev.job_gen;
        self.dev.loading = true;
        self.dev.started = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let items: Vec<DevCleanItem> = list_dev_items();
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = tx.send(WorkerMsg::DevLoaded { job_gen, items: items.clone() });
            waker.wake();
            for it in &items {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                if !it.paths.is_empty() {
                    let mut sum = 0u64;
                    for p in &it.paths {
                        sum += fsutil::total_size(p, &cancel);
                    }
                    if !cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(WorkerMsg::DevItemSize { job_gen, id: it.id.clone(), size: sum });
                        waker.wake();
                    }
                }
            }
            waker.wake();
        });
    }

    pub fn execute_pending(&mut self) {
        let Some(plan) = self.pending_exec.take() else { return };
        let Some(waker) = self.waker.clone() else { return };
        self.exec_running = true;
        if let Some(t) = &plan.target {
            self.exec_visual_name = t.name.clone();
            self.exec_visual_path = t.path.clone();
        } else {
            self.exec_visual_name = plan.history_title.clone();
            self.exec_visual_path = plan.items.iter().find_map(|it| match &it.action {
                fxcore::models::RemovalAction::Path(p) if p.ends_with(".app") => Some(p.clone()),
                _ => None,
            }).unwrap_or_default();
        }
        self.exec_cancel.store(false, Ordering::Relaxed);
        let cancel_flag = Arc::clone(&self.exec_cancel);
        self.exec_started_at = Some(Instant::now());
        self.exec_gen += 1;
        let job_gen = self.exec_gen;
        self.exec_stage = "正在准备执行…".into();
        self.exec_done = 0;
        self.exec_total = plan.items.len();
        self.last_failures.clear();
        self.show_failures = false;

        let tx = self.tx.clone();
        let mode = plan.mode;
        self.exec_mode_label_vault = mode == fxcore::models::RemovalMode::Vault;
        let title = plan.history_title.clone();
        let kind = plan.kind;
        let target = plan.target.clone();
        let items = plan.items;
        let term = plan.terminate_app;
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let w_p = waker.clone();
            let report = execute_removal(&items, mode, term, cancel_flag, move |stage, done, total| {
                let _ = tx_p.send(WorkerMsg::ExecProgress { job_gen, stage: stage.to_string(), done, total });
                w_p.wake();
            });
            let rec = make_record(&title, mode, &report);
            let _ = append_history(&rec);
            let _ = tx.send(WorkerMsg::ExecDone { job_gen, kind, report, target });
            waker.wake();
        });
    }

    pub fn handle_msg(&mut self, m: WorkerMsg) {
        match m {
            WorkerMsg::AppsLoaded { job_gen, mut apps } => {
                if job_gen != self.apps_gen {
                    return;
                }
                for a in &mut apps {
                    if let Some(s) = self.size_cache.get(&a.id) {
                        a.size_bytes = *s;
                        a.size_known = true;
                    }
                }
                self.apps = apps;
                self.apps_loading = false;
                if let Some(q) = self.pending_select_query.take() {
                    let ql = q.to_lowercase();
                    let hit = self.apps.iter().find(|a| a.name.to_lowercase() == ql || a.bundle_id.to_lowercase() == ql || a.path.to_lowercase() == ql)
                        .or_else(|| self.apps.iter().find(|a| a.name.to_lowercase().contains(&ql) || a.bundle_id.to_lowercase().contains(&ql)))
                        .cloned();
                    if let Some(t) = hit {
                        self.select_app(t);
                    }
                }
            }
            WorkerMsg::AppSize { job_gen, id, size } => {
                self.size_cache.insert(id.clone(), size);
                if job_gen == self.apps_gen {
                    if let Some(a) = self.apps.iter_mut().find(|a| a.id == id) {
                        a.size_bytes = size;
                        a.size_known = true;
                    }
                    if let Some(sel) = &mut self.selected_app {
                        if sel.id == id {
                            sel.size_bytes = size;
                            sel.size_known = true;
                        }
                    }
                }
            }
            WorkerMsg::LeftoverUpdate { job_gen, stage, items, done } => {
                if job_gen != self.leftover_gen {
                    return;
                }
                self.scan_stage = stage;
                // 流式扫描陆续出现的新项：若默认勾选且用户未手动取消，自动并入勾选集合
                for it in &items {
                    if it.default_selected && !self.unchecked_manual.contains(&it.id) {
                        self.checked.insert(it.id.clone());
                    }
                }
                if !items.is_empty() {
                    self.checked_initialized = true;
                }
                self.leftovers = items;
                if done {
                    self.scanning = false;
                }
            }
            WorkerMsg::DevLoaded { job_gen, items } => {
                if job_gen != self.dev.job_gen {
                    return;
                }
                self.dev.loading = false;
                self.dev.checked = items.iter().filter(|i| i.default_selected && i.enabled).map(|i| i.id.clone()).collect();
                self.dev.items = items;
            }
            WorkerMsg::DevItemSize { job_gen, id, size } => {
                if job_gen != self.dev.job_gen {
                    return;
                }
                if let Some(it) = self.dev.items.iter_mut().find(|i| i.id == id) {
                    it.size_bytes = size;
                    it.size_known = true;
                }
            }
            WorkerMsg::ScanHubProgress { job_gen, cat, stage } => {
                if job_gen != self.scan_hub.job_gen { return; }
                self.scan_hub.active_cat = Some(cat);
                self.scan_hub.stage = stage;
            }
            WorkerMsg::ScanHubCategoryDone { job_gen, category, entries } => {
                if job_gen != self.scan_hub.job_gen { return; }
                for e in &entries {
                    if e.default_selected {
                        self.scan_hub.checked.insert(e.id.clone());
                    }
                }
                self.scan_hub.entries.extend(entries);
                self.scan_hub.done_cats.insert(category);
                if self.scan_hub.active_cat == Some(category) { self.scan_hub.active_cat = None; }
            }
            WorkerMsg::ScanHubFinished { job_gen } => {
                if job_gen != self.scan_hub.job_gen { return; }
                self.scan_hub.scanning = false;
                self.scan_hub.started = true;
                self.scan_hub.active_cat = None;
                if self.scan_hub.cancel.load(Ordering::Relaxed) {
                    self.scan_hub.stage = "已停止扫描（保留已发现的结果）".into();
                } else {
                    self.scan_hub.stage = format!("扫描完成：共发现 {} 项可整理内容", self.scan_hub.entries.len());
                }
            }
            WorkerMsg::OrphanProgress { job_gen, stage, count } => {
                if job_gen != self.orphan_view.job_gen {
                    return;
                }
                self.orphan_view.stage = format!("{stage}（已找到 {count} 项）");
            }
            WorkerMsg::OrphansLoaded { job_gen, items } => {
                if job_gen != self.orphan_view.job_gen {
                    return;
                }
                self.orphan_view.items = items;
                self.orphan_view.scanning = false;
                self.orphan_view.checked.clear(); // 孤儿残留始终默认不勾
                self.orphan_view.perm_blocked_count = 0;
            }
            WorkerMsg::OrphanItemSize { job_gen, id, size } => {
                if job_gen != self.orphan_view.job_gen {
                    return;
                }
                if let Some(it) = self.orphan_view.items.iter_mut().find(|i| i.id == id) {
                    it.size_bytes = size;
                    it.size_known = true;
                }
            }
            WorkerMsg::ExecProgress { job_gen, stage, done, total } => {
                if job_gen != self.exec_gen {
                    return;
                }
                self.exec_stage = stage;
                self.exec_done = done;
                self.exec_total = total;
            }
            WorkerMsg::UpdateCheckStage(stage) => {
                self.updates_stage = stage;
            }
            WorkerMsg::UpdatesLoaded(list) => {
                self.updates_checking = false;
                self.update_checked = list.iter().filter(|c| c.upgradable_via_brew()).map(|c| c.id.clone()).collect();
                self.updates = list;
                self.updates_loaded = true;
            }
            WorkerMsg::UpgradeLog(line) => {
                self.upgrade_logs.push(line);
                if self.upgrade_logs.len() > 400 {
                    let excess = self.upgrade_logs.len() - 400;
                    self.upgrade_logs.drain(0..excess);
                }
                self.upgrade_scroll_bottom = true;
            }
            WorkerMsg::UpgradeOneDone { name, ok } => {
                self.upgrades_done += 1;
                let msg = if ok { format!("✔ {name} 升级完成") } else { format!("✘ {name} 升级失败（详见上方日志）") };
                self.upgrade_logs.push(msg);
            }
            WorkerMsg::UpgradeAllDone { ok, fail } => {
                self.upgrading = false;
                let tone = if fail == 0 { 0 } else { 1 };
                self.toasts.push((format!("批量升级完成：成功 {} 个，失败 {} 个。运行中的应用建议重启后生效。", ok, fail), tone));
                self.start_check_updates();
            }
            WorkerMsg::DockerLoaded { status, images, contexts } => {
                self.docker_loading = false;
                let alive: HashSet<String> = images.iter().map(|i| i.id.clone()).collect();
                self.docker_img_checked.retain(|id| alive.contains(id));
                self.docker_contexts = contexts;
                self.docker_status = Some(status);
                self.docker_images = images;
            }
            WorkerMsg::DockerContextActionDone(r) => {
                match r {
                    Ok(msg) => self.toasts.push((msg, 0)),
                    Err(e) => self.toasts.push((e, 2)),
                }
                self.start_docker_refresh();
            }
            WorkerMsg::ProcsLoaded(list) => {
                self.procs_loading = false;
                self.procs = list;
            }
                        WorkerMsg::ExcavateStage(stage) => {
                self.orphan_view.excavate_stage = stage;
            }
            WorkerMsg::ExcavateDone { keyword, items } => {
                self.orphan_view.excavating = false;
                self.orphan_view.excavate_stage = format!("考古完成：找到 {} 处与「{keyword}」相关的可疑遗留", items.len());
                self.orphan_view.excavate_items = items;
                self.orphan_view.excavate_active = true;
                self.orphan_view.checked.clear();
            }
            WorkerMsg::AgentItemsLoaded(list) => {
                self.agent_loading = false;
                // 若当前已有列表（即用户正在查看/操作勾选时触发的重扫），保留用户已有勾选状态，不用默认值覆盖用户操作；
                // 仅对本次新出现的条目按 default_selected 默认处理，已消失的条目从勾选集合中移除。
                if self.agent_items.is_empty() {
                    self.agent_checked = list.iter().filter(|i| i.default_selected).map(|i| i.id.clone()).collect();
                } else {
                    let old_checked = self.agent_checked.clone();
                    let old_known: std::collections::HashSet<&str> = self.agent_items.iter().map(|i| i.id.as_str()).collect();
                    let new_ids: std::collections::HashSet<&str> = list.iter().map(|i| i.id.as_str()).collect();
                    let mut next = std::collections::HashSet::new();
                    for item in &list {
                        if old_checked.contains(&item.id) {
                            next.insert(item.id.clone());
                        } else if !old_known.contains(item.id.as_str()) && item.default_selected {
                            next.insert(item.id.clone());
                        }
                    }
                    let _ = new_ids;
                    self.agent_checked = next;
                }
                self.agent_items = list;
            }
            WorkerMsg::AgentItemSizes(map) => {
                for it in &mut self.agent_items {
                    if let Some(sz) = map.get(&it.id) {
                        it.size_bytes = *sz;
                        it.size_known = true;
                    }
                }
            }
            WorkerMsg::GitInspectResult { result } => {
                match result {
                    Ok(info) => {
                        self.git.error.clear();
                        self.git.path_input = info.path.clone();
                        self.git.repo = Some(info);
                        let rp = self.git.repo.as_ref().unwrap().path.clone();
                        self.git.backups = fxcore::git_cleaner::list_git_backups(Some(&rp));
                        self.git.legacy_backup_refs = fxcore::git_cleaner::list_backup_ref_names(&rp).len();
                    }
                    Err(e) => {
                        self.git.error = e;
                        self.git.repo = None;
                    }
                }
            }
            WorkerMsg::GitScanStage(stage) => {
                self.git.scan_stage = stage;
            }
            WorkerMsg::GitScanDone { result } => {
                self.git.scanning = false;
                match result {
                    Ok((info, blobs)) => {
                        self.git.error.clear();
                        self.git.path_input = info.path.clone();
                        self.git.repo = Some(info);
                        self.git.checked = blobs.iter().map(|b| b.sha.clone()).collect();
                        self.git.blobs = blobs;
                        let rp = self.git.repo.as_ref().unwrap().path.clone();
                        self.git.backups = fxcore::git_cleaner::list_git_backups(Some(&rp));
                        self.git.legacy_backup_refs = fxcore::git_cleaner::list_backup_ref_names(&rp).len();
                    }
                    Err(e) => {
                        if !e.contains("取消") {
                            self.git.error = e;
                        }
                    }
                }
            }
            WorkerMsg::GitCleanStage(stage) => {
                self.git.clean_stage = stage;
            }
            WorkerMsg::GitCleanDone { result, summary_text } => {
                self.git.cleaning = false;
                match result {
                    Ok(r) => {
                        self.git.last_result = Some(r.clone());
                        self.git.last_summary = summary_text;
                        self.toasts.push(("Git 大文件处理完成".into(), 0));
                        self.start_git_scan_only_blobs();
                    }
                    Err(e) => {
                        self.git.last_result = None;
                        self.git.last_summary = e.clone();
                        self.toasts.push(("Git 操作未完成，详情见页面说明".into(), 2));
                    }
                }
            }
            WorkerMsg::GitFinalActionDone { title, message, ok, dot_before, dot_after } => {
                self.git.action_running = false;
                self.git.last_result = None;
                self.git.last_summary = format!("{}：{}", title, message);
                self.toasts.push((format!("{}：{}", title, if dot_after > 0 { format!("{}（.git 从 {} 变为 {}）", if ok { "成功" } else { "部分完成" }, crate::state::fmt_b(dot_before), crate::state::fmt_b(dot_after)) } else { String::new() }), if ok { 0 } else { 2 }));
                if let Some(repo) = self.git.repo.clone() {
                    self.start_git_inspect_only(&repo.path);
                }
            }
            WorkerMsg::LaunchItemsLoaded(list) => {
                self.launch_loading = false;
                self.launch_busy = false;
                self.launch_items = list;
            }
            WorkerMsg::LaunchActionDone(r) => {
                self.launch_busy = false;
                match r {
                    Ok(msg) => {
                        self.launch_status = Some((msg.clone(), true));
                        self.toasts.push((msg, 0));
                    }
                    Err(e) => {
                        self.launch_status = Some((e.clone(), false));
                        self.toasts.push((e, 2));
                    }
                }
                // 操作完成后立即刷新列表
                self.launch_loading = true;
                if let Some(w) = self.waker.clone() {
                    let show_apple = self.launch_show_apple;
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let list = fxcore::launch_tweaks::list_launch_items(show_apple);
                        let _ = tx.send(WorkerMsg::LaunchItemsLoaded(list));
                        w.wake();
                    });
                }
            }
            WorkerMsg::PrivacyScanDone { notifs, tcc_rows, fda_ok } => {
                self.priv_loading = false;
                self.priv_fda_ok = fda_ok;
                self.notif_checked = notifs.iter().map(|o| o.ncprefs_index).collect(); // 通知残留默认全勾，一键清理省事
                self.notif_orphans = notifs;
                match tcc_rows {
                    Ok(rows) => {
                        self.tcc_rows = rows;
                        self.tcc_checked = self.tcc_rows.iter().map(|r| format!("{}|{}|{}", r.source_db, r.service, r.client)).collect();
                    }
                    Err(_) => {
                        self.tcc_rows.clear();
                    }
                }
            }
            WorkerMsg::PrivacyCleanDone(r) => {
                self.priv_busy = false;
                match r {
                    Ok(msg) => {
                        self.priv_status = Some((msg.clone(), true));
                        self.toasts.push((msg, 0));
                    }
                    Err(e) => {
                        self.priv_status = Some((e.clone(), false));
                        self.toasts.push((e, 2));
                    }
                }
                self.start_privacy_scan_all();
            }
            WorkerMsg::TogglesLoaded { list, gk, gk_supported, dark, accent, csr, q_apps } => {
                self.toggles_loading = false;
                self.simple_toggles = list;
                self.tweaks_gk_anywhere = gk;
                self.tweaks_gk_supported = gk_supported;
                self.tweaks_dark = dark;
                self.tweaks_accent = accent;
                self.tweaks_csr_text = csr;
                self.quarantined_apps = q_apps;
            }
            WorkerMsg::TogglesRefreshed { list, gk, gk_supported, dark, accent, csr, q_apps, toast } => {
                self.simple_toggles = list;
                self.tweaks_gk_anywhere = gk;
                self.tweaks_gk_supported = gk_supported;
                self.tweaks_dark = dark;
                self.tweaks_accent = accent;
                self.tweaks_csr_text = csr;
                self.quarantined_apps = q_apps;
                if let Some(t) = toast {
                    let is_ok = !t.contains("失败") && !t.contains("错误");
                    self.toasts.push((t, if is_ok { 0 } else { 2 }));
                }
            }
            WorkerMsg::DequarantineDone { ok, msg } => {
                self.dequarantine_running = false;
                self.dequarantine_toast = Some((msg, ok));
            }
            WorkerMsg::TweakActionDone(r) => {
                self.priv_busy = false;
                match r {
                    Ok(msg) => self.toasts.push((msg, 0)),
                    Err(e) => self.toasts.push((e, 2)),
                }
                // 后台重新拉取 Gatekeeper 与开关最新状态
                if let Some(w) = self.waker.clone() {
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let list = fxcore::launch_tweaks::list_simple_toggles();
                        let gk = fxcore::launch_tweaks::gatekeeper_allow_anywhere();
                        let gk_supported = fxcore::launch_tweaks::gatekeeper_global_switch_supported();
                        let dark = fxcore::launch_tweaks::is_dark_mode();
                        let accent = fxcore::launch_tweaks::accent_color_index();
                        let (csr, _) = fxcore::launch_tweaks::system_overview();
                        let q_apps = fxcore::launch_tweaks::list_quarantined_apps();
                        let _ = tx.send(WorkerMsg::TogglesRefreshed { list, gk, gk_supported, dark, accent, csr, q_apps, toast: None });
                        w.wake();
                    });
                }
            }
            WorkerMsg::SystemFontsLoaded(list) => {
                self.system_fonts_loading = false;
                self.system_fonts = list;
            }
            WorkerMsg::PortsLoadedWithRates(list, rates, manual) => {
                self.ports_loading = false;
                if !manual && self.port.auto_refresh_paused {
                    return;
                }
                // 同步静态推断预填（微秒级，不主动连端口），保证协议按钮立即可见；后台真实探测随后覆盖
                let lan_ip_now = self.lan_ips.iter().find(|l| l.is_primary).or_else(|| self.lan_ips.first()).map(|l| l.ip.clone());
                for b in &list {
                    if !self.port.protocols.contains_key(&b.id) {
                        let pnames = b.processes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(",");
                        let static_guess = fxcore::net_info::probe_port_protocol(b.port, &b.proto, "STATIC_ONLY_NO_CONNECT", &b.addr, lan_ip_now.as_deref(), &pnames);
                        self.port.protocols.insert(b.id.clone(), static_guess);
                    }
                }
                // 清理已不存在的端口协议缓存，避免无限增长
                let alive: std::collections::HashSet<&str> = list.iter().map(|b| b.id.as_str()).collect();
                self.port.protocols.retain(|k, _| alive.contains(k.as_str()));
                self.last_port_rates = rates;
                self.port.list = list;
            }
            WorkerMsg::UpdateCheckResult(res) => {
                self.update_checking = false;
                match res {
                    Ok(rel) => {
                        let newer = rel.is_newer_than_current();
                        self.update_msg = if newer {
                            format!("发现新版本 {}（当前 v{}）", rel.tag_name, fxcore::self_update::CURRENT_VERSION)
                        } else {
                            format!("当前已是最新版本（v{}，远端最新 {}）", fxcore::self_update::CURRENT_VERSION, rel.tag_name)
                        };
                        self.update_info = Some(rel);
                    }
                    Err(e) => {
                        self.update_msg = format!("检查更新失败：{e}");
                    }
                }
            }
            WorkerMsg::UpdateProgressLog(line) => {
                self.update_logs.push(line);
                if self.update_logs.len() > 80 { self.update_logs.remove(0); }
            }
            WorkerMsg::UpdateUpgradeDone { ok, message, tag } => {
                self.update_running = false;
                self.update_msg = message.clone();
                if ok {
                    self.update_ready_tag = tag;
                    self.toasts.push(("软件升级成功，点击重启立即生效".into(), 0));
                } else {
                    self.toasts.push((format!("升级未完成：{}", message.chars().take(40).collect::<String>()), 2));
                }
            }
            WorkerMsg::BrewMarketLoaded(items) => {
                self.brew.market_items = items;
                self.brew.market_loaded = true;
                self.brew.market_loading = false;
            }
            WorkerMsg::BrewSearchFinished { query, result } => {
                self.brew.search_loading = false;
                self.brew.last_searched_query = query;
                match result {
                    Ok(items) => {
                        let n = items.len();
                        self.brew.search_results = items;
                        self.brew.tab_idx = 3;
                        self.toasts.push((format!("全市场搜索完成：找到 {} 个匹配项", n), 0));
                    }
                    Err(e) => {
                        self.toasts.push((format!("搜索失败：{e}"), 2));
                    }
                }
            }
            WorkerMsg::BrewActionLog(line) => {
                self.brew.action_logs.push(line);
                if self.brew.action_logs.len() > 600 {
                    let excess = self.brew.action_logs.len() - 600;
                    self.brew.action_logs.drain(0..excess);
                }
                self.brew.log_expanded = true;
            }
            WorkerMsg::BrewActionDone { summary, is_err } => {
                self.brew.action_running = false;
                self.toasts.push((summary.clone(), if is_err { 2 } else { 0 }));
                self.brew.action_logs.push(format!("==> {}", summary));
                // 安装/卸载完成后后台刷新精选与搜索结果里的已安装状态
                self.refresh_brew_installed_badges();
            }
            WorkerMsg::SystemUpdateStage(s) => {
                self.sys_update_stage = s;
            }
            WorkerMsg::SystemUpdateLoaded { result, history, mas, app_store_count } => {
                self.app_store_app_count = app_store_count;
                self.sys_update_checking = false;
                self.sys_update_loaded = true;
                self.sys_update_history = history;
                self.mas_check_done = true;
                match mas {
                    Some(Ok(list)) => {
                        self.mas_installed = true;
                        self.mas_outdated_items = list;
                        self.mas_error.clear();
                    }
                    Some(Err(e)) => {
                        self.mas_installed = true;
                        self.mas_error = e;
                    }
                    None => {
                        self.mas_installed = false;
                        self.mas_outdated_items.clear();
                    }
                }
                match result {
                    Ok(items) => {
                        self.sys_update_items = items;
                        self.sys_update_error.clear();
                    }
                    Err(e) => {
                        self.sys_update_error = e;
                    }
                }
            }
            WorkerMsg::ThreadsLiveLoaded { job_gen, pid, list } => {
                if job_gen == self.threads.live_gen && self.threads.target_pid == Some(pid) {
                    self.threads.live_list = list;
                    self.threads.live_loading = false;
                    self.threads.live_err.clear();
                }
            }
            WorkerMsg::ThreadStacksLoaded { job_gen, pid, result } => {
                if job_gen == self.threads.stacks_gen && self.threads.target_pid == Some(pid) {
                    self.threads.stacks_loading = false;
                    match result {
                        Ok(stacks) => {
                            self.threads.stacks = stacks.into_iter().map(|s| (s.tid, s)).collect();
                            self.threads.stacks_at = Some(std::time::Instant::now());
                            self.threads.live_err.clear();
                        }
                        Err(e) => {
                            self.threads.live_err = e;
                        }
                    }
                }
            }
            WorkerMsg::ThreadDiagStage { job_gen, stage } => {
                if job_gen == self.threads.diag_gen { self.threads.diag_stage = stage; }
            }
            WorkerMsg::ThreadDiagDone { job_gen, result } => {
                if job_gen == self.threads.diag_gen {
                    self.threads.diag_loading = false;
                    match result {
                        Ok(diag) => {
                            // 把最新一轮抓栈同步进快照供点击查看
                            let last_tid_pick = diag.ring_tids.first().copied().or_else(|| diag.rows.iter().find(|r| r.is_lock_stalled).map(|r| r.tid)).or_else(|| diag.rows.first().map(|r| r.tid));
                            self.threads.stacks = diag.rows.iter().map(|r| (r.tid, fxcore::thread_analyzer::SampledThread {
                                tid: r.tid, label: r.name.clone(), queue_label: r.queue_label.clone(), frames: r.frames.clone(),
                            })).collect();
                            self.threads.stacks_at = Some(std::time::Instant::now());
                            self.threads.selected_tid = last_tid_pick;
                            self.toasts.push((if diag.verdict == fxcore::thread_analyzer::DeadlockVerdict::NoDeadlock {
                                "死锁侦探扫描完成：未发现死锁".to_string()
                            } else {
                                format!("死锁侦探：{}", diag.verdict.label())
                            }, if diag.verdict == fxcore::thread_analyzer::DeadlockVerdict::NoDeadlock { 0 } else { 1 }));
                            self.threads.diag = Some(diag);
                        }
                        Err(e) => {
                            self.threads.live_err = e.clone();
                            self.toasts.push((format!("线程分析未完成：{}", e), 2));
                        }
                    }
                }
            }
            WorkerMsg::DepSlimLoaded(items) => {
                self.dep_slim.loading = false;
                self.dep_slim.started = true;
                self.dep_slim.checked = items.iter().map(|i| i.path.clone()).collect();
                self.dep_slim.stage = format!("共找到 {} 个闲置依赖目录", items.len());
                self.dep_slim.items = items;
            }
            WorkerMsg::ZombieScanStage(s) => {
                self.zombie_stage = s;
            }
            WorkerMsg::ZombieScanDone(res) => {
                self.zombie_loading = false;
                self.zombie_started = true;
                let old_checked = self.zombie_checked.clone();
                self.zombie_checked = res.items.iter()
                    .filter(|i| !i.protected_busy && (i.default_selected || old_checked.contains(&i.id)))
                    .map(|i| i.id.clone())
                    .collect();
                self.zombie_items = res.items;
                self.zombie_stage = format!("扫描完成：共 {} 个构建目录", self.zombie_items.len());
            }
            WorkerMsg::DupScanStage(s) => {
                self.dedup.stage = s;
            }
            WorkerMsg::DupScanDone(groups) => {
                self.dedup.loading = false;
                self.dedup.started = true;
                self.dedup.checked = fxcore::dedup_cleaner::default_selected_dup_paths(&groups);
                self.dedup.groups = groups;
                self.dedup.keep_policy_applied = self.dedup.keep_idx;
                let reclaim: u64 = self.dedup.groups.iter().map(|g| g.reclaimable_bytes()).sum();
                self.dedup.stage = format!("共 {} 组重复，预计可省 {}", self.dedup.groups.len(), fxcore::models::format_bytes(reclaim));
            }
            WorkerMsg::VaultAutoPurged(rep) => {
                self.vault_task_running = false;
                self.refresh_vault_batches();
                self.history = load_history();
                if rep.freed_bytes > 0 {
                    self.toasts.push((format!("保险箱自动过期清理：已释放 {}（可在记录中查看）", fxcore::models::format_bytes(rep.freed_bytes)), 0));
                }
            }
            WorkerMsg::ProcessSignalDone { pid, ok, exited, msg } => {
                let succeeded = ok && exited;
                let mut rep = fxcore::models::RemovalReport {
                    requested_count: 1,
                    deleted_count: if succeeded { 1 } else { 0 },
                    failed_count: if succeeded { 0 } else { 1 },
                    failures: if succeeded { vec![] } else { vec![msg.clone()] },
                    ..Default::default()
                };
                rep.removed_count = rep.deleted_count;
                let mut rec = make_record(&format!("结束进程 PID {pid}"), fxcore::models::RemovalMode::Permanent, &rep);
                rec.mode = "结束进程".into();
                #[cfg(not(test))]
                {
                    let _ = append_history(&rec);
                    self.history = load_history();
                }
                #[cfg(test)]
                {
                    self.history.insert(0, rec);
                    self.history.truncate(300);
                }
                let tone = if succeeded { 0 } else { 2 };
                self.toasts.push((msg, tone));
                self.procs_loading = false;
                if self.page == 4 {
                    self.start_proc_refresh();
                }
                if self.page == 8 && !self.port.auto_refresh_paused {
                    self.start_port_refresh(false, false);
                }
            }
            WorkerMsg::ProcFootprintsLoaded(m) => {
                self.proc_footprints = m;
            }
            WorkerMsg::MemPressureLoaded(info) => {
                self.mem_pressure_loading = false;
                self.mem_pressure_last = Some(Instant::now());
                self.mem_pressure = Some(info);
            }
            WorkerMsg::MemClusterActionDone { ok, msg, is_restart } => {
                self.mem_action_running = false;
                let mode_str = if is_restart { "重启应用" } else { "结束进程" };
                let mut rep = fxcore::models::RemovalReport {
                    requested_count: 1, deleted_count: if ok { 1 } else { 0 }, failed_count: if ok { 0 } else { 1 },
                    failures: if ok { vec![] } else { vec![msg.clone()] }, ..Default::default()
                };
                rep.removed_count = rep.deleted_count;
                let mut rec = make_record(&msg, fxcore::models::RemovalMode::Permanent, &rep);
                rec.title = if is_restart { format!("应用重启：{msg}") } else { format!("应用簇退出：{msg}") };
                rec.mode = mode_str.into();
                #[cfg(not(test))]
                {
                    let _ = append_history(&rec);
                    self.history = load_history();
                }
                #[cfg(test)]
                {
                    self.history.insert(0, rec);
                    self.history.truncate(300);
                }
                self.toasts.push((msg, if ok { 0 } else { 2 }));
                if self.page == 4 {
                    self.procs_loading = false;
                    self.start_proc_refresh();
                }
            }
            WorkerMsg::NetDiagDone { job_gen, report } => {
                if job_gen != self.net_diag_gen {
                    return;
                }
                self.net_diag_loading = false;
                self.net_diag = Some(report);
            }
            WorkerMsg::NetFixDone { ok, msg } => {
                self.net_fix_running = false;
                #[cfg(not(test))]
                {
                    self.net_snapshots = fxcore::net_diag::list_snapshot_records(&fxcore::net_diag::default_snapshot_root());
                    let rep = fxcore::models::RemovalReport {
                        requested_count: 1, deleted_count: if ok { 1 } else { 0 }, failed_count: if ok { 0 } else { 1 },
                        failures: if ok { vec![] } else { vec![msg.clone()] }, ..Default::default()
                    };
                    let mut rec = make_record(&msg, fxcore::models::RemovalMode::Permanent, &rep);
                    rec.mode = "网络设置".into();
                    let _ = append_history(&rec);
                    self.history = load_history();
                }
                #[cfg(test)]
                {
                    let mut rec = make_record(&msg, fxcore::models::RemovalMode::Permanent, &fxcore::models::RemovalReport {
                        requested_count: 1, deleted_count: if ok { 1 } else { 0 }, failed_count: if ok { 0 } else { 1 }, ..Default::default()
                    });
                    rec.mode = "网络设置".into();
                    self.history.insert(0, rec);
                }
                self.toasts.push((msg, if ok { 0 } else { 2 }));
            }
            WorkerMsg::RouterInfoLoaded(info) => {
                self.router_info_loading = false;
                // 会话分析数据优先展示，但基础信息也更新
                self.router_info = Some(info);
            }
            WorkerMsg::RouterSessionDone { ok, msg, session, info } => {
                self.router_session_loading = false;
                self.router_pass.clear(); // 密码用后即清，绝不留存在状态字段
                if ok {
                    self.router_session = session;
                    self.router_session_info = info;
                    self.router_show_login = false;
                    // 会话信息中若拿到更精确的型号/固件也回写基础信息
                    if let Some(si) = &self.router_session_info {
                        if let Some(base) = self.router_info.as_mut() {
                            base.model = si.model.clone();
                            if si.version_text.is_some() { base.version_text = si.version_text.clone(); }
                        }
                    }
                } else {
                    self.router_session = None;
                    self.router_session_info = None;
                }
                self.toasts.push((msg, if ok { 0 } else { 2 }));
            }
            WorkerMsg::RouterActionDone { ok, msg } => {
                self.router_action_running = false;
                #[cfg(not(test))]
                {
                    let rep = fxcore::models::RemovalReport {
                        requested_count: 1, deleted_count: if ok { 1 } else { 0 }, failed_count: if ok { 0 } else { 1 },
                        failures: if ok { vec![] } else { vec![msg.clone()] }, ..Default::default()
                    };
                    let mut rec = make_record(&msg, fxcore::models::RemovalMode::Permanent, &rep);
                    rec.mode = "路由器配置".into();
                    let _ = append_history(&rec);
                    self.history = load_history();
                    if ok {
                        self.router_map_ext.clear();
                        self.start_router_info();
                    }
                }
                #[cfg(test)]
                {
                    let mut rec = make_record(&msg, fxcore::models::RemovalMode::Permanent, &fxcore::models::RemovalReport {
                        requested_count: 1, deleted_count: if ok { 1 } else { 0 }, failed_count: if ok { 0 } else { 1 }, ..Default::default()
                    });
                    rec.mode = "路由器配置".into();
                    self.history.insert(0, rec);
                }
                self.toasts.push((msg, if ok { 0 } else { 2 }));
            }
            WorkerMsg::RouterTuneLoaded(tr) => {
                self.router_tune_loading = false;
                self.router_tune = Some(tr);
            }
            WorkerMsg::RouterTuneActionDone { ok, msg, tune, mtu_original } => {
                self.tune_action_running = false;
                if let Some(t) = tune { self.router_tune = Some(t); }
                if mtu_original.is_some() || ok {
                    self.mtu_original = mtu_original;
                }
                #[cfg(not(test))]
                {
                    let rep = fxcore::models::RemovalReport {
                        requested_count: 1, deleted_count: if ok { 1 } else { 0 }, failed_count: if ok { 0 } else { 1 },
                        failures: if ok { vec![] } else { vec![msg.clone()] }, ..Default::default()
                    };
                    let mut rec = make_record(&msg, fxcore::models::RemovalMode::Permanent, &rep);
                    rec.mode = "路由器配置".into();
                    let _ = append_history(&rec);
                    self.history = load_history();
                }
                #[cfg(test)]
                {
                    let mut rec = make_record(&msg, fxcore::models::RemovalMode::Permanent, &fxcore::models::RemovalReport {
                        requested_count: 1, deleted_count: if ok { 1 } else { 0 }, failed_count: if ok { 0 } else { 1 }, ..Default::default()
                    });
                    rec.mode = "路由器配置".into();
                    self.history.insert(0, rec);
                }
                self.toasts.push((msg, if ok { 0 } else { 2 }));
            }
            WorkerMsg::UploadTick(snap) => {
                // 进化 2：实时累计今日公网流量去向账本（即使稍后切换页面，只要监控在跑就不丢账，且落盘跨重启保留）
                self.ledger.tracker.feed_snapshot(&snap, fxcore::upload_ledger::today_ymd().len() as u64 * 0 + now_epoch_millis_u64());
                let l_now = std::time::Instant::now();
                let ledger_refresh_due = self.ledger.last_refresh.map(|t| t.elapsed() >= std::time::Duration::from_secs(2)).unwrap_or(true);
                if ledger_refresh_due {
                    self.ledger.last_refresh = Some(l_now);
                    self.ledger.rows = self.ledger.tracker.sorted_public_entries().into_iter().take(20).collect();
                    self.ledger.total_public = self.ledger.tracker.total_public_bytes();
                    self.ledger.tracker.save();
                }
                if !self.upload_paused {
                    self.upload_snapshot = Some(snap);
                    self.upload_tick_count = self.upload_tick_count.saturating_add(1);
                }
            }
            WorkerMsg::NetRoutesLoaded(routes) => {
                self.public_ip_loading = false;
                self.public_ip_fetched_at = Some(std::time::Instant::now());
                self.public_ip_info = routes.active_exit().cloned();
                if self.public_ip_info.is_none() {
                    self.public_ip_error = "暂未获取到公网出口 IP（直连与代理均未响应，可点重试）".into();
                } else {
                    self.public_ip_error.clear();
                }
                self.net_routes = Some(routes);
            }
            WorkerMsg::PortProtocolsDone(map) => {
                self.port.protocol_probing = false;
                for (k, v) in map {
                    self.port.protocols.insert(k, v);
                }
            }
            WorkerMsg::AppUsageLoaded(map) => {
                self.app_usage_map = map;
                self.app_usage_loading = false;
                self.app_usage_loaded = true;
            }
            WorkerMsg::SocialRunningMap(m) => {
                if !self.social_running_auto_paused {
                    self.social_running_cache = m;
                }
            }
            WorkerMsg::SocialItemsLoaded(list) => {
                self.social_loading = false;
                if self.social_items.is_empty() {
                    self.social_checked = list.iter().filter(|i| i.default_selected).map(|i| i.id.clone()).collect();
                } else {
                    let old_checked = self.social_checked.clone();
                    let old_known: std::collections::HashSet<&str> = self.social_items.iter().map(|i| i.id.as_str()).collect();
                    let mut next = std::collections::HashSet::new();
                    for item in &list {
                        if old_checked.contains(&item.id) {
                            next.insert(item.id.clone());
                        } else if !old_known.contains(item.id.as_str()) && item.default_selected {
                            next.insert(item.id.clone());
                        }
                    }
                    self.social_checked = next;
                }
                self.social_items = list;
            }
            WorkerMsg::SocialItemSize { id, size } => {
                if let Some(it) = self.social_items.iter_mut().find(|x| x.id == id) {
                    it.size_bytes = size;
                    it.size_known = true;
                }
            }
            WorkerMsg::SocialQuitDone(r) => {
                self.social_quitting = false;
                match r {
                    Ok(m) => self.toasts.push((m, 0)),
                    Err(e) => self.toasts.push((e, 2)),
                }
            }
            WorkerMsg::SocialChatDbResetDone(r) => {
                self.social_db_busy = false;
                match r {
                    Ok(m) => {
                        self.social_status_msg = m.clone();
                        self.toasts.push(("聊天数据库已整组移入保险箱（可随时还原）".into(), 0));
                    }
                    Err(e) => {
                        self.social_status_msg = e.clone();
                        self.toasts.push(("未执行聊天库重置，详见页面说明".into(), 2));
                    }
                }
                self.refresh_vault_batches();
                self.start_social_scan();
            }
            WorkerMsg::VaultTaskDone { label, mode, toast_msg, report } => {
                self.vault_task_running = false;
                self.git.action_running = false;
                let rec = make_record(&label, mode, &report);
                let _ = append_history(&rec);
                self.history = load_history();
                self.refresh_vault_batches();
                let tone = if report.failed_count == 0 { 0 } else { 1 };
                self.toasts.push((toast_msg, tone));
                if tone == 0 && label.contains("放回原处") && report.deleted_count > 0 && self.config.warm_animations {
                    let seed = (self.history.len() as u64).wrapping_mul(2654435761).wrapping_add(99);
                    self.celebration = Some(crate::warmth::CelebrationState::new(report.freed_bytes, true, seed));
                }
            }
            WorkerMsg::ExecDone { job_gen, kind, report, target } => {
                if job_gen != self.exec_gen {
                    return;
                }
                self.exec_running = false;
                self.exec_started_at = None;
                self.history = load_history();
                self.refresh_vault_batches();
                let removed_any = (report.trashed_count + report.deleted_count) > 0;
                let tone = if report.admin_cancelled || (report.failed_count > 0 && !removed_any) {
                    2
                } else if report.failed_count > 0 {
                    1
                } else {
                    0
                };
                self.toasts.push((report.summary_text(), tone));
                if tone == 0 && self.config.warm_animations {
                    let seed = (self.history.len() as u64).wrapping_mul(1315423911).wrapping_add(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
                    if report.freed_bytes > 0 {
                        self.celebration = Some(crate::warmth::CelebrationState::new(report.freed_bytes, false, seed));
                    } else if report.vault_stored_count > 0 || report.trashed_count > 0 {
                        self.celebration = Some(crate::warmth::CelebrationState::staged(report.vault_stored_count > 0, seed));
                    }
                }
                self.show_failures = !report.failures.is_empty();
                self.last_failures = report.failures.clone();
                self.disk_checked_at = None;

                let w = self.waker.clone();
                match kind {
                    ExecKind::UninstallApp => {
                        let mut still_on_disk = false;
                        if let Some(t) = target {
                            still_on_disk = fxcore::models::path_exists(&t.path) && !report.admin_cancelled;
                        }
                        if let Some(w) = w {
                            self.start_inventory(w);
                        }
                        if still_on_disk {
                            if let (Some(sel), Some(w)) = (self.selected_app.clone(), self.waker.clone()) {
                                self.start_leftover_scan(sel, w);
                            }
                        } else {
                            self.selected_app = None;
                            self.leftovers.clear();
                            self.checked.clear();
                            self.scanning = false;
                        }
                    }
                    ExecKind::CleanDev => {
                        self.dep_slim.items.retain(|i| fxcore::models::path_exists(&i.path));
                        self.start_dev_load();
                    }
                    ExecKind::CleanSocial => {
                        self.start_social_scan();
                    }
                    ExecKind::CleanAgents => {
                        self.start_agent_load();
                    }
                    ExecKind::CleanDocker => {
                        self.docker_img_checked.clear();
                        self.start_docker_refresh();
                    }
                    ExecKind::CleanZombie => {
                        self.zombie_items.retain(|it| fxcore::models::path_exists(&it.build_path));
                        self.zombie_checked.retain(|id| fxcore::models::path_exists(id));
                    }
                    ExecKind::CleanDedup => {
                        for g in &mut self.dedup.groups {
                            g.files.retain(|f| fxcore::models::path_exists(&f.path));
                        }
                        self.dedup.groups.retain(|g| g.files.len() >= 2);
                        for g in &mut self.dedup.groups {
                            if g.keep_index >= g.files.len() { g.keep_index = g.files.len() - 1; }
                        }
                        self.dedup.checked.retain(|p| fxcore::models::path_exists(p));
                    }
                    ExecKind::CleanOrphans => {
                        self.orphan_view.perm_blocked_count = report.failures.iter().filter(|f| f.contains("完全磁盘访问权限")).count();
                        self.orphan_view.items.retain(|it| {
                            let keep = match &it.action {
                                fxcore::models::RemovalAction::Path(p) => fxcore::models::path_exists(p.as_str()),
                                _ => !self.orphan_view.checked.contains(&it.id),
                            };
                            if !keep { self.orphan_view.checked.remove(&it.id); }
                            keep
                        });
                    }
                    ExecKind::CleanScanAll => {
                        self.scan_hub.on_clean_done(&report);
                        // 让各专页下次进入时自动重扫最新磁盘状态，绝不残留已清掉的旧数据
                        self.dev.started = false;
                        self.agent_started = false;
                        self.social_started = false;
                        self.orphan_view.started = false;
                        self.dep_slim.started = false;
                        self.zombie_started = false;
                    }
                }
                // 无论用户在哪个页面执行了清理，统一「扫描清理」页都同步剔除磁盘上已不存在的条目
                self.scan_hub.prune_missing();
            }
        }
    }

    pub fn periodic_refresh(&mut self) {
        let need_disk = self.disk_checked_at.map(|t| t.elapsed().as_secs() >= 15).unwrap_or(true);
        if need_disk {
            self.disk_bytes = fsutil::available_disk_bytes();
            self.fda = fsutil::has_full_disk_access();
            self.disk_checked_at = Some(Instant::now());
        }
        // 清理已不在磁盘的选中应用状态标记
        if let Some(sel) = self.selected_app.clone() {
            if let Some(a) = self.apps.iter().find(|a| a.id == sel.id) {
                if a.is_running != sel.is_running {
                    self.selected_app = Some(a.clone());
                }
            }
        }
    }
}


pub fn fmt_b(b: u64) -> String {
    fxcore::models::format_bytes(b)
}

#[derive(Debug, Clone)]
pub struct FlowParticle {
    pub port_id: String,
    pub progress: f32, // 0.0 -> 1.0
    pub inbound: bool, // true: 从外部节点流向中心 Mac（下载）；false: 从 Mac 流向外部（上传）
    pub speed: f32,    // 每秒推进进度比例
    #[allow(dead_code)]
    pub lane: f32,     // 法向偏移像素，双车道分流
}

impl FxClearApp {
    pub fn font_preset_is_builtin(&self) -> bool {
        self.config.font_preset != "system"
    }
}

fn now_epoch_millis_u64() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod trunk_consolidation_tests {
    use super::*;

    #[test]
    fn signal_guard_blocks_during_exec_and_done_records_honestly_without_disk_write() {
        let mut app = FxClearApp::new_with_args(20, None);
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        app.exec_running = true;
        app.exec_signal_process(pid, true);
        assert!(app.toasts.last().map(|t| t.1 == 2 && t.0.contains("正在进行")).unwrap_or(false));
        assert!(child.try_wait().unwrap().is_none(), "互斥拦截期间子进程绝不能被杀死");
        app.exec_running = false;
        let _ = child.kill();
        let _ = child.wait();

        let before = app.history.len();
        app.handle_msg(WorkerMsg::ProcessSignalDone {
            pid: 4242, ok: true, exited: false, msg: "已发送信号但仍在运行".into(),
        });
        assert_eq!(app.history.len(), before + 1);
        assert_eq!(app.history[0].mode, "结束进程");
        assert_eq!(app.history[0].freed_bytes, 0);
        assert_eq!(app.history[0].failed_count, 1);
        assert_eq!(fxcore::history::history_row_size_label(&app.history[0]), "未结束");
        assert_eq!(app.toasts.last().map(|t| t.1), Some(2));

        app.handle_msg(WorkerMsg::ProcessSignalDone {
            pid: 4243, ok: true, exited: true, msg: "已结束".into(),
        });
        assert_eq!(app.history[0].deleted_count, 1);
        assert_eq!(app.history[0].freed_bytes, 0);
        assert_eq!(app.toasts.last().map(|t| t.1), Some(0));

        let c = crate::warmth::CelebrationState::staged(true, 1);
        assert!(!c.headline.contains("释放"), "纯暂存横幅绝不能声称已释放");
        let c2 = crate::warmth::CelebrationState::staged(false, 1);
        assert!(!c2.headline.contains("释放"));
    }
}

#[cfg(test)]
mod ablation_signal_probe {
    use super::*;

    fn pump_for(app: &mut FxClearApp, ms: u64) {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(ms) {
            while let Ok(m) = app.rx.try_recv() {
                app.handle_msg(m);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    #[test]
    #[ignore]
    fn ablation_signal_probe_entry() {
        let norm_pid: i32 = std::env::var("FXC_NORM_PID").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        let ign_pid: i32 = std::env::var("FXC_IGN_PID").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        let guard_pid: i32 = std::env::var("FXC_GUARD_PID").ok().and_then(|s| s.parse().ok()).unwrap_or(0);

        let mut app = FxClearApp::new_with_args(20, None);

        let t0 = app.toasts.len();
        let h0 = app.history.len();
        app.exec_signal_process(norm_pid, false);
        pump_for(&mut app, 2500);
        let new_t0 = &app.toasts[t0.min(app.toasts.len())..];
        let norm_ok_toasts = new_t0.iter().filter(|t| t.1 == 0).count();
        let norm_err_toasts = new_t0.iter().filter(|t| t.1 == 2).count();
        let norm_hist_written = app.history.len().saturating_sub(h0);

        let t1 = app.toasts.len();
        let h1 = app.history.len();
        app.exec_signal_process(ign_pid, false);
        pump_for(&mut app, 3000);
        let new_t1 = &app.toasts[t1.min(app.toasts.len())..];
        let ign_ok_toasts = new_t1.iter().filter(|t| t.1 == 0).count();
        let ign_err_toasts = new_t1.iter().filter(|t| t.1 == 2).count();
        let ign_hist_written = app.history.len().saturating_sub(h1);

        app.exec_running = true;
        app.exec_signal_process(guard_pid, true);
        pump_for(&mut app, 1200);
        app.exec_running = false;

        let out = serde_json::json!({
            "norm_ok_toasts": norm_ok_toasts,
            "norm_err_toasts": norm_err_toasts,
            "norm_hist_written": norm_hist_written,
            "ign_ok_toasts": ign_ok_toasts,
            "ign_err_toasts": ign_err_toasts,
            "ign_hist_written": ign_hist_written,
            "total_ledger_records": app.history.len(),
        });
        println!("ABLATION_JSON:{out}");
    }
}

impl FxClearApp {
    pub fn open_fda_permission_guide(&mut self, reset_records: bool) {
        self.last_fda_guide_action = Some(reset_records);
        #[cfg(test)]
        {
            self.toasts.push((format!("（测试模拟权限引导 reset={reset_records}）"), 0));
        }
        #[cfg(not(test))]
        {
            if reset_records {
                std::thread::spawn(|| {
                    let _ = fxcore::fda::reset_own_fda_records();
                    fxcore::fda::open_fda_settings();
                    fxcore::fda::reveal_app_in_finder_for_fda();
                });
            } else {
                fxcore::fda::open_fda_settings();
                fxcore::fda::reveal_app_in_finder_for_fda();
            }
        }
    }
}
