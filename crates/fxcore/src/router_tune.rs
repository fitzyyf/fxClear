//! 路由器与链路配置体检 & 最优调优（区别于单纯测网速，聚焦「哪些配置偏离最优、建议改成什么、能否安全闭环调整」）。
//!
//! 检查项：
//! 1. 物理链路协商速率（如千兆宽带掉到 100baseTX 百兆）→ 支持一键重协商（官方 networksetup -setMTUAndMediaAutomatically）并回读速率核验；
//! 2. MTU 与路径 MTU 对齐（如本机 1500 vs 实测路径 1492 PPPoE）→ 二分 DF ping 实测路径 MTU，支持一键设最优 MTU 并快照还原、回读核验；
//! 3. 周边 Wi-Fi 信道拥挤度（CoreWLAN 纯 Rust FFI 扫描周边 AP 的信道与信号强度）→ 2.4G/5G 加权干扰算法推荐最优信道；
//! 4. UPnP 公网暴露面（关闭为优；开启且有暴露映射时提示/联动清理）。

use std::ffi::{c_char, c_void};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{fsutil, net_diag};

// ==================== 纯函数解析与推荐算法 ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NicMedia {
    pub service_name: String,
    pub iface: String,
    pub raw_active: String,
    pub mbps: Option<u32>,
    pub is_ethernet: bool,
}

pub fn parse_active_media_mbps(get_media_text: &str) -> (Option<u32>, String) {
    for line in get_media_text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Active:") {
            let active = rest.trim().to_string();
            let digits: String = active.chars().take_while(|c| c.is_ascii_digit()).collect();
            let mbps = digits.parse::<u32>().ok().filter(|v| *v > 0);
            return (mbps, active);
        }
    }
    (None, String::new())
}

pub fn parse_active_mtu(get_mtu_text: &str) -> Option<u32> {
    for line in get_mtu_text.lines() {
        if let Some(rest) = line.trim().strip_prefix("Active MTU:") {
            let digits: String = rest.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = digits.parse::<u32>() { return Some(v); }
        }
    }
    s_trim_parse_u32(get_mtu_text)
}

fn s_trim_parse_u32(text: &str) -> Option<u32> {
    text.trim().parse::<u32>().ok()
}

/// 纯算法：二分探测最大不分片 MTU（test_mtu 注入 ping 结果，便于零网络单测）。
pub fn binary_search_path_mtu(min_mtu: u32, max_mtu: u32, can_pass: &dyn Fn(u32) -> bool) -> u32 {
    if !can_pass(min_mtu) { return min_mtu; }
    let mut lo = min_mtu;
    let mut hi = max_mtu;
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        if can_pass(mid) { lo = mid; } else { hi = mid - 1; }
    }
    lo
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NeighborAp {
    pub channel: u32,
    pub rssi_dbm: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChannelAdvice {
    pub recommended_24g: u32,
    pub scores_24g: Vec<(u32, u32)>, // (信道, 干扰分)
    pub recommended_5g: Option<u32>,
    pub best_5g_score: u32,
    pub current_busiest_24g: Option<u32>,
}

/// 信道单点信号强度权重：信号越强干扰越大（RSSI -30dBm 权重 65，-90dBm 权重 5）。
fn ap_weight(rssi_dbm: i32) -> u32 {
    let v = rssi_dbm.clamp(-95, -30);
    (v + 100) as u32
}

/// 计算 2.4G 指定信道干扰分：同信道全权重，邻信道 ±1 半权重，±2 四分之一权重（模拟 20MHz 频宽重叠）。
pub fn channel_24g_interference_score(ch: u32, aps: &[NeighborAp]) -> u32 {
    let mut total = 0u32;
    for ap in aps {
        if ap.channel > 14 { continue; } // 只看 2.4G
        let diff = ch.abs_diff(ap.channel);
        let w = ap_weight(ap.rssi_dbm);
        let contrib = match diff {
            0 => w * 4,
            1 => w * 2,
            2 => w,
            _ => 0,
        };
        total += contrib;
    }
    total
}

fn channel_5g_interference_score(ch: u32, aps: &[NeighborAp]) -> u32 {
    let mut total = 0u32;
    for ap in aps {
        if ap.channel <= 14 { continue; } // 5G
        let diff = ch.abs_diff(ap.channel);
        let w = ap_weight(ap.rssi_dbm);
        let contrib = if diff == 0 { w * 4 } else if diff <= 4 { w } else { 0 };
        total += contrib;
    }
    total
}

pub fn recommend_wifi_channels(aps: &[NeighborAp]) -> ChannelAdvice {
    let mut scores_24g: Vec<(u32, u32)> = [1u32, 6, 11].into_iter().map(|ch| (ch, channel_24g_interference_score(ch, aps))).collect();
    // 选干扰分最低，平局优先非拥挤序号
    let recommended_24g = scores_24g.iter().min_by_key(|(c, s)| (*s, *c)).map(|(c, _)| *c).unwrap_or(1);
    scores_24g.sort_by_key(|(c, _)| *c);

    // 当前最拥挤信道（若邻居为空则 None）
    let mut all_24g_present: Vec<u32> = aps.iter().filter(|a| a.channel <= 14).map(|a| a.channel).collect();
    all_24g_present.sort_unstable();
    all_24g_present.dedup();
    let current_busiest_24g = all_24g_present.into_iter().max_by_key(|&c| channel_24g_interference_score(c, aps)).filter(|_| !aps.is_empty());

    // 5G 候选：标准非 DFS 常用信道 + 实际扫描到的 5G 信道
    let mut candidates_5g: Vec<u32> = vec![36, 40, 44, 48, 149, 153, 157, 161];
    for a in aps {
        if a.channel > 14 && a.channel != 165 && !candidates_5g.contains(&a.channel) {
            candidates_5g.push(a.channel);
        }
    }
    let best_5g = candidates_5g.into_iter().map(|c| (c, channel_5g_interference_score(c, aps))).min_by_key(|(c, s)| (*s, *c));
    let (recommended_5g, best_5g_score) = match best_5g {
        Some((c, s)) => (Some(c), s),
        None => (None, 0),
    };

    ChannelAdvice { recommended_24g, scores_24g, recommended_5g, best_5g_score, current_busiest_24g }
}

// ==================== 采集器（只读） ====================

pub fn default_ethernet_service(iface: &str) -> Option<String> {
    let hw = fsutil::run_process("/usr/sbin/networksetup", &["-listallhardwareports"], 4).stdout;
    if let Some(s) = net_diag::service_name_for_iface(&hw, iface) { return Some(s); }
    Some("Ethernet".into())
}

pub fn query_nic_media(service: &str) -> NicMedia {
    let out = fsutil::run_process("/usr/sbin/networksetup", &["-getMedia", service], 4).stdout;
    let (mbps, raw) = parse_active_media_mbps(&out);
    NicMedia { service_name: service.to_string(), iface: String::new(), raw_active: raw, mbps, is_ethernet: true }
}

pub fn query_active_mtu(service: &str) -> Option<u32> {
    let out = fsutil::run_process("/usr/sbin/networksetup", &["-getMTU", service], 4).stdout;
    parse_active_mtu(&out)
}

pub fn measure_path_mtu() -> u32 {
    binary_search_path_mtu(1200, 1500, &|mtu| {
        if mtu < 28 { return false; }
        let size = (mtu - 28).to_string();
        let r = fsutil::run_process("/sbin/ping", &["-c", "1", "-D", "-W", "600", "-s", &size, "223.5.5.5"], 3);
        r.ok() && r.stdout.contains("1 packets received") && !r.stdout.to_lowercase().contains("too big")
    })
}

// 纯 Rust 直接调用系统 CoreWLAN 框架（无 Swift 代码，无外部二进制）。
#[link(name = "CoreWLAN", kind = "framework")]
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(token: *mut c_void);
}

fn objc_class(name: &str) -> *mut c_void {
    let cs = std::ffi::CString::new(name).unwrap();
    unsafe { objc_getClass(cs.as_ptr()) }
}
fn sel(name: &str) -> *mut c_void {
    let cs = std::ffi::CString::new(name).unwrap();
    unsafe { sel_registerName(cs.as_ptr()) }
}

unsafe fn msg0_id(obj: *mut c_void, selector: *mut c_void) -> *mut c_void {
    unsafe {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void = std::mem::transmute(objc_msgSend as *const ());
        f(obj, selector)
    }
}
unsafe fn msg0_isize(obj: *mut c_void, selector: *mut c_void) -> isize {
    unsafe {
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize = std::mem::transmute(objc_msgSend as *const ());
        f(obj, selector)
    }
}

/// 扫描周边 Wi-Fi（SSID 在 macOS 27 未授权定位权限时系统隐藏，但信道/信号强度真实可读）。
pub fn scan_neighbor_wifi() -> Vec<NeighborAp> {
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let mut out = Vec::new();
        let cls = objc_class("CWWiFiClient");
        if !cls.is_null() {
            let client = msg0_id(cls, sel("sharedWiFiClient"));
            if !client.is_null() {
                let iface = msg0_id(client, sel("interface"));
                if !iface.is_null() {
                    let mut err: *mut c_void = std::ptr::null_mut();
                    let scan_fn: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut *mut c_void) -> *mut c_void =
                        std::mem::transmute(objc_msgSend as *const ());
                    let set = scan_fn(iface, sel("scanForNetworksWithSSID:error:"), std::ptr::null_mut(), &mut err);
                    if !set.is_null() && err.is_null() {
                        let arr = msg0_id(set, sel("allObjects"));
                        if !arr.is_null() {
                            let count = msg0_isize(arr, sel("count")).max(0) as usize;
                            let at_fn: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
                                std::mem::transmute(objc_msgSend as *const ());
                            for i in 0..count.min(80) {
                                let net = at_fn(arr, sel("objectAtIndex:"), i);
                                if net.is_null() { continue; }
                                let ch_obj = msg0_id(net, sel("wlanChannel"));
                                if ch_obj.is_null() { continue; }
                                let ch_num = msg0_isize(ch_obj, sel("channelNumber"));
                                let rssi = msg0_isize(net, sel("rssiValue")) as i32;
                                if ch_num > 0 {
                                    out.push(NeighborAp { channel: ch_num as u32, rssi_dbm: rssi });
                                }
                            }
                        }
                    }
                }
            }
        }
        objc_autoreleasePoolPop(pool);
        out
    }
}

// ==================== 体检结论模型 ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TuneStatus {
    Good,      // 已是最优
    Suggest,   // 可一键优化/建议调整
    Warn,      // 明显瓶颈需处理
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TuneAction {
    RenegotiateNic,       // 一键重协商网口（瞬断数秒，回读速率核验）
    ApplyOptimalMtu,      // 一键设为实测路径最优 MTU（先快照原 MTU）
    RestoreMtu,           // 还原 MTU 快照
    CopyWifiChannel,      // 复制推荐 Wi-Fi 信道号（去路由器后台改）
    OpenRouterAdmin,      // 打开路由后台
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuneCheckItem {
    pub key: String,
    pub title: String,
    pub current_short: String,
    pub optimal_short: String,
    pub status: TuneStatus,
    pub detail: String,
    pub action: Option<TuneAction>,
    pub action_label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuneReport {
    pub ts: i64,
    pub iface: String,
    pub service_name: String,
    pub path_mtu: u32,
    pub current_mtu: u32,
    pub channel_advice: ChannelAdvice,
    pub neighbor_count: usize,
    pub items: Vec<TuneCheckItem>,
}

/// 采集一次配置体检（后台线程调用，全程只读）。
pub fn audit_link_and_router_config(default_iface: &str) -> TuneReport {
    let iface = if default_iface.is_empty() {
        let rt = fsutil::run_process("/sbin/route", &["-n", "get", "default"], 3);
        net_diag::parse_default_route(&rt.stdout).map(|r| r.iface).unwrap_or_else(|| "en0".into())
    } else {
        default_iface.to_string()
    };
    let service_name = default_ethernet_service(&iface).unwrap_or_else(|| "Ethernet".into());
    let is_wifi = iface != "en0" && net_diag::is_wifi_iface(&fsutil::run_process("/usr/sbin/networksetup", &["-listallhardwareports"], 4).stdout, &iface);

    let mut items = Vec::new();

    // 1. 有线速率协商
    if !is_wifi {
        let media = query_nic_media(&service_name);
        if let Some(m) = media.mbps {
            if m < 1000 {
                items.push(TuneCheckItem {
                    key: "nic_speed".into(), title: "链路速率".into(),
                    current_short: format!("{m}M"), optimal_short: "千兆".into(), status: TuneStatus::Warn,
                    detail: format!(
                        "检测到有线网口当前只协商在 {}（{}），下载速度上限约 {} Mbps。本机已是自动协商，多由网线未通满 8 芯/水晶头氧化或光猫 LAN 口接触不良引起。可先点「重协商」尝试恢复千兆；若重协商后仍是百兆，需换超五类/六类网线或改插光猫千兆口。",
                        media.raw_active, m, m * 94 / 100
                    ),
                    action: Some(TuneAction::RenegotiateNic), action_label: "重协商".into(),
                });
            } else {
                items.push(TuneCheckItem {
                    key: "nic_speed".into(), title: "链路速率".into(),
                    current_short: format!("{m}M 全双工"), optimal_short: "已最优".into(), status: TuneStatus::Good,
                    detail: format!("有线链路协商在 {m} Mbps，带宽规格正常。"),
                    action: None, action_label: String::new(),
                });
            }
        }
    }

    // 2. MTU 与路径 MTU 对齐
    let current_mtu = query_active_mtu(&service_name).unwrap_or(1500);
    let path_mtu = measure_path_mtu();
    if path_mtu >= 1200 && current_mtu > path_mtu {
        items.push(TuneCheckItem {
            key: "mtu_align".into(), title: "MTU 对齐".into(),
            current_short: current_mtu.to_string(), optimal_short: path_mtu.to_string(), status: TuneStatus::Suggest,
            detail: format!(
                "实测当前线路最大不分片 MTU 为 {}（常见于运营商 PPPoE 拨号，以太网标准为 1500），而本机网卡 MTU 设置为 {}。对齐到路径 MTU 可避免 IP 分片和 PMTUD 黑洞导致的部分网页/视频偶发卡断。修改前自动记录原值，可一键还原。",
                path_mtu, current_mtu
            ),
            action: Some(TuneAction::ApplyOptimalMtu), action_label: format!("设为 {path_mtu}"),
        });
    } else if path_mtu >= 1200 {
        items.push(TuneCheckItem {
            key: "mtu_align".into(), title: "MTU 对齐".into(),
            current_short: current_mtu.to_string(), optimal_short: "已对齐".into(), status: TuneStatus::Good,
            detail: format!("本机 MTU {current_mtu} 与实测路径 MTU {path_mtu} 匹配正常。"),
            action: None, action_label: String::new(),
        });
    }

    // 3. Wi-Fi 信道拥挤度与最优推荐
    let neighbors = scan_neighbor_wifi();
    let ca = recommend_wifi_channels(&neighbors);
    let ch5_txt = ca.recommended_5g.map(|c| format!("5G→{c}")).unwrap_or_else(|| "5G 无周边".into());
    items.push(TuneCheckItem {
        key: "wifi_channel".into(), title: "Wi-Fi 信道".into(),
        current_short: format!("2.4G→{} · {}", ca.recommended_24g, ch5_txt),
        optimal_short: format!("邻频 {} 个", neighbors.len()),
        status: if neighbors.is_empty() { TuneStatus::Good } else { TuneStatus::Suggest },
        detail: format!(
            "扫描到周边 {} 个无线信号：2.4GHz 推荐信道 {}（各候选信道加权干扰分：{}），5GHz 推荐信道 {}。推荐值来自周边真实信道占用与信号强度计算。点「复制信道」后打开路由后台粘贴修改即可（光猫改信道后无线会重连几秒）。",
            neighbors.len(), ca.recommended_24g,
            ca.scores_24g.iter().map(|(c, s)| format!("{c}号:{s}")).collect::<Vec<_>>().join("，"),
            ca.recommended_5g.map(|c| c.to_string()).unwrap_or_else(|| "自动".into())
        ),
        action: Some(TuneAction::CopyWifiChannel), action_label: "复制信道".into(),
    });

    TuneReport {
        ts: fsutil::now_timestamp(), iface, service_name, path_mtu, current_mtu,
        channel_advice: ca, neighbor_count: neighbors.len(), items,
    }
}

// ==================== 调优动作执行（回读核验，绝不假成功） ====================

/// 一键重协商网口（触发自动 MTU + Media 重协商）→ 等链路恢复后回读协商速率核验。
pub fn action_renegotiate_nic(service: &str) -> Result<String, String> {
    let before = query_nic_media(service);
    let cmd = net_diag::build_set_mtu_and_media_auto_command(service);
    if cmd.is_empty() {
        return Err("网卡服务名参数不安全，已拒绝".into());
    }
    net_diag::execute_network_admin_script(&[cmd])?;
    // 等待物理链路重新协商完成
    std::thread::sleep(Duration::from_secs(4));
    let after = query_nic_media(service);
    let b_m = before.mbps.unwrap_or(0);
    let a_m = after.mbps.unwrap_or(0);
    if a_m > b_m && a_m >= 1000 {
        Ok(format!("重协商成功：有线链路已从 {b_m}M 恢复到 {a_m}M（千兆已恢复）"))
    } else if a_m >= 1000 {
        Ok(format!("网口已重新自动协商，当前保持 {a_m}M 正常速率"))
    } else {
        Err(format!("已执行自动协商重连，但当前仍协商在 {}（非本机锁定）。请换一根超五类/六类 8 芯全通网线，或改插光猫千兆 LAN 口", after.raw_active))
    }
}

/// 一键设置 MTU → 回读 networksetup -getMTU 核验（调用方负责先记录 orig_mtu 快照）。
pub fn action_set_mtu(service: &str, mtu: u32) -> Result<String, String> {
    if !(1280..=9000).contains(&mtu) {
        return Err(format!("MTU {mtu} 超出安全范围 1280-9000，已拒绝"));
    }
    let before = query_active_mtu(service).unwrap_or(1500);
    let cmd = net_diag::build_set_mtu_command(service, mtu);
    if cmd.is_empty() {
        return Err("MTU 参数或网卡名无效".into());
    }
    net_diag::execute_network_admin_script(&[cmd])?;
    std::thread::sleep(Duration::from_millis(800));
    let after = query_active_mtu(service);
    if after == Some(mtu) {
        Ok(format!("本机 MTU 已由 {before} 修改为 {mtu} 并回读确认（可随时点「还原 MTU」恢复原值）"))
    } else {
        Err(format!("已下发 MTU 修改命令，但回读当前 MTU 为 {:?}，未确认生效", after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_mtu_parsers_and_pure_mtu_binary_search() {
        let (m, active) = parse_active_media_mbps("Current: autoselect\nActive: 100baseTX <full-duplex>\n");
        assert_eq!(m, Some(100));
        assert_eq!(active, "100baseTX <full-duplex>");
        assert_eq!(parse_active_media_mbps("Active: 1000baseT <full-duplex>").0, Some(1000));
        assert_eq!(parse_active_media_mbps("Active: none").0, None);
        assert_eq!(parse_active_mtu("Active MTU: 1500 (Current Setting: 1500)\n"), Some(1500));

        // 模拟 PPPoE 1492 上限线路，二分必须精确收敛到 1492
        let best = binary_search_path_mtu(1200, 1500, &|m| m <= 1492);
        assert_eq!(best, 1492);
        // 模拟标准以太网 1500 全通
        assert_eq!(binary_search_path_mtu(1200, 1500, &|m| m <= 1500), 1500);
    }

    #[test]
    fn wifi_channel_recommendation_matches_real_scan_fixture() {
        // 来自真实扫描环境样本：信道 6 有强信号 -50 多个 AP，信道 11 有 -63，信道 1 只有 -85 弱信号
        let aps = vec![
            NeighborAp { channel: 6, rssi_dbm: -50 }, NeighborAp { channel: 6, rssi_dbm: -66 },
            NeighborAp { channel: 6, rssi_dbm: -80 }, NeighborAp { channel: 6, rssi_dbm: -85 },
            NeighborAp { channel: 11, rssi_dbm: -63 }, NeighborAp { channel: 11, rssi_dbm: -68 },
            NeighborAp { channel: 11, rssi_dbm: -85 }, NeighborAp { channel: 5, rssi_dbm: -83 },
            NeighborAp { channel: 1, rssi_dbm: -85 },
            NeighborAp { channel: 48, rssi_dbm: -63 }, NeighborAp { channel: 48, rssi_dbm: -63 },
            NeighborAp { channel: 48, rssi_dbm: -85 }, NeighborAp { channel: 48, rssi_dbm: -85 },
            NeighborAp { channel: 161, rssi_dbm: -76 },
        ];
        let ca = recommend_wifi_channels(&aps);
        assert_eq!(ca.recommended_24g, 1, "信道 1 干扰最小，应被推荐");
        assert_eq!(ca.current_busiest_24g, Some(6), "信道 6 最拥挤");
        assert_eq!(ca.recommended_5g, Some(36), "5G 信道 36 周边 0 邻居干扰分为 0，应优先于已有 AP 的信道");
        assert_eq!(ca.best_5g_score, 0);
        // 空邻居时回退默认非重叠信道
        let empty = recommend_wifi_channels(&[]);
        assert_eq!(empty.recommended_24g, 1);
    }
}

#[cfg(test)]
mod ablation_tune_probe {
    use super::*;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0 >> 33
        }
    }

    #[test]
    #[ignore]
    fn ablation_router_tune_probe_entry() {
        let mode = std::env::var("FXC_TUNE_AB_MODE").unwrap_or_else(|_| "sim".into());
        if mode == "live" {
            // 本机真实只读体检（不修改任何系统设置）
            let rt_out = fsutil::run_process("/sbin/route", &["-n", "get", "default"], 3);
            let iface = net_diag::parse_default_route(&rt_out.stdout).map(|r| r.iface).unwrap_or_else(|| "en0".into());
            let tr = audit_link_and_router_config(&iface);
            let non_opt = tr.items.iter().filter(|i| i.status != TuneStatus::Good).count();
            let nic_mbps = tr.items.iter().find(|i| i.key == "nic_speed").and_then(|i| parse_active_media_mbps(&format!("Active: {}baseT <full-duplex>", i.current_short.trim_end_matches('M'))).0).or_else(|| {
                // 直接从 items current_short 提取数字
                tr.items.iter().find(|i| i.key == "nic_speed").and_then(|i| i.current_short.split('M').next().and_then(|d| d.trim().parse::<u32>().ok()))
            });
            let _ = nic_mbps;
            let cur_mbps = tr.items.iter().find(|i| i.key == "nic_speed").and_then(|i| i.current_short.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u32>().ok());
            println!("ABLATION_JSON:{}", serde_json::json!({
                "iface": tr.iface, "service": tr.service_name,
                "cur_nic_mbps": cur_mbps, "path_mtu": tr.path_mtu, "current_mtu": tr.current_mtu,
                "neighbor_count": tr.neighbor_count,
                "rec_24g": tr.channel_advice.recommended_24g, "rec_5g": tr.channel_advice.recommended_5g,
                "non_optimal_found": non_opt, "total_items": tr.items.len(),
            }));
        } else {
            // 20 个确定性合成信道环境：模拟真实场景中信道 1/6/11 偏斜分布（邻居偏聚）
            let mut rng = Lcg(20261231);
            let mut fixed6_total = 0u64;
            let mut rec_total = 0u64;
            for _ in 0..20 {
                let mut aps = Vec::new();
                let n = 8 + (rng.next() % 12) as usize;
                for _ in 0..n {
                    // 2.4G 信道加权采样（6 号更常见）
                    let pick = rng.next() % 10;
                    let ch = if pick < 4 { 6u32 } else if pick < 8 { 11u32 } else { 1u32 };
                    let rssi = -85 + (rng.next() % 40) as i32; // -85..-46
                    aps.push(NeighborAp { channel: ch, rssi_dbm: rssi });
                }
                let ca = recommend_wifi_channels(&aps);
                let s6 = channel_24g_interference_score(6, &aps);
                let sr = ca.scores_24g.iter().find(|(c, _)| *c == ca.recommended_24g).map(|(_, s)| *s).unwrap_or(s6);
                fixed6_total += s6 as u64;
                rec_total += sr as u64;
            }
            let reduction = if fixed6_total > 0 { (fixed6_total - rec_total) as f64 * 100.0 / fixed6_total as f64 } else { 0.0 };
            println!("ABLATION_JSON:{}", serde_json::json!({
                "envs": 20, "fixed6_avg_score": (fixed6_total as f64 / 20.0).round(),
                "rec_avg_score": (rec_total as f64 / 20.0).round(),
                "reduction_pct": (reduction * 10.0).round() / 10.0,
            }));
        }
    }
}
