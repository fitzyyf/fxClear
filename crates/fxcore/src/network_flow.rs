use std::collections::VecDeque;
use std::time::Instant;

use crate::fsutil;

/// 一次采样的网卡原始计数
#[derive(Debug, Clone, Default)]
pub struct NicCounters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

/// 解析 `netstat -ibn` 输出：只取 Network 列为 `<Link...>` 的物理链路层行（避免 IPv4/IPv6 多地址别名重复累加同一接口计数）
pub fn parse_netstat_ibn(text: &str) -> NicCounters {
    let mut rx: u64 = 0;
    let mut tx: u64 = 0;
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let iface = cols[0];
        // 跳过本地回环与未激活的虚拟接口（gif/stf/awdl/llw/utun/bridge 在无流量时为 0，保留 utun 也能反映 VPN 流量，但跳过 lo0 防环回膨胀）
        if iface == "lo0" || iface.starts_with("gif") || iface.starts_with("stf") {
            continue;
        }
        if !cols[2].starts_with("<Link") {
            continue; // 只统计链路层首行，每块网卡只算一次
        }
        let ibytes: u64 = cols[6].parse().unwrap_or(0);
        let obytes: u64 = cols[9].parse().unwrap_or(0);
        rx = rx.saturating_add(ibytes);
        tx = tx.saturating_add(obytes);
    }
    NicCounters { rx_bytes: rx, tx_bytes: tx }
}

#[derive(Debug, Clone)]
pub struct NetRateSnapshot {
    pub rx_bps: f64, // 字节/秒 下行
    pub tx_bps: f64, // 字节/秒 上行
    pub timestamp: f64,
}

pub fn sample_nic_counters() -> Option<NicCounters> {
    let res = fsutil::run_process("/usr/sbin/netstat", &["-ibn"], 5);
    if !res.ok() {
        return None;
    }
    Some(parse_netstat_ibn(&res.stdout))
}

/// 后台持续采样器：每 interval_ms 采样一次网卡字节差算实时网速，通过 channel 持续推送最新速率快照。
/// 支持读取最近 N 秒的吞吐历史序列（供折线图使用）。
pub struct NetworkFlowMonitor {
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub history_rx: VecDeque<f32>, // 最近 60 个采样点的下行速率（MB/s 归一化前存原始 bytes/s）
    pub history_tx: VecDeque<f32>,
    pub last_rx_delta_bytes: u64,
}

impl NetworkFlowMonitor {
    pub fn new() -> Self {
        Self {
            rx_bps: 0.0,
            tx_bps: 0.0,
            history_rx: VecDeque::from(vec![0.0; 60]),
            history_tx: VecDeque::from(vec![0.0; 60]),
            last_rx_delta_bytes: 0,
        }
    }

    pub fn push_sample(&mut self, rx_bps: f64, tx_bps: f64) {
        // 平滑指数移动平均（EMA），避免瞬时突发造成画面闪烁抖动
        let alpha = 0.45;
        self.rx_bps = self.rx_bps * (1.0 - alpha) + rx_bps * alpha;
        self.tx_bps = self.tx_bps * (1.0 - alpha) + tx_bps * alpha;
        self.history_rx.push_back(self.rx_bps as f32);
        self.history_tx.push_back(self.tx_bps as f32);
        while self.history_rx.len() > 60 {
            self.history_rx.pop_front();
        }
        while self.history_tx.len() > 60 {
            self.history_tx.pop_front();
        }
    }
}

pub fn spawn_flow_sampler(tx: std::sync::mpsc::Sender<(f64, f64)>, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    std::thread::spawn(move || {
        let mut prev: Option<(NicCounters, Instant)> = None;
        while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some(cur) = sample_nic_counters() {
                let now = Instant::now();
                if let Some((prev_c, prev_t)) = prev {
                    let dt = now.duration_since(prev_t).as_secs_f64().max(0.05);
                    let rx_rate = (cur.rx_bytes.saturating_sub(prev_c.rx_bytes)) as f64 / dt;
                    let tx_rate = (cur.tx_bytes.saturating_sub(prev_c.tx_bytes)) as f64 / dt;
                    if tx.send((rx_rate, tx_rate)).is_err() {
                        break;
                    }
                }
                prev = Some((cur, now));
            }
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
    });
}

pub fn format_throughput(bps: f64) -> String {
    if bps < 1024.0 {
        format!("{:.0} B/s", bps.max(0.0))
    } else if bps < 1024.0 * 1024.0 {
        format!("{:.1} KB/s", bps / 1024.0)
    } else if bps < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bps / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB/s", bps / (1024.0 * 1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netstat_parser_only_counts_link_rows_once() {
        let s = "Name Mtu Network Address Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll\n\
lo0 16384 <Link#1>  100 0 5000 100 0 5000 0\n\
en0 1500 <Link#6> aa:bb 1000 0 1000000 900 0 500000 0\n\
en0 1500 192.168 192.168.1.5 1000 - 1000000 900 - 500000 -\n\
en0 1500 fe80::1 fe80::1 1000 - 1000000 900 - 500000 -\n";
        let c = parse_netstat_ibn(s);
        assert_eq!(c.rx_bytes, 1_000_000, "只应统计 en0 Link 行一次且跳过 lo0");
        assert_eq!(c.tx_bytes, 500_000);
    }

    #[test]
    fn throughput_formatter_works() {
        assert_eq!(format_throughput(512.0), "512 B/s");
        assert_eq!(format_throughput(2048.0), "2.0 KB/s");
        assert!(format_throughput(5.5 * 1024.0 * 1024.0).contains("MB/s"));
    }
}

/// 解析一行 nettop -J bytes_in,bytes_out 输出（例如 "03:02:11.56 launchd.1   913604   5700" 或名称含空格 "Google Chrome H.1709  2231006  1166340"）
pub fn parse_nettop_row(line: &str) -> Option<(i32, u64, u64)> {
    let l = line.trim_end();
    if l.is_empty() || l.trim_start().starts_with("time") {
        return None;
    }
    // 从右边提取最后两个整数（bytes_in, bytes_out）
    let rev_tokens: Vec<&str> = l.split_whitespace().rev().collect();
    if rev_tokens.len() < 3 {
        return None;
    }
    let out_s = rev_tokens[0];
    let in_s = rev_tokens[1];
    if !in_s.chars().all(|c| c.is_ascii_digit()) || !out_s.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let bytes_out: u64 = out_s.parse().ok()?;
    let bytes_in: u64 = in_s.parse().ok()?;

    // 定位 bytes_in 在行中的起始字节位置（从右向左找）
    let mut end_pos = l.len();
    // 去掉末尾空白
    while end_pos > 0 && l.as_bytes()[end_pos - 1].is_ascii_whitespace() { end_pos -= 1; }
    // 跳过 bytes_out
    while end_pos > 0 && !l.as_bytes()[end_pos - 1].is_ascii_whitespace() { end_pos -= 1; }
    // 跳过中间空白
    while end_pos > 0 && l.as_bytes()[end_pos - 1].is_ascii_whitespace() { end_pos -= 1; }
    // 跳过 bytes_in 字段本身
    while end_pos > 0 && !l.as_bytes()[end_pos - 1].is_ascii_whitespace() { end_pos -= 1; }
    // 去掉 bytes_in 前面的空白，此时 end_pos 前恰好是 name.pid
    let rest = l[..end_pos].trim_end();
    let dot = rest.rfind('.')?;
    let pid_str = &rest[dot + 1..];
    if pid_str.is_empty() || !pid_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let pid: i32 = pid_str.parse().ok()?;
    Some((pid, bytes_in, bytes_out))
}

/// 解析一次完整 nettop 输出为 pid -> (累计 bytes_in, 累计 bytes_out)
pub fn parse_nettop_cumulative(text: &str) -> std::collections::HashMap<i32, (u64, u64)> {
    let mut out = std::collections::HashMap::new();
    for line in text.lines() {
        if let Some((pid, b_in, b_out)) = parse_nettop_row(line) {
            out.entry(pid).and_modify(|e: &mut (u64, u64)| { e.0 = e.0.max(b_in); e.1 = e.1.max(b_out); }).or_insert((b_in, b_out));
        }
    }
    out
}

/// 进程级流量差分采样器：每调用一次运行一次轻量 nettop -n（加 -n 关闭 DNS 反查，约 1 秒返回），计算相邻采样差值得出每秒实时速率
pub struct ProcessRateSampler {
    prev: Option<(std::collections::HashMap<i32, (u64, u64)>, std::time::Instant)>,
}

impl ProcessRateSampler {
    pub fn new() -> Self {
        Self { prev: None }
    }

    pub fn sample_rates(&mut self) -> std::collections::HashMap<i32, (f64, f64)> {
        let res = crate::fsutil::run_process("/usr/bin/nettop", &["-P", "-x", "-n", "-J", "bytes_in,bytes_out", "-l", "1"], 8);
        if !res.ok() && res.stdout.is_empty() {
            return std::collections::HashMap::new();
        }
        let cur = parse_nettop_cumulative(&res.stdout);
        let now = std::time::Instant::now();
        let mut rates = std::collections::HashMap::new();
        if let Some((prev_map, prev_t)) = &self.prev {
            let dt = now.duration_since(*prev_t).as_secs_f64().max(0.2);
            for (pid, (cur_in, cur_out)) in &cur {
                if let Some((old_in, old_out)) = prev_map.get(pid) {
                    let rx = cur_in.saturating_sub(*old_in) as f64 / dt;
                    let tx = cur_out.saturating_sub(*old_out) as f64 / dt;
                    if rx > 0.0 || tx > 0.0 {
                        rates.insert(*pid, (rx, tx));
                    }
                }
            }
        }
        self.prev = Some((cur, now));
        rates
    }
}

#[cfg(test)]
mod nettop_tests {
    use super::*;

    #[test]
    fn nettop_row_parser_handles_spaces_and_dots_in_names() {
        assert_eq!(parse_nettop_row("03:02:11.560092 launchd.1                                                                                                       913604            5700"), Some((1, 913604, 5700)));
        assert_eq!(parse_nettop_row("03:02:11.560106 Google Chrome H.1709                                                                                           2231006         1166340"), Some((1709, 2231006, 1166340)));
        assert_eq!(parse_nettop_row("03:02:11.560104 OrbStack Helper.1095                                                                                                      0               0"), Some((1095, 0, 0)));
        assert_eq!(parse_nettop_row("time                                                                                                                          bytes_in       bytes_out"), None);
        assert_eq!(parse_nettop_row(""), None);
    }
}
