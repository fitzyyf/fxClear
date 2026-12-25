use fxcore::docker_mgr::{DockerImage, DockerStatus};
use fxcore::models::{
    AppTarget, DevCleanItem, LeftoverItem, OrphanItem, PlannedItem, RemovalMode, RemovalReport,
};
use fxcore::launch_tweaks::{LaunchItem, SimpleToggle};
use fxcore::tcc_cleaner::{NotificationOrphan, TccOrphanRow};
use fxcore::git_cleaner::{GitCleanResult, GitLargeBlob, GitRepoInfo};
use std::collections::HashMap;
use fxcore::models::AgentCacheItem;
use fxcore::process_mgr::ProcessInfo;
use fxcore::updater::UpdateCandidate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecKind {
    UninstallApp,
    CleanDev,
    CleanOrphans,
    CleanDocker,
    CleanAgents,
    CleanSocial,
    CleanZombie,
    CleanDedup,
}

pub enum WorkerMsg {
    AppsLoaded { job_gen: u64, apps: Vec<AppTarget> },
    AppSize { job_gen: u64, id: String, size: u64 },
    LeftoverUpdate { job_gen: u64, stage: String, items: Vec<LeftoverItem>, done: bool },
    DevLoaded { job_gen: u64, items: Vec<DevCleanItem> },
    DevItemSize { job_gen: u64, id: String, size: u64 },
    OrphanProgress { job_gen: u64, stage: String, count: usize },
    OrphansLoaded { job_gen: u64, items: Vec<OrphanItem> },
    OrphanItemSize { job_gen: u64, id: String, size: u64 },
    ExecProgress { job_gen: u64, stage: String, done: usize, total: usize },
    ExecDone {
        job_gen: u64,
        kind: ExecKind,
        report: RemovalReport,
        target: Option<AppTarget>,
    },
    UpdateCheckStage(String),
    UpdatesLoaded(Vec<UpdateCandidate>),
    UpgradeLog(String),
    UpgradeOneDone { name: String, ok: bool },
    UpgradeAllDone { ok: usize, fail: usize },
    DockerLoaded { status: DockerStatus, images: Vec<DockerImage>, contexts: Vec<fxcore::docker_mgr::EngineContext> },
    DockerContextActionDone(std::result::Result<String, String>),
    ProcsLoaded(Vec<ProcessInfo>),
    ExcavateStage(String),
    ExcavateDone { keyword: String, items: Vec<OrphanItem> },
    VaultTaskDone { label: String, mode: RemovalMode, toast_msg: String, report: RemovalReport },
    AgentItemsLoaded(Vec<AgentCacheItem>),
    AgentItemSizes(HashMap<String, u64>),
    GitInspectResult { result: std::result::Result<GitRepoInfo, String> },
    GitScanStage(String),
    GitScanDone { result: std::result::Result<(GitRepoInfo, Vec<GitLargeBlob>), String> },
    GitCleanStage(String),
    GitCleanDone { result: std::result::Result<GitCleanResult, String>, summary_text: String },
    GitFinalActionDone { title: String, message: String, ok: bool, dot_before: u64, dot_after: u64 },
    LaunchItemsLoaded(Vec<LaunchItem>),
    LaunchActionDone(std::result::Result<String, String>),
    PrivacyScanDone {
        notifs: Vec<NotificationOrphan>,
        tcc_rows: std::result::Result<Vec<TccOrphanRow>, String>,
        fda_ok: bool,
    },
    PrivacyCleanDone(std::result::Result<String, String>),
    TogglesLoaded { list: Vec<SimpleToggle>, gk: bool, gk_supported: bool, dark: bool, accent: i32, csr: String, q_apps: Vec<(String, String)> },
    TogglesRefreshed { list: Vec<SimpleToggle>, gk: bool, gk_supported: bool, dark: bool, accent: i32, csr: String, q_apps: Vec<(String, String)>, toast: Option<String> },
    DequarantineDone { ok: bool, msg: String },
    TweakActionDone(std::result::Result<String, String>),
    SystemFontsLoaded(Vec<String>),
    SocialItemsLoaded(Vec<fxcore::social_cleaner::SocialItem>),
    SocialItemSize { id: String, size: u64 },
    SocialQuitDone(std::result::Result<String, String>),
    SocialChatDbResetDone(std::result::Result<String, String>),
    SocialRunningMap(std::collections::HashMap<String, bool>),
    NetRoutesLoaded(fxcore::net_info::NetworkRoutesInfo),
    UploadTick(fxcore::upload_monitor::UploadSnapshot),
    ThreadsLiveLoaded { job_gen: u64, pid: i32, list: Vec<fxcore::thread_analyzer::ThreadInfo> },
    ThreadStacksLoaded { job_gen: u64, pid: i32, result: Result<Vec<fxcore::thread_analyzer::SampledThread>, String> },
    ThreadDiagStage { job_gen: u64, stage: String },
    ThreadDiagDone { job_gen: u64, result: Result<fxcore::thread_analyzer::DeadlockDiagnosis, String> },
    DepSlimLoaded(Vec<fxcore::idle_dep_slim::IdleDepDir>),
    ZombieScanStage(String),
    ZombieScanDone(fxcore::zombie_projects::ZombieScanResult),
    DupScanStage(String),
    DupScanDone(Vec<fxcore::dedup_cleaner::DuplicateGroup>),
    VaultAutoPurged(fxcore::models::RemovalReport),
    BrewMarketLoaded(Vec<fxcore::brew_market::BrewItem>),
    BrewSearchFinished { query: String, result: Result<Vec<fxcore::brew_market::BrewItem>, String> },
    BrewActionLog(String),
    BrewActionDone { summary: String, is_err: bool },
    SystemUpdateLoaded {
        result: Result<Vec<fxcore::system_update::SystemUpdateItem>, String>,
        history: Vec<(String, String, String)>,
        mas: Option<Result<Vec<fxcore::system_update::MasOutdatedItem>, String>>,
        app_store_count: usize,
    },
    SystemUpdateStage(String),
    PortProtocolsDone(std::collections::HashMap<String, fxcore::net_info::ProtocolAnalysis>),
    PortsLoadedWithRates(Vec<fxcore::port_mgr::PortBinding>, HashMap<i32, (f64, f64)>, bool),
    UpdateCheckResult(std::result::Result<fxcore::self_update::RemoteRelease, String>),
    UpdateProgressLog(String),
    UpdateUpgradeDone { ok: bool, message: String, tag: String },
}


pub struct PendingExec {
    pub kind: ExecKind,
    pub history_title: String,
    pub dialog_title: String,
    pub mode: RemovalMode,
    pub items: Vec<PlannedItem>,
    pub terminate_app: Option<(String, String)>,
    pub target: Option<AppTarget>,
    pub admin_count: usize,
    pub has_command: bool,
    pub est_bytes: u64,
    pub extra_warning: Option<String>,
}
