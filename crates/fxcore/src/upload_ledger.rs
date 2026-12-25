//! 今日公网上传账本（单一职责）
//! 只累计公网上传（剔除纯局域网对端），按程序路径跨 PID 合并，按日落盘持久化。

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::upload_monitor::UploadSnapshot;

fn home_root() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
        .join("Library/Application Support/fxClear")
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ===================== 2. 上传流量去向账本 =====================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub key: String,
    pub name: String,
    pub total_public_bytes: u64,
    pub total_lan_bytes: u64,
    pub peak_tx_bps: f64,
    /// 公网目的地 (IP, 累计出现权重) 用于展示 Top 去向
    pub destinations: Vec<(String, u64)>,
    pub last_active_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadLedgerData {
    pub date_ymd: String,
    pub started_ms: u64,
    pub entries: Vec<LedgerEntry>,
}

pub fn ledger_file_path() -> PathBuf { home_root().join("upload_ledger.json") }

pub fn today_ymd() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as libc::time_t).unwrap_or(0);
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
    }
}

pub struct UploadLedgerTracker {
    pub data: UploadLedgerData,
    prev_session_tx: HashMap<i32, u64>,
}

impl Default for UploadLedgerTracker {
    fn default() -> Self {
        Self::new_load()
    }
}

impl UploadLedgerTracker {
    pub fn new_load() -> Self {
        let today = today_ymd();
        let loaded = std::fs::read_to_string(ledger_file_path()).ok()
            .and_then(|s| serde_json::from_str::<UploadLedgerData>(&s).ok())
            .filter(|d| d.date_ymd == today);
        let now = now_epoch_ms();
        let data = loaded.unwrap_or_else(|| UploadLedgerData {
            date_ymd: today,
            started_ms: now,
            entries: Vec::new(),
        });
        Self { data, prev_session_tx: HashMap::new() }
    }

    pub fn reset_today(&mut self) {
        self.data.entries.clear();
        self.data.started_ms = now_epoch_ms();
        self.prev_session_tx.clear();
        self.save();
    }

    pub fn save(&self) {
        let p = ledger_file_path();
        let tmp = p.with_extension("json.tmp");
        if let Ok(b) = serde_json::to_vec(&self.data) {
            if let Ok(mut f) = std::fs::File::create(&tmp) {
                let _ = f.write_all(&b);
                let _ = std::fs::rename(tmp, p);
            }
        }
    }

    /// 将一帧采样数据累加进账本（纯函数版逻辑 + 状态更新，便于测试）
    pub fn feed_snapshot(&mut self, snap: &UploadSnapshot, now_ms: u64) {
        for item in &snap.items {
            let prev = self.prev_session_tx.insert(item.pid, item.session_tx_bytes);
            // 首次见到该进程时，只在其本身不是刚启动全量历史的前提下忽略历史累计（与 upload_monitor 一致的口径：0 起步）
            let delta = match prev {
                // session_tx_bytes 上游本身就从该 PID 首次被监控时按 0 起算，因此新 PID 首次见到即为真实增量（不会把系统历史流量算进来，也不会漏掉重启后新增流量）
                None => item.session_tx_bytes,
                Some(p) => item.session_tx_bytes.saturating_sub(p),
            };
            if delta == 0 { continue; }

            // 判断该进程当前活跃连接的对端归属：若当前活跃连接全是局域网（或明确无公网连接但有内网连接）则记局域网
            let all_lan = !item.peers.is_empty() && item.peers.iter().all(|p| !p.is_public);
            let public_ips: Vec<String> = item.peers.iter().filter(|p| p.is_public).map(|p| p.ip.clone()).collect();

            let key = if !item.exe_path.is_empty() { format!("path:{}", item.exe_path) } else { format!("name:{}", item.name) };
            let idx = self.data.entries.iter().position(|e| e.key == key);
            let entry = match idx {
                Some(i) => &mut self.data.entries[i],
                None => {
                    self.data.entries.push(LedgerEntry {
                        key, name: item.name.clone(), total_public_bytes: 0, total_lan_bytes: 0,
                        peak_tx_bps: 0.0, destinations: Vec::new(), last_active_ms: now_ms,
                    });
                    self.data.entries.last_mut().unwrap()
                }
            };
            if !item.name.is_empty() { entry.name = item.name.clone(); }
            if all_lan {
                entry.total_lan_bytes = entry.total_lan_bytes.saturating_add(delta);
            } else {
                entry.total_public_bytes = entry.total_public_bytes.saturating_add(delta);
                for ip in &public_ips {
                    if let Some(dst) = entry.destinations.iter_mut().find(|(d, _)| d == ip) {
                        dst.1 = dst.1.saturating_add(delta);
                    } else {
                        entry.destinations.push((ip.clone(), delta));
                    }
                }
            }
            entry.peak_tx_bps = entry.peak_tx_bps.max(item.tx_bps);
            entry.last_active_ms = now_ms;
        }
        // 清理长时间未见且累计很小的噪声项
        self.data.entries.retain(|e| e.total_public_bytes >= 4096 || e.total_lan_bytes >= 4096 || now_ms.saturating_sub(e.last_active_ms) < 60_000);
        // 清理本帧已不在采样列表中的旧 PID（它的增量已累加过；以后若有新进程换 PID 复用同一路径，从它自己新会话增量继续计，不漏不重）
        self.prev_session_tx.retain(|pid, _| snap.items.iter().any(|it| it.pid == *pid));
    }

    pub fn sorted_public_entries(&self) -> Vec<LedgerEntry> {
        let mut v = self.data.entries.clone();
        v.sort_by(|a, b| b.total_public_bytes.cmp(&a.total_public_bytes));
        v
    }

    pub fn total_public_bytes(&self) -> u64 {
        self.data.entries.iter().map(|e| e.total_public_bytes).sum()
    }
}

/// 对公网 IP 做人类可读归属提示（本地内置常识段，不发网络请求，毫秒级返回）
pub fn describe_ip_origin(ip: &str) -> String {
    if ip.starts_with("127.") || ip == "::1" { return "本机回环".into(); }
    if ip.starts_with("192.168.") || ip.starts_with("10.") || ip.starts_with("169.254.") { return "局域网内部".into(); }
    if let Some(rest) = ip.strip_prefix("172.") {
        if let Ok(o2) = rest.split('.').next().unwrap_or("0").parse::<u8>() {
            if (16..=31).contains(&o2) { return "局域网内部".into(); }
        }
    }
    if ip.starts_with("fe80:") || ip.starts_with("fc") || ip.starts_with("fd") { return "局域网 IPv6".into(); }

    // 知名公网基础设施段（常见高频）
    let prefix2 = ip.split('.').take(2).collect::<Vec<_>>().join(".");
    match prefix2.as_str() {
        "104.16" | "104.17" | "104.18" | "104.19" | "104.20" | "104.21" | "104.22" | "104.23" | "104.24" | "104.25" | "104.26" | "104.27" | "104.28" | "104.29" | "104.30" | "104.31" => "Cloudflare CDN".into(),
        "140.82" | "20.205" | "20.27" | "20.200" => "GitHub".into(),
        "142.250" | "172.217" | "142.251" => "Google".into(),
        "157.240" | "31.13" | "69.171" => "Meta / Facebook".into(),
        "91.108" | "149.154" => "Telegram".into(),
        "101.42" | "43.135" | "43.156" | "119.28" | "129.204" => "腾讯云".into(),
        "47.96" | "47.97" | "47.98" | "47.99" | "39.156" | "39.96" => "阿里云".into(),
        "20.0" | "20.1" | "20.2" | "40.76" | "40.77" => "Microsoft Azure".into(),
        _ => "公网 IP".into(),
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_ledger_distinguishes_public_vs_lan_and_survives_pid_reuse() {
        use std::collections::VecDeque;
        let mut tr = UploadLedgerTracker::default();
        tr.reset_today();

        let mk_stat = |pid: i32, name: &str, path: &str, session_tx: u64, is_pub: bool| crate::upload_monitor::UploadProcessStat {
            pid, name: name.into(), exe_path: path.into(), is_running: true, tx_bps: 1024.0, rx_bps: 0.0,
            session_tx_bytes: session_tx, session_rx_bytes: 0, lifetime_tx_bytes: session_tx, peak_tx_bps: 2048.0,
            share_percent: 50.0, last_upload_ago_secs: 0.0, history_tx_bps: VecDeque::new(),
            peers: vec![crate::upload_monitor::UploadPeer { ip: if is_pub { "8.8.8.8".into() } else { "192.168.1.50".into() }, port: 443, scope_label: if is_pub { "公网".into() } else { "局域网".into() }, is_public: is_pub }],
        };

        // 第 1 帧建立基线（不重复计历史量），第 2 帧增加 10MB 公网 + 20MB 局域网
        tr.feed_snapshot(&UploadSnapshot { items: vec![mk_stat(10, "chrome", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", 0, true)], ..Default::default() }, 1000);
        tr.feed_snapshot(&UploadSnapshot { items: vec![mk_stat(10, "chrome", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", 10_000_000, true)], ..Default::default() }, 2000);
        // 局域网互传程序
        tr.feed_snapshot(&UploadSnapshot { items: vec![mk_stat(11, "airdropd", "/usr/libexec/airdropd", 0, false)], ..Default::default() }, 2000);
        tr.feed_snapshot(&UploadSnapshot { items: vec![mk_stat(11, "airdropd", "/usr/libexec/airdropd", 50_000_000, false)], ..Default::default() }, 3000);

        let pub_bytes = tr.total_public_bytes();
        assert_eq!(pub_bytes, 10_000_000, "公网账本只应计公网上传 10MB，不能把局域网 50MB 算进公网！实际 {}", pub_bytes);
        let air = tr.data.entries.iter().find(|e| e.name == "airdropd").unwrap();
        assert_eq!(air.total_public_bytes, 0);
        assert_eq!(air.total_lan_bytes, 50_000_000);

        // 模拟 Chrome 进程退出重启，PID 从 10 变成 999（路径不变）——累计账本应继续累加不断档！
        tr.feed_snapshot(&UploadSnapshot { items: vec![mk_stat(999, "chrome", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", 5_000_000, true)], ..Default::default() }, 4000);
        assert_eq!(tr.total_public_bytes(), 15_000_000, "进程重启换 PID 后同一路径程序的上传账本应合并累计");

        tr.reset_today();
        assert_eq!(tr.total_public_bytes(), 0, "清零后账本应归零");
    }

}
