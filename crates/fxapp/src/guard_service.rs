//! 后台守护调度中心（从零重写 · 唯一后台守护线程 + 本页动作统一入口）
//!
//! 职责：
//! 1. 死锁值守：按用户添加的目标 PID 定期做死锁扫描，确认死锁自动留存现场、去重报警、发系统通知；
//! 2. 磁盘水位自洁：可用空间跌破阈值且过冷却期，只清理白名单纯下载缓存；
//! 3. UI 帧驱动 `tick(app)` 与依赖瘦身扫描 `FxClearApp::start_dep_slim_scan` 也集中在本模块，不散落 state.rs / jobs.rs。

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fxcore::deadlock_sentinel::{
    build_incident, save_incident, send_macos_notification, DeadlockIncident, SentinelTracker,
};

#[derive(Debug, Clone, Default)]
pub struct SentinelWatchTarget {
    pub pid: i32,
    pub name: String,
    pub interval_secs: u64,
}

#[derive(Debug, Clone)]
pub enum GuardSharedEvent {
    DeadlockCaught(Box<DeadlockIncident>),
    AutoCleanFinished { freed_bytes: u64, removed_paths: usize },
}

#[derive(Default)]
pub struct GuardSharedState {
    pub watched_targets: Vec<SentinelWatchTarget>,
    pub auto_guard_enabled: bool,
    pub auto_guard_min_free_gb: u32,
    pub main_exec_running: bool,
    pub events: Vec<GuardSharedEvent>,
    pub last_scan_notes: HashMap<i32, String>,
}

fn stamp_file() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    std::path::PathBuf::from(home).join("Library/Application Support/fxClear/auto_guard_last_run.txt")
}

fn epoch_ms_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn run_deadlock_watch_loop(
    targets: &[SentinelWatchTarget],
    last_check_at: &mut HashMap<i32, Instant>,
    tracker: &mut SentinelTracker,
    shared: &Arc<Mutex<GuardSharedState>>,
) {
    let alive_ids: Vec<i32> = targets.iter().map(|t| t.pid).collect();
    last_check_at.retain(|pid, _| alive_ids.contains(pid));
    if targets.is_empty() { return; }

    for t in targets {
        let due = last_check_at.get(&t.pid).map(|at| at.elapsed() >= Duration::from_secs(t.interval_secs.max(15))).unwrap_or(true);
        if !due { continue; }
        if unsafe { libc::kill(t.pid, 0) } != 0 {
            if let Ok(mut g) = shared.lock() { g.last_scan_notes.insert(t.pid, "进程已退出".into()); }
            continue;
        }
        last_check_at.insert(t.pid, Instant::now());
        if let Ok(mut g) = shared.lock() { g.last_scan_notes.insert(t.pid, "正在抓栈分析…".into()); }

        match fxcore::thread_analyzer::run_deadlock_scan(t.pid, 1300, |_| {}) {
            Ok(diag) => {
                let should_alert = tracker.on_scan_result(t.pid, &diag);
                let note = if diag.verdict == fxcore::thread_analyzer::DeadlockVerdict::NoDeadlock {
                    "运行正常（刚检查）".to_string()
                } else {
                    format!("异常：{}", diag.verdict.label())
                };
                if let Ok(mut g) = shared.lock() {
                    g.last_scan_notes.insert(t.pid, note);
                    if should_alert {
                        let inc = build_incident(t.pid, &t.name, &diag, epoch_ms_now());
                        save_incident(&inc);
                        send_macos_notification(
                            "澄净死锁哨兵：抓到程序死锁",
                            &format!("{} (PID {}) 陷入死锁，{} 个线程卡在锁上。现场快照已保存！", t.name, t.pid, inc.ring_threads.len()),
                        );
                        g.events.push(GuardSharedEvent::DeadlockCaught(Box::new(inc)));
                    }
                }
            }
            Err(e) => {
                if let Ok(mut g) = shared.lock() {
                    g.last_scan_notes.insert(t.pid, format!("监测跳过：{}", e.chars().take(30).collect::<String>()));
                }
            }
        }
    }
}

fn run_auto_guard_if_needed(shared: &Arc<Mutex<GuardSharedState>>, next_check: &mut Instant) {
    if Instant::now() < *next_check { return; }
    let (auto_en, auto_gb, busy) = match shared.lock() {
        Ok(g) => (g.auto_guard_enabled, g.auto_guard_min_free_gb, g.main_exec_running),
        Err(_) => return,
    };
    if !auto_en || busy { return; }
    *next_check = Instant::now() + Duration::from_secs(30);

    let free_b = fxcore::auto_guard::total_disk_free_bytes();
    let threshold_b = (auto_gb.max(10) as u64).saturating_mul(1024 * 1024 * 1024);
    let now_ms = epoch_ms_now();
    let last_ms: u64 = std::fs::read_to_string(stamp_file()).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    if !fxcore::auto_guard::should_trigger_auto_guard(free_b, threshold_b, last_ms, now_ms, 30) { return; }

    let _ = std::fs::write(stamp_file(), now_ms.to_string());
    let items = fxcore::dev_cleaner::list_dev_items();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sizes: HashMap<String, u64> = fxcore::dev_cleaner::compute_dev_sizes(&items, Arc::clone(&cancel)).into_iter().collect();
    let mut measured = items;
    for it in &mut measured {
        if let Some(sz) = sizes.get(&it.id) { it.size_bytes = *sz; it.size_known = true; }
    }
    let picked = fxcore::auto_guard::pick_auto_guard_items(&measured);
    let mut planned = Vec::new();
    for it in &picked { planned.extend(fxcore::dev_cleaner::dev_item_to_planned(it)); }
    if planned.is_empty() { return; }

    let report = fxcore::removal::execute_removal(&planned, fxcore::models::RemovalMode::Permanent, None, cancel, |_, _, _| {});
    let rec = fxcore::history::make_record(
        &format!("磁盘自洁守护自动释放纯缓存（可用空间低于 {} GB）", auto_gb),
        fxcore::models::RemovalMode::Permanent,
        &report,
    );
    let _ = fxcore::history::append_history(&rec);
    if let Ok(mut g) = shared.lock() {
        g.events.push(GuardSharedEvent::AutoCleanFinished { freed_bytes: report.freed_bytes, removed_paths: report.deleted_count });
    }
    send_macos_notification(
        "澄净自洁守护已出手",
        &format!("可用空间低于 {} GB，已自动释放 {} 纯缓存（可随时重新下载）", auto_gb, fxcore::models::format_bytes(report.freed_bytes)),
    );
}

/// 启动全局守护线程（由 tick 首次调用时启动一次）
pub fn start_guard_service(shared: Arc<Mutex<GuardSharedState>>) {
    std::thread::spawn(move || {
        let mut tracker = SentinelTracker::default();
        let mut last_check_at: HashMap<i32, Instant> = HashMap::new();
        let mut next_auto_guard_check = Instant::now() + Duration::from_secs(8);
        loop {
            std::thread::sleep(Duration::from_millis(800));
            let targets = shared.lock().map(|mut g| {
                let alive: Vec<i32> = g.watched_targets.iter().map(|t| t.pid).collect();
                g.last_scan_notes.retain(|k, _| alive.contains(k));
                g.watched_targets.clone()
            }).unwrap_or_default();

            run_deadlock_watch_loop(&targets, &mut last_check_at, &mut tracker, &shared);
            run_auto_guard_if_needed(&shared, &mut next_auto_guard_check);
        }
    });
}

/// 主 UI 帧驱动（由 app.rs 的 ui() 每帧轻量调用，内部自带 600ms 节流）
pub fn tick(app: &mut crate::state::FxClearApp) {
    let now = Instant::now();
    if !app.guard.started {
        app.guard.started = true;
        if let Ok(mut g) = app.guard.shared.lock() {
            g.auto_guard_enabled = app.config.auto_guard_enabled;
            g.auto_guard_min_free_gb = app.config.auto_guard_min_free_gb;
        }
        start_guard_service(app.guard.shared.clone());
    }
    if app.sentinel.last_poll.map(|t| t.elapsed() < Duration::from_millis(600)).unwrap_or(false) { return; }
    app.sentinel.last_poll = Some(now);

    let events = {
        if let Ok(mut g) = app.guard.shared.lock() {
            g.main_exec_running = app.exec_running;
            g.auto_guard_enabled = app.config.auto_guard_enabled;
            g.auto_guard_min_free_gb = app.config.auto_guard_min_free_gb;
            std::mem::take(&mut g.events)
        } else { Vec::new() }
    };
    for ev in events {
        match ev {
            GuardSharedEvent::DeadlockCaught(inc) => {
                app.sentinel.banner = Some(format!(
                    "死锁哨兵刚抓到 {} (PID {}) 发生死锁（{} 个线程卷入锁环），现场快照已保存！",
                    inc.process_name, inc.pid, inc.ring_threads.len()
                ));
                app.sentinel.incidents.insert(0, (*inc).clone());
                app.sentinel.incidents.truncate(30);
                app.sentinel.view_id = Some(inc.id.clone());
                app.toasts.push(("死锁哨兵抓到现行！已保存死锁现场快照".into(), 0));
            }
            GuardSharedEvent::AutoCleanFinished { freed_bytes, removed_paths } => {
                app.history = fxcore::history::load_history();
                app.toasts.push((format!("磁盘自洁守护：已自动清理 {} 项纯缓存，释放 {}", removed_paths, fxcore::models::format_bytes(freed_bytes)), 0));
            }
        }
    }
}

impl crate::state::FxClearApp {
    /// 依赖精细瘦身后台扫描（放在调度中心集中管理，不再堆在 jobs.rs）
    pub fn start_dep_slim_scan(&mut self) {
        if self.dep_slim.loading { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.dep_slim.loading = true;
        self.dep_slim.stage = "正在按文件最后访问时间分析依赖活跃情况…".into();
        self.dep_slim.cancel.store(false, Ordering::Relaxed);
        let cancel = Arc::clone(&self.dep_slim.cancel);
        let tx = self.tx.clone();
        let kind_idx = self.dep_slim.kind_idx;
        let days: u64 = match self.dep_slim.days_idx { 0 => 30, 2 => 180, _ => 90 };
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        std::thread::spawn(move || {
            let now = fxcore::fsutil::now_timestamp();
            let mut items = Vec::new();
            if kind_idx == 0 || kind_idx == 1 {
                let m2 = std::path::PathBuf::from(&home).join(".m2/repository");
                items.extend(fxcore::idle_dep_slim::scan_idle_maven_repo(&m2, days, now));
            }
            if cancel.load(Ordering::Relaxed) { return; }
            if kind_idx == 0 || kind_idx == 2 {
                let cargo = std::path::PathBuf::from(&home).join(".cargo/registry/src");
                items.extend(fxcore::idle_dep_slim::scan_idle_cargo_src(&cargo, days, now));
            }
            items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
            let _ = tx.send(crate::worker::WorkerMsg::DepSlimLoaded(items));
            waker.wake();
        });
    }
}
