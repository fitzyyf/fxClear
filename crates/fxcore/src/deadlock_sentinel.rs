//! 死锁值守哨兵核心模型与存档（单一职责）
//! 只负责：死锁环签名、现场快照构建/落盘/滚动保留、按签名去重报警状态机与系统通知。

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::thread_analyzer::{build_deadlock_mermaid, DeadlockDiagnosis, DeadlockVerdict};

fn home_root() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
        .join("Library/Application Support/fxClear")
}

fn simple_hash64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes { h = (h ^ b as u64).wrapping_mul(0x100000001b3); }
    h
}

fn format_local_time(ms: u64) -> String {
    let secs = (ms / 1000) as libc::time_t;
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

// ===================== 1. 死锁值守哨兵 =====================

pub fn incidents_dir() -> PathBuf {
    let d = home_root().join("deadlock_incidents");
    let _ = std::fs::create_dir_all(&d);
    d
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RingThreadSnapshot {
    pub tid: u64,
    pub name: String,
    pub wait_label: String,
    pub business_location: String,
}

/// 死锁现场快照档案（落盘保存，进程重启/崩溃后依然可回放复盘）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadlockIncident {
    pub id: String,
    pub captured_epoch_ms: u64,
    pub captured_text: String,
    pub pid: i32,
    pub process_name: String,
    pub summary: String,
    pub ring_threads: Vec<RingThreadSnapshot>,
    pub collateral_names: Vec<String>,
    pub mermaid: String,
    pub full_report: String,
    pub ring_signature: String,
}

pub fn ring_signature_of(diag: &DeadlockDiagnosis) -> String {
    let mut parts: Vec<String> = diag.rows.iter()
        .filter(|r| r.in_deadlock_ring)
        .map(|r| format!("{}:{}", r.tid, r.business_location))
        .collect();
    parts.sort();
    let joined = parts.join("|");
    format!("{:016x}", simple_hash64(joined.as_bytes()))
}


pub fn build_incident(pid: i32, process_name: &str, diag: &DeadlockDiagnosis, now_ms: u64) -> DeadlockIncident {
    let ring_threads: Vec<RingThreadSnapshot> = diag.rows.iter()
        .filter(|r| r.in_deadlock_ring)
        .map(|r| RingThreadSnapshot {
            tid: r.tid, name: r.name.clone(), wait_label: r.wait_class.label().to_string(), business_location: r.business_location.clone(),
        })
        .collect();
    let collateral_names: Vec<String> = diag.rows.iter()
        .filter(|r| r.is_collateral_victim)
        .map(|r| r.name.clone())
        .collect();
    let mut full_report = String::new();
    full_report.push_str(&format!("死锁哨兵抓取的现场快照\n时间: {}\n进程: {} (PID {})\n结论: {}\n摘要: {}\n\n", format_local_time(now_ms), process_name, pid, diag.verdict.label(), diag.summary_text));
    for r in diag.rows.iter().filter(|r| r.in_deadlock_ring || r.is_collateral_victim) {
        let tag = if r.in_deadlock_ring { "【死锁环】" } else { "【连带阻塞】" };
        full_report.push_str(&format!("{}{} (TID {}) - {} - {}\n", tag, r.name, r.tid, r.wait_class.label(), r.business_location));
        for f in r.frames.iter().rev() {
            if f.source_loc.is_empty() {
                full_report.push_str(&format!("    at {} ({}, {})\n", f.symbol, f.binary, f.addr));
            } else {
                full_report.push_str(&format!("    at {} ({})\n", f.symbol, f.source_loc));
            }
        }
        full_report.push('\n');
    }
    DeadlockIncident {
        id: format!("inc-{}-{}", now_ms, pid),
        captured_epoch_ms: now_ms,
        captured_text: format_local_time(now_ms),
        pid,
        process_name: process_name.to_string(),
        summary: diag.summary_text.clone(),
        ring_threads,
        collateral_names,
        mermaid: build_deadlock_mermaid(diag),
        full_report,
        ring_signature: ring_signature_of(diag),
    }
}

pub fn save_incident(inc: &DeadlockIncident) {
    let dir = incidents_dir();
    let path = dir.join(format!("{}.json", inc.id));
    let tmp = dir.join(format!("{}.json.tmp", inc.id));
    if let Ok(bytes) = serde_json::to_vec_pretty(inc) {
        if let Ok(mut f) = std::fs::File::create(&tmp) {
            let _ = f.write_all(&bytes);
            let _ = f.sync_all();
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    // 滚动清理：最多保留最新 30 份
    let mut all = list_recent_incidents();
    while all.len() > 30 {
        if let Some(old) = all.pop() {
            let _ = std::fs::remove_file(dir.join(format!("{}.json", old.id)));
        } else { break; }
    }
}

pub fn list_recent_incidents() -> Vec<DeadlockIncident> {
    let dir = incidents_dir();
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "json").unwrap_or(false) {
                if let Ok(s) = std::fs::read_to_string(&p) {
                    if let Ok(inc) = serde_json::from_str::<DeadlockIncident>(&s) {
                        out.push(inc);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.captured_epoch_ms.cmp(&a.captured_epoch_ms));
    out
}

pub fn clear_incidents() {
    let dir = incidents_dir();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.path().extension().map(|x| x == "json").unwrap_or(false) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// 哨兵状态机：对每个被监视 PID 记录「已报过警的死锁签名集合」
#[derive(Default)]
pub struct SentinelTracker {
    reported_sigs: HashMap<i32, HashSet<String>>,
}

impl SentinelTracker {
    /// 根据一次完整死锁诊断更新状态机，返回是否「应该发报警通知并存档」（同一死锁持续期间只报一次）
    pub fn on_scan_result(&mut self, pid: i32, diag: &DeadlockDiagnosis) -> bool {
        if diag.verdict == DeadlockVerdict::NoDeadlock || diag.verdict == DeadlockVerdict::SingleLockBlock {
            // 进程死锁已解除或恢复正常：清除已报记录，下一次再发生新的死锁可以再次报警
            self.reported_sigs.remove(&pid);
            return false;
        }
        if diag.verdict != DeadlockVerdict::ConfirmedDeadlock {
            // 仅疑似锁饥饿时不发强警报
            return false;
        }
        let sig = ring_signature_of(diag);
        let set = self.reported_sigs.entry(pid).or_default();
        if set.contains(&sig) {
            false // 同一个死锁环已经报过警，不重复轰炸
        } else {
            set.insert(sig);
            true
        }
    }

    pub fn forget_pid(&mut self, pid: i32) {
        self.reported_sigs.remove(&pid);
    }
}


/// 发送 macOS 原生系统通知（轻量、不抢焦点）
pub fn send_macos_notification(title: &str, body: &str) {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"").chars().take(220).collect::<String>();
    let script = format!("display notification \"{}\" with title \"{}\" sound name \"Pop\"", esc(body), esc(title));
    let _ = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::thread_analyzer::{DeadlockVerdict, ThreadDiagRow, ThreadWaitClass};

    fn fake_diag(ring: &[(u64, &str)]) -> DeadlockDiagnosis {
        let rows: Vec<ThreadDiagRow> = ring.iter().map(|(tid, loc)| ThreadDiagRow {
            tid: *tid, name: format!("T{}", tid), queue_label: String::new(), is_main: false,
            wait_class: ThreadWaitClass::MutexLock, business_location: loc.to_string(), cpu_percent: 0.0,
            sleep_secs: 10, stack_unchanged: true, cpu_delta_ms: 0.0, is_lock_stalled: true,
            in_deadlock_ring: true, is_collateral_victim: false, frames: Vec::new(),
        }).collect();
        DeadlockDiagnosis {
            pid: 4321, verdict: if ring.is_empty() { DeadlockVerdict::NoDeadlock } else { DeadlockVerdict::ConfirmedDeadlock },
            window_secs: 1.8, sample_count_rounds: 3, is_java: false, java_deadlock_text: String::new(),
            ring_tids: ring.iter().map(|x| x.0).collect(), collateral_tids: Vec::new(),
            rows, summary_text: "测试死锁摘要".into(),
        }
    }

    #[test]
    fn sentinel_only_alerts_once_per_same_ring_and_rearms_after_recovery() {
        let mut tracker = SentinelTracker::default();
        let d1 = fake_diag(&[(101, "a.c:10"), (102, "b.c:20")]);
        assert!(tracker.on_scan_result(4321, &d1), "第一次确认死锁必须报警");
        assert!(!tracker.on_scan_result(4321, &d1), "同一个死锁环持续期间绝不能反复报警轰炸用户");

        // 恢复正常后清除已报签名（自动解锁）
        let ok = fake_diag(&[]);
        assert!(!tracker.on_scan_result(4321, &ok));
        // 再次发生相同签名的死锁，因为中间已经恢复过一次，必须重新报警！
        assert!(tracker.on_scan_result(4321, &d1), "死锁恢复后再次发生死锁必须重新报警");

        // 仅单线程锁阻塞或疑似锁饥饿不强报警
        let mut single = fake_diag(&[(101, "a.c:10")]);
        single.verdict = DeadlockVerdict::SingleLockBlock;
        tracker.forget_pid(4321);
        assert!(!tracker.on_scan_result(4321, &single));
    }

}
