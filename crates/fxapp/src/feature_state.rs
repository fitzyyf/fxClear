//! 功能进化特性的内聚视图状态结构体（避免向 FxClearApp 堆散装字段）。
//! 每个结构体只装本功能自己的状态，并在内部实现清晰的 Default。

use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::guard_service::GuardSharedState;

pub struct GuardHubState {
    pub shared: Arc<Mutex<GuardSharedState>>,
    pub started: bool,
}

impl Default for GuardHubState {
    fn default() -> Self {
        Self { shared: Arc::new(Mutex::new(GuardSharedState::default())), started: false }
    }
}

pub struct SentinelViewState {
    pub incidents: Vec<fxcore::deadlock_sentinel::DeadlockIncident>,
    pub banner: Option<String>,
    pub view_id: Option<String>,
    pub last_poll: Option<Instant>,
    pub interval_secs: u64,
}

impl Default for SentinelViewState {
    fn default() -> Self {
        Self {
            incidents: fxcore::deadlock_sentinel::list_recent_incidents(),
            banner: None,
            view_id: None,
            last_poll: None,
            interval_secs: 30,
        }
    }
}

pub struct LedgerViewState {
    pub tracker: fxcore::upload_ledger::UploadLedgerTracker,
    pub rows: Vec<fxcore::upload_ledger::LedgerEntry>,
    pub total_public: u64,
    pub expanded: bool,
    pub last_refresh: Option<Instant>,
}

impl Default for LedgerViewState {
    fn default() -> Self {
        let tracker = fxcore::upload_ledger::UploadLedgerTracker::new_load();
        let rows = tracker.sorted_public_entries().into_iter().take(20).collect();
        Self { tracker, rows, total_public: 0, expanded: false, last_refresh: None }
    }
}

pub struct DepSlimViewState {
    pub items: Vec<fxcore::idle_dep_slim::IdleDepDir>,
    pub checked: std::collections::HashSet<String>,
    pub loading: bool,
    pub started: bool,
    pub stage: String,
    pub kind_idx: usize,
    pub days_idx: usize,
    pub mode_idx: usize,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for DepSlimViewState {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            checked: std::collections::HashSet::new(),
            loading: false,
            started: false,
            stage: String::new(),
            kind_idx: 0,
            days_idx: 1, // 默认 90 天最稳妥
            mode_idx: 0, // 默认保险箱暂存
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}
