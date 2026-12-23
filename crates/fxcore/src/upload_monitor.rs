//! 上传流量监控：谁在上传、实时上传速率、监控期间累计上传量、峰值与历史曲线、远端上传目的地。

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

use crate::fsutil;
use crate::port_mgr::{classify_peer_ip, PeerScope};
use crate::process_mgr;

/// 小于等于该阈值（B/s）视为非持续上传抖动（忽略心跳包微流量）
pub const ACTIVE_UPLOAD_BPS: f64 = 1024.0;
/// 已退出进程的统计保留秒数（方便抓到「一闪而过传完就退」的后台上传器）
pub const EXITED_RETAIN_SECS: f64 = 60.0;
/// 单进程保留最近多少个采样点
pub const HISTORY_CAP: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub struct UploadPeer {
    pub ip: String,
    pub port: u16,
    pub scope_label: String, // "公网" / "局域网"
    pub is_public: bool,
}

#[derive(Debug, Clone)]
pub struct UploadProcessStat {
    pub pid: i32,
    pub name: String,
    pub exe_path: String,
    pub is_running: bool,
    pub tx_bps: f64,
    pub rx_bps: f64,
    pub session_tx_bytes: u64, // 自开启监控以来累计上传（抓「刚传完一大波」）
    pub session_rx_bytes: u64,
    pub lifetime_tx_bytes: u64, // 进程启动以来 nettop 累计上传参考
    pub peak_tx_bps: f64,
    pub share_percent: f32,
    pub last_upload_ago_secs: f64,
    pub history_tx_bps: VecDeque<f64>,
    pub peers: Vec<UploadPeer>,
}

impl UploadProcessStat {
    pub fn is_uploading_now(&self) -> bool {
        self.tx_bps >= ACTIVE_UPLOAD_BPS
    }

    /// 值得在「只看传过数据的」列表出现：正在上传 或 监控期内累计上传 ≥ 8KB
    pub fn has_meaningful_upload(&self) -> bool {
        self.is_uploading_now() || self.session_tx_bytes >= 8 * 1024
    }
}

#[derive(Debug, Clone, Default)]
pub struct UploadSnapshot {
    pub items: Vec<UploadProcessStat>,
    pub total_tx_bps: f64,
    pub total_rx_bps: f64,
    pub session_total_tx_bytes: u64,
    pub monitoring_secs: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadSortMode {
    LiveRate = 0,
    SessionTotal = 1,
    PeakRate = 2,
    DownloadRate = 3,
}

impl UploadSortMode {
    pub fn from_index(i: usize) -> Self {
        match i {
            0 => Self::LiveRate,
            1 => Self::SessionTotal,
            2 => Self::PeakRate,
            _ => Self::DownloadRate,
        }
    }
}

pub fn sort_and_filter_upload_items(
    items: &mut Vec<UploadProcessStat>,
    sort_mode: UploadSortMode,
    only_uploaded: bool,
    query: &str,
) {
    let q = query.trim().to_lowercase();
    items.retain(|it| {
        if only_uploaded && !it.has_meaningful_upload() {
            return false;
        }
        if q.is_empty() {
            return true;
        }
        if it.name.to_lowercase().contains(&q) || it.pid.to_string() == q {
            return true;
        }
        it.peers.iter().any(|p| p.ip.to_lowercase().contains(&q))
    });

    items.sort_by(|a, b| {
        let ord = match sort_mode {
            UploadSortMode::LiveRate => a.tx_bps.partial_cmp(&b.tx_bps).unwrap_or(std::cmp::Ordering::Equal),
            UploadSortMode::SessionTotal => a.session_tx_bytes.cmp(&b.session_tx_bytes),
            UploadSortMode::PeakRate => a.peak_tx_bps.partial_cmp(&b.peak_tx_bps).unwrap_or(std::cmp::Ordering::Equal),
            UploadSortMode::DownloadRate => a.rx_bps.partial_cmp(&b.rx_bps).unwrap_or(std::cmp::Ordering::Equal),
        };
        ord.reverse()
            .then_with(|| b.session_tx_bytes.cmp(&a.session_tx_bytes))
            .then_with(|| b.tx_bps.partial_cmp(&a.tx_bps).unwrap_or(std::cmp::Ordering::Equal))
    });
}

pub fn is_protected_uploader(pid: i32, path: &str, name: &str) -> bool {
    process_mgr::evaluate_protection(pid, path, name).0
}

fn exe_path_of(pid: i32) -> String {
    unsafe {
        let mut buf = vec![0u8; 1024];
        let n = libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32);
        if n > 0 {
            buf.truncate(n as usize);
            if let Ok(s) = std::str::from_utf8(&buf) {
                return s.to_string();
            }
        }
    }
    String::new()
}

/// 纯差分状态追踪器（与 nettop 执行解耦，便于精确单元测试）
pub struct UploadTracker {
    started_at: Instant,
    prev_cum: HashMap<i32, (u64, u64)>,
    last_seen_at: HashMap<i32, Instant>,
    last_tx_rate: HashMap<i32, f64>,
    last_rx_rate: HashMap<i32, f64>,
    session_tx: HashMap<i32, u64>,
    session_rx: HashMap<i32, u64>,
    peak_tx: HashMap<i32, f64>,
    last_active_at: HashMap<i32, Instant>,
    history_tx: HashMap<i32, VecDeque<f64>>,
    name_cache: HashMap<i32, String>,
    path_cache: HashMap<i32, String>,
    session_total_tx: u64,
    pub prev_sample_start: Option<Instant>,
}

impl Default for UploadTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl UploadTracker {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            prev_cum: HashMap::new(),
            last_seen_at: HashMap::new(),
            last_tx_rate: HashMap::new(),
            last_rx_rate: HashMap::new(),
            session_tx: HashMap::new(),
            session_rx: HashMap::new(),
            peak_tx: HashMap::new(),
            last_active_at: HashMap::new(),
            history_tx: HashMap::new(),
            name_cache: HashMap::new(),
            path_cache: HashMap::new(),
            session_total_tx: 0,
            prev_sample_start: None,
        }
    }

    /// 暂停恢复后调用：只清差分基线保留累计统计，避免把暂停期间流量算成一次巨大尖峰
    pub fn reset_baseline_keep_stats(&mut self) {
        self.prev_cum.clear();
        self.prev_sample_start = None;
    }

    pub fn reset_session(&mut self) {
        self.started_at = Instant::now();
        self.session_tx.clear();
        self.session_rx.clear();
        self.peak_tx.clear();
        self.history_tx.clear();
        self.last_active_at.clear();
        self.last_tx_rate.clear();
        self.last_rx_rate.clear();
        self.session_total_tx = 0;
        self.prev_cum.clear();
        self.prev_sample_start = None;
    }

    pub fn ingest(
        &mut self,
        current: &HashMap<i32, (u64, u64, String, Vec<UploadPeer>)>,
        dt_secs: f64,
    ) -> UploadSnapshot {
        self.ingest_at(current, dt_secs, Instant::now())
    }

    pub fn ingest_at(
        &mut self,
        current: &HashMap<i32, (u64, u64, String, Vec<UploadPeer>)>,
        dt_secs: f64,
        now: Instant,
    ) -> UploadSnapshot {
        let dt = if dt_secs.is_finite() && dt_secs > 0.05 { dt_secs } else { 1.0 };

        for (pid, (bin, bout, name, _)) in current {
            self.name_cache.insert(*pid, name.clone());
            if !self.path_cache.contains_key(pid) {
                self.path_cache.insert(*pid, exe_path_of(*pid));
            }
            self.last_seen_at.insert(*pid, now);

            let mut tx_rate = 0.0f64;
            let mut rx_rate = 0.0f64;
            if let Some((prev_in, prev_out)) = self.prev_cum.get(pid) {
                if bout >= prev_out {
                    let d_out = bout - prev_out;
                    let s_tx = self.session_tx.get(pid).copied().unwrap_or(0).saturating_add(d_out);
                    self.session_tx.insert(*pid, s_tx);
                    self.session_total_tx = self.session_total_tx.saturating_add(d_out);
                    tx_rate = d_out as f64 / dt;
                    let peak = self.peak_tx.entry(*pid).or_insert(0.0);
                    if tx_rate > *peak { *peak = tx_rate; }
                    if tx_rate >= ACTIVE_UPLOAD_BPS {
                        self.last_active_at.insert(*pid, now);
                    }
                }
                if bin >= prev_in {
                    let d_in = bin - prev_in;
                    let s_rx = self.session_rx.get(pid).copied().unwrap_or(0).saturating_add(d_in);
                    self.session_rx.insert(*pid, s_rx);
                    rx_rate = d_in as f64 / dt;
                }
            }
            self.last_tx_rate.insert(*pid, tx_rate);
            self.last_rx_rate.insert(*pid, rx_rate);

            let hist = self.history_tx.entry(*pid).or_default();
            hist.push_back(tx_rate);
            while hist.len() > HISTORY_CAP { hist.pop_front(); }
        }

        // 本次未出现的（已退出）进程：历史曲线补一个 0 点表示已静默
        let gone_pids: Vec<i32> = self.last_seen_at.keys().filter(|p| !current.contains_key(p)).copied().collect();
        for pid in gone_pids {
            self.last_tx_rate.insert(pid, 0.0);
            self.last_rx_rate.insert(pid, 0.0);
            let hist = self.history_tx.entry(pid).or_default();
            hist.push_back(0.0);
            while hist.len() > HISTORY_CAP { hist.pop_front(); }
        }

        self.prev_cum = current.iter().map(|(k, v)| (*k, (v.0, v.1))).collect();

        // 淘汰超过保留时长的已退出进程
        let stale: Vec<i32> = self.last_seen_at.iter()
            .filter(|(_, t)| now.duration_since(**t).as_secs_f64() > EXITED_RETAIN_SECS)
            .map(|(k, _)| *k)
            .collect();
        for pid in stale {
            self.last_seen_at.remove(&pid);
            self.last_tx_rate.remove(&pid);
            self.path_cache.remove(&pid);
            self.last_rx_rate.remove(&pid);
            self.session_tx.remove(&pid);
            self.session_rx.remove(&pid);
            self.peak_tx.remove(&pid);
            self.history_tx.remove(&pid);
        }

        self.build_snapshot(current, now)
    }

    fn build_snapshot(&self, current: &HashMap<i32, (u64, u64, String, Vec<UploadPeer>)>, now: Instant) -> UploadSnapshot {
        let mut items = Vec::new();
        let mut total_tx = 0.0f64;
        let mut total_rx = 0.0f64;

        let mut all_pids: HashSet<i32> = self.last_seen_at.keys().copied().collect();
        all_pids.extend(current.keys());

        for pid in all_pids {
            let is_running = current.contains_key(&pid);
            let name = current.get(&pid).map(|v| v.2.clone())
                .or_else(|| self.name_cache.get(&pid).cloned())
                .unwrap_or_else(|| format!("pid:{}", pid));
            let lifetime_out = current.get(&pid).map(|v| v.1).unwrap_or(0);
            let tx_bps = if is_running { self.last_tx_rate.get(&pid).copied().unwrap_or(0.0) } else { 0.0 };
            let rx_bps = if is_running { self.last_rx_rate.get(&pid).copied().unwrap_or(0.0) } else { 0.0 };
            total_tx += tx_bps;
            total_rx += rx_bps;

            let ago = self.last_active_at.get(&pid)
                .map(|t| now.duration_since(*t).as_secs_f64())
                .unwrap_or(99999.0);

            let mut peers = current.get(&pid).map(|v| v.3.clone()).unwrap_or_default();
            peers.sort_by(|a, b| b.is_public.cmp(&a.is_public).then(a.ip.cmp(&b.ip)).then(a.port.cmp(&b.port)));
            peers.dedup_by(|a, b| a.ip == b.ip && a.port == b.port);
            peers.truncate(6);

            items.push(UploadProcessStat {
                pid,
                name: name.clone(),
                exe_path: self.path_cache.get(&pid).cloned().unwrap_or_default(),
                is_running,
                tx_bps,
                rx_bps,
                session_tx_bytes: self.session_tx.get(&pid).copied().unwrap_or(0),
                session_rx_bytes: self.session_rx.get(&pid).copied().unwrap_or(0),
                lifetime_tx_bytes: lifetime_out,
                peak_tx_bps: self.peak_tx.get(&pid).copied().unwrap_or(0.0),
                share_percent: 0.0,
                last_upload_ago_secs: if is_running { ago } else { 99999.0 },
                history_tx_bps: self.history_tx.get(&pid).cloned().unwrap_or_default(),
                peers,
            });
        }

        if total_tx > 0.01 {
            for it in &mut items {
                if it.is_running {
                    it.share_percent = ((it.tx_bps / total_tx) * 100.0) as f32;
                }
            }
        }

        UploadSnapshot {
            items,
            total_tx_bps: total_tx,
            total_rx_bps: total_rx,
            session_total_tx_bytes: self.session_total_tx,
            monitoring_secs: now.duration_since(self.started_at).as_secs_f64(),
        }
    }
}

/// 解析 lsof -F pcn 的 ESTABLISHED 行，返回 pid -> 非本机远端对端列表
pub fn parse_lsof_established_peers(text: &str) -> HashMap<i32, Vec<UploadPeer>> {
    let mut out: HashMap<i32, Vec<UploadPeer>> = HashMap::new();
    let mut cur_pid: i32 = 0;
    for line in text.lines() {
        if let Some(p) = line.strip_prefix('p') {
            cur_pid = p.trim().parse().unwrap_or(0);
        } else if let Some(n) = line.strip_prefix('n') {
            if cur_pid <= 0 { continue; }
            // 形如 192.168.1.50:52341->183.193.1.2:443 或 [::1]:123->[::1]:456
            let Some((_, remote)) = n.split_once("->") else { continue };
            if remote.ends_with(":*") { continue; }
            let Some(colon) = remote.rfind(':') else { continue };
            let rip_raw = &remote[..colon];
            let rip = rip_raw.trim_start_matches('[').trim_end_matches(']').to_string();
            let Ok(rport) = remote[colon + 1..].parse::<u16>() else { continue };
            let scope = classify_peer_ip(&rip);
            if scope == PeerScope::Local { continue; } // 跳过本机回环连接（不算对外上传）
            let is_public = scope == PeerScope::Public;
            out.entry(cur_pid).or_default().push(UploadPeer {
                ip: rip,
                port: rport,
                scope_label: if is_public { "公网".into() } else { "局域网".into() },
                is_public,
            });
        }
    }
    for v in out.values_mut() {
        v.sort_by(|a, b| b.is_public.cmp(&a.is_public).then(a.ip.cmp(&b.ip)).then(a.port.cmp(&b.port)));
        v.dedup_by(|a, b| a.ip == b.ip && a.port == b.port);
    }
    out
}

/// 解析 nettop -P -x -n -J bytes_in,bytes_out 输出，返回 pid -> (bytes_in, bytes_out, name)
pub fn parse_nettop_named(text: &str) -> HashMap<i32, (u64, u64, String)> {
    let mut out: HashMap<i32, (u64, u64, String)> = HashMap::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 || cols[0] == "time" {
            continue;
        }
        let n = cols.len();
        let out_s = cols[n - 1];
        let in_s = cols[n - 2];
        if !out_s.chars().all(|c| c.is_ascii_digit()) || !in_s.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let prefix = cols[..n - 2].join(" ");
        let Some(last_dot) = prefix.rfind('.') else { continue };
        let pid_str = &prefix[last_dot + 1..];
        if pid_str.is_empty() || !pid_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<i32>() else { continue };
        let raw_name = prefix[..last_dot].trim();
        // 去掉可能的 "HH:MM:SS.xxx" 时间戳首列
        let clean_name = if let Some(sp) = raw_name.find(' ') {
            let first = &raw_name[..sp];
            if first.contains(':') {
                raw_name[sp + 1..].trim().to_string()
            } else { raw_name.to_string() }
        } else { raw_name.to_string() };

        let bin: u64 = in_s.parse().unwrap_or(0);
        let bout: u64 = out_s.parse().unwrap_or(0);
        out.entry(pid).and_modify(|e| {
            if bout > e.1 || (bout == e.1 && bin > e.0) {
                e.0 = bin;
                e.1 = bout;
            }
            if e.2.is_empty() && !clean_name.is_empty() {
                e.2 = clean_name.clone();
            }
        }).or_insert((bin, bout, clean_name));
    }
    out
}

/// 采集一次系统上传状态（nettop 约 0.6~1 秒，lsof 约 30ms，均为后台线程执行）
pub fn sample_live_upload(current_tracker: &mut UploadTracker) -> UploadSnapshot {
    // 相邻两次 nettop 启动时刻差作为精确采样间隔 dt（抵消 nettop 自身的固定采样延迟）
    let start_now = Instant::now();
    let dt = current_tracker.prev_sample_start.map(|prev| start_now.duration_since(prev).as_secs_f64()).unwrap_or(1.5);
    current_tracker.prev_sample_start = Some(start_now);

    let res = fsutil::run_process("/usr/bin/nettop", &["-P", "-x", "-n", "-J", "bytes_in,bytes_out", "-l", "1"], 8);
    let named = parse_nettop_named(&res.stdout);

    let lsof_res = fsutil::run_process("/usr/sbin/lsof", &["-nP", "-iTCP", "-sTCP:ESTABLISHED", "-F", "cn"], 6);
    let peers_map = parse_lsof_established_peers(&lsof_res.stdout);

    let mut full: HashMap<i32, (u64, u64, String, Vec<UploadPeer>)> = HashMap::new();
    for (pid, (bin, bout, name)) in named {
        let peers = peers_map.get(&pid).cloned().unwrap_or_default();
        let display_name = if name.is_empty() { format!("pid:{}", pid) } else { name };
        full.insert(pid, (bin, bout, display_name, peers));
    }

    current_tracker.ingest(&full, dt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn entry(in_b: u64, out_b: u64, name: &str, peers: Vec<UploadPeer>) -> (u64, u64, String, Vec<UploadPeer>) {
        (in_b, out_b, name.into(), peers)
    }

    #[test]
    fn first_sighting_does_not_attribute_lifetime_bytes_and_tracks_bursts() {
        let mut tr = UploadTracker::new();
        let t0 = Instant::now();
        let mut m1 = HashMap::new();
        // 进程已跑了很久：累计已上传 900 MB，首次采样不能把这 900 MB 算进「监控期间上传」
        m1.insert(10, entry(2_000_000_000, 900_000_000, "BaiduNetdisk", vec![]));
        let s1 = tr.ingest_at(&m1, 1.0, t0);
        let it1 = s1.items.iter().find(|i| i.pid == 10).unwrap();
        assert_eq!(it1.session_tx_bytes, 0, "首次见到进程不能把它的历史累计流量算到本次监控头上");
        assert_eq!(s1.session_total_tx_bytes, 0);

        // 第 2 秒：狂传 50 MB
        let mut m2 = HashMap::new();
        m2.insert(10, entry(2_000_100_000, 950_000_000, "BaiduNetdisk", vec![]));
        let s2 = tr.ingest_at(&m2, 2.0, t0 + Duration::from_secs(2));
        let it2 = s2.items.iter().find(|i| i.pid == 10).unwrap();
        assert!((it2.tx_bps - 25_000_000.0).abs() < 1.0, "2 秒传 50MB 速率应为 25 MB/s");
        assert_eq!(it2.session_tx_bytes, 50_000_000);
        assert_eq!(s2.session_total_tx_bytes, 50_000_000);
        assert_eq!(s2.items.len(), 1);

        // 第 10 秒：传完了，停了！现在 tx_bps=0，但累计 50MB 仍在，has_meaningful_upload 必须为 true
        let mut m3 = HashMap::new();
        m3.insert(10, entry(2_000_100_000, 950_000_000, "BaiduNetdisk", vec![]));
        let s3 = tr.ingest_at(&m3, 8.0, t0 + Duration::from_secs(10));
        let it3 = s3.items.iter().find(|i| i.pid == 10).unwrap();
        assert_eq!(it3.tx_bps, 0.0);
        assert_eq!(it3.session_tx_bytes, 50_000_000);
        assert!(it3.has_meaningful_upload(), "刚传完停下来的进程必须仍然能被列出，不能漏掉！");
        assert!(it3.peak_tx_bps >= 25_000_000.0);

        // 纯下载进程不应出现在「只看传过数据的」过滤结果里
        let mut m4 = HashMap::new();
        m4.insert(10, entry(2_000_100_000, 950_000_000, "BaiduNetdisk", vec![]));
        m4.insert(20, entry(1_000_000_000, 2_000, "Downloader", vec![]));
        let mut snap = tr.ingest_at(&m4, 1.0, t0 + Duration::from_secs(11));
        sort_and_filter_upload_items(&mut snap.items, UploadSortMode::LiveRate, true, "");
        assert_eq!(snap.items.len(), 1);
        assert_eq!(snap.items[0].pid, 10);

        // 关掉 only_uploaded 后纯下载进程出现
        let mut snap_all = s1.clone();
        snap_all.items.push(UploadProcessStat {
            pid: 20, name: "Downloader".into(), exe_path: "/usr/local/bin/downloader".into(), is_running: true, tx_bps: 0.0, rx_bps: 8_000_000.0,
            session_tx_bytes: 0, session_rx_bytes: 500_000, lifetime_tx_bytes: 2_000, peak_tx_bps: 0.0,
            share_percent: 0.0, last_upload_ago_secs: 9999.0, history_tx_bps: VecDeque::new(), peers: vec![],
        });
        sort_and_filter_upload_items(&mut snap_all.items, UploadSortMode::DownloadRate, false, "");
        assert_eq!(snap_all.items[0].pid, 20, "按下载排序应把下载 8MB/s 的排第一");
    }

    #[test]
    fn exited_process_kept_for_grace_period_then_pruned_and_counter_reset_safe() {
        let mut tr = UploadTracker::new();
        let t0 = Instant::now();
        let mut m1 = HashMap::new();
        m1.insert(77, entry(0, 1000, "short-uploader", vec![]));
        tr.ingest_at(&m1, 1.0, t0);
        let mut m2 = HashMap::new();
        m2.insert(77, entry(0, 21_000_000, "short-uploader", vec![]));
        tr.ingest_at(&m2, 2.0, t0 + Duration::from_secs(2));

        // 进程退出（采样中消失）
        let empty: HashMap<i32, (u64, u64, String, Vec<UploadPeer>)> = HashMap::new();
        let s = tr.ingest_at(&empty, 2.0, t0 + Duration::from_secs(4));
        assert_eq!(s.items.len(), 1, "刚退出的上传器应在宽限期内保留");
        assert!(!s.items[0].is_running);
        assert_eq!(s.items[0].session_tx_bytes, 21_000_000 - 1000);
        assert_eq!(s.items[0].tx_bps, 0.0, "已退出进程实时速率应为 0");

        // 超过 60 秒宽限期后清理
        let s_late = tr.ingest_at(&empty, 2.0, t0 + Duration::from_secs(70));
        assert!(s_late.items.is_empty(), "超过保留时长后应清理已退出进程状态");

        // 计数器倒退（nettop 重置）绝不能 panic 或溢出
        let mut t2 = UploadTracker::new();
        let mut a = HashMap::new(); a.insert(1, entry(500, 5000, "x", vec![]));
        t2.ingest_at(&a, 1.0, Instant::now());
        let mut b = HashMap::new(); b.insert(1, entry(10, 20, "x", vec![]));
        let s_safe = t2.ingest_at(&b, 1.0, Instant::now());
        assert_eq!(s_safe.items[0].session_tx_bytes, 0, "计数器回退时不计差值");
    }

    #[test]
    fn share_percent_and_peer_filter_and_sort_work() {
        let mut tr = UploadTracker::new();
        let t0 = Instant::now();
        let mut m1 = HashMap::new();
        m1.insert(1, entry(0, 0, "A", vec![]));
        m1.insert(2, entry(0, 0, "B", vec![]));
        tr.ingest_at(&m1, 1.0, t0);

        let pub_peer = UploadPeer { ip: "203.0.113.5".into(), port: 443, scope_label: "公网".into(), is_public: true };
        let mut m2 = HashMap::new();
        m2.insert(1, entry(0, 3_000_000, "A", vec![pub_peer.clone()]));
        m2.insert(2, entry(0, 1_000_000, "B", vec![]));
        let s = tr.ingest_at(&m2, 1.0, t0 + Duration::from_secs(1));
        assert!((s.total_tx_bps - 4_000_000.0).abs() < 1.0);
        let a = s.items.iter().find(|i| i.name == "A").unwrap();
        assert!((a.share_percent - 75.0).abs() < 0.5, "A 占 3/4 上传，份额应为 75%");

        // 按对端 IP 搜索能搜到进程
        let mut items = s.items.clone();
        sort_and_filter_upload_items(&mut items, UploadSortMode::SessionTotal, false, "203.0.113");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "A");
    }

    #[test]
    fn nettop_and_lsof_parsers_handle_real_world_lines() {
        let sample = "time bytes_in bytes_out\n03:02:11.560092 launchd.1  913604  5700\n03:02:11.560106 Google Chrome H.1709   2231006   1166340\n03:02:11.560104 OrbStack Helper.1095   0   0\n";
        let p = parse_nettop_named(sample);
        assert_eq!(p.get(&1).map(|v| (v.0, v.1, v.2.as_str())), Some((913604, 5700, "launchd")));
        assert_eq!(p.get(&1709).map(|v| v.2.as_str()), Some("Google Chrome H"));
        assert_eq!(p.get(&1095).map(|v| (v.0, v.1)), Some((0, 0)));

        let lsof = "p123\ncChrome\nn192.168.1.50:55001->142.250.72.14:443\nn127.0.0.1:55002->127.0.0.1:8080\nn[fd00::1]:55003->[2001:db8::5]:8443\np456\ncNetDisk\nn10.0.0.2:55010->192.168.1.20:445\n";
        let peers = parse_lsof_established_peers(lsof);
        let cp = peers.get(&123).unwrap();
        assert_eq!(cp.len(), 2, "回环对端 127.0.0.1 应被过滤掉");
        assert!(cp[0].is_public, "公网对端应排在前面");
        assert_eq!(cp[0].ip, "142.250.72.14");
        assert_eq!(peers.get(&456).unwrap()[0].scope_label, "局域网");
    }

    #[test]
    fn protected_process_check_flags_self_and_launchd() {
        assert!(is_protected_uploader(1, "/sbin/launchd", "launchd"));
        assert!(is_protected_uploader(std::process::id() as i32, "", "self"));
        assert!(is_protected_uploader(999, "/usr/libexec/cloudd", "cloudd"));
        assert!(!is_protected_uploader(999, "/Applications/NetDisk.app/Contents/MacOS/NetDisk", "NetDisk"));
    }
}
