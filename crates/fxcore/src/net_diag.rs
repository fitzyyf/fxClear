//! 网络检测与路由器只读诊断（整合进现有「端口与网络」页与管家首页建议，不新增 Tab）。
//!
//! 设计原则：
//! - 诊断输出统一为「一个大白话主结论 + 证据列表 + 可选闭环干预动作」，无动作的状态只作证据行展示；
//! - 所有探针均有硬超时且可取消；外部命令统一走 `fsutil::run_process`（内置 process_group(0) 超时杀组）；
//! - 修改系统代理/DNS 前必须先抓快照（原配置落盘），执行后复测效果，支持一键还原；
//! - 绝不改路由器配置、不登录路由器后台、不猜口令；UPnP 只做只读查询（WAN IP 与端口映射表）。

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::safety::shell_quote;

const NETWORKSETUP: &str = "/usr/sbin/networksetup";

// ==================== 纯函数解析器 ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteInfo {
    pub gateway: String,
    pub iface: String,
}

pub fn parse_default_route(text: &str) -> Option<RouteInfo> {
    let mut gateway = String::new();
    let mut iface = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("gateway:") {
            gateway = v.trim().to_string();
        } else if let Some(v) = t.strip_prefix("interface:") {
            iface = v.trim().to_string();
        }
    }
    if gateway.parse::<IpAddr>().is_err() || iface.is_empty() {
        return None;
    }
    Some(RouteInfo { gateway, iface })
}

/// 解析 `networksetup -listallhardwareports`：返回 (服务名, 设备名, 是否 Wi-Fi)。
pub fn parse_hardware_ports(text: &str) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let mut cur_name: Option<String> = None;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Hardware Port:") {
            cur_name = Some(rest.trim().to_string());
        } else if let Some(dev) = t.strip_prefix("Device:") {
            if let Some(name) = cur_name.take() {
                let is_wifi = name.eq_ignore_ascii_case("wi-fi") || name.to_lowercase().contains("airport");
                out.push((name, dev.trim().to_string(), is_wifi));
            }
        }
    }
    out
}

pub fn service_name_for_iface(hw_text: &str, iface: &str) -> Option<String> {
    parse_hardware_ports(hw_text).into_iter().find(|(_, dev, _)| dev == iface).map(|(n, _, _)| n)
}

pub fn is_wifi_iface(hw_text: &str, iface: &str) -> bool {
    parse_hardware_ports(hw_text).into_iter().any(|(_, dev, w)| dev == iface && w)
}

/// 解析 `/sbin/ping` 统计输出：(丢包率 0~100, 平均 RTT ms)。
pub fn parse_ping_output(text: &str) -> Option<(f32, Option<f64>)> {
    let mut loss_pct = None;
    for line in text.lines() {
        if line.contains("packet loss") || line.contains("packets received") {
            if let Some(idx) = line.find('%') {
                let before = &line[..idx];
                if let Some(last_sp) = before.rfind(' ') {
                    if let Ok(p) = before[last_sp + 1..].trim().parse::<f32>() {
                        loss_pct = Some(p);
                    }
                }
            }
        }
    }
    let loss = loss_pct?;
    let mut avg_rtt = None;
    if let Some(eq) = text.find("round-trip") {
        let tail = &text[eq..];
        if let Some(eq2) = tail.find('=') {
            let nums = &tail[eq2 + 1..];
            let first = nums.trim().split('/').next().unwrap_or("");
            // min/avg/max 取中间 avg；若只有一段则取该值
            let parts: Vec<&str> = nums.trim().split_whitespace().next().unwrap_or(first).split('/').collect();
            let pick = if parts.len() >= 2 { parts[1] } else { parts[0] };
            avg_rtt = pick.trim().parse::<f64>().ok();
        }
    }
    Some((loss, avg_rtt))
}

/// 解析 networksetup -getwebproxy 类输出。
pub fn parse_networksetup_proxy(text: &str) -> ProxySideSnapshot {
    let mut enabled = false;
    let mut server = String::new();
    let mut port = 0u16;
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("Enabled:") {
            enabled = v.trim().eq_ignore_ascii_case("yes");
        } else if let Some(v) = t.strip_prefix("Server:") {
            server = v.trim().to_string();
        } else if let Some(v) = t.strip_prefix("Port:") {
            port = v.trim().parse::<u16>().unwrap_or(0);
        }
    }
    ProxySideSnapshot { enabled, server, port }
}

pub fn parse_networksetup_pac(text: &str) -> PacSnapshot {
    let mut enabled = false;
    let mut url = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("URL:") {
            url = v.trim().to_string();
        } else if let Some(v) = t.strip_prefix("Enabled:") {
            enabled = v.trim().eq_ignore_ascii_case("yes");
        }
    }
    if url == "(null)" || url == "-" { url.clear(); }
    PacSnapshot { enabled, url }
}

pub fn parse_networksetup_dns(text: &str) -> Vec<String> {
    if text.contains("There aren't any DNS Servers") {
        return Vec::new();
    }
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .filter_map(|l| l.parse::<IpAddr>().ok().map(|ip| ip.to_string()))
        .collect()
}

/// 解析 networksetup -listallnetworkservices（过滤说明行与 * 禁用前缀）。
pub fn parse_network_services(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with("An asterisk"))
        .map(|l| l.strip_prefix('*').unwrap_or(l).trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 解析 `system_profiler SPAirPortDataType`：只读取当前已连接网络段落，未连接时绝不把周边/历史网络当当前信号。
pub fn parse_airport_connected(text: &str) -> Option<WifiSignal> {
    let marker_idx = text.find("Current Network Information:")?;
    let tail = &text[marker_idx + "Current Network Information:".len()..];
    // 段落结束于下一个顶级/同级标题（缩进 <= 6 且以冒号结尾的非当前 SSID 行）；保守只扫到 "Other Local Wi-Fi" 或 "awdl0" 等已知小节
    let cut_keys = ["Other Local Wi-Fi Networks:", "Local Wi-Fi Networks:", "awdl", "Status:"];
    let mut section = tail;
    for k in cut_keys {
        if let Some(pos) = tail.find(k) {
            section = &tail[..pos];
        }
    }
    // 若状态为 Not Associated 则没有有效连接信号（状态行可能在标题上一行或段内）
    let pre_win = &text[marker_idx.saturating_sub(150)..marker_idx];
    if section.contains("Status: Not Associated") || pre_win.contains("Status: Not Associated") {
        return None;
    }
    let mut phy = String::new();
    let mut channel = String::new();
    let mut rssi = None;
    let mut noise = None;
    for line in section.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("PHY Mode:") {
            phy = v.trim().to_string();
        } else if let Some(v) = t.strip_prefix("Channel:") {
            channel = v.trim().to_string();
        } else if let Some(v) = t.strip_prefix("Signal / Noise:") {
            let parts: Vec<&str> = v.split('/').collect();
            if parts.len() >= 2 {
                rssi = parts[0].trim().split_whitespace().next().and_then(|s| s.parse::<i32>().ok());
                noise = parts[1].trim().split_whitespace().next().and_then(|s| s.parse::<i32>().ok());
            }
        }
    }
    let (r, n) = (rssi?, noise?);
    Some(WifiSignal { phy_mode: phy, channel, rssi_dbm: r, noise_dbm: n, snr_db: r - n })
}

// ==================== 数据模型 ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WifiSignal {
    pub phy_mode: String,
    pub channel: String,
    pub rssi_dbm: i32,
    pub noise_dbm: i32,
    pub snr_db: i32,
}

impl WifiSignal {
    pub fn plain_label(&self) -> String {
        let quality = if self.snr_db >= 30 { "信号很好" } else if self.snr_db >= 20 { "信号尚可" } else { "信号偏弱/干扰大" };
        format!("{}（信噪比 {} dB，{quality}，信道 {}）", self.phy_mode, self.snr_db, self.channel)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxySideSnapshot {
    pub enabled: bool,
    pub server: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PacSnapshot {
    pub enabled: bool,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServiceNetSnapshot {
    pub service: String,
    pub http: ProxySideSnapshot,
    pub https: ProxySideSnapshot,
    pub socks: ProxySideSnapshot,
    pub pac: PacSnapshot,
    pub dns_servers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetFixSnapshotRecord {
    pub id: String,
    pub ts: i64,
    pub kind: String, // proxy | dns | dhcp
    pub service: String,
    pub iface: String,
    pub before: ServiceNetSnapshot,
    pub summary: String,
}


#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterProfile {
    pub gateway: String,
    pub mac: Option<String>,
    pub vendor_label: String,
    pub admin_reachable: bool,
    pub upnp_summary: String,
    pub dns_note: String,
    /// CGNAT / 双重 NAT / 公网直连结论标题
    pub topology_title: String,
    pub topology_detail: String,
    pub topology_advice: String,
    pub is_cgnat_or_doublenat: bool,
}

/// 解析 `arp -n <gw>` 里的 MAC 地址。
fn normalize_mac_token(tok: &str) -> Option<String> {
    let parts: Vec<&str> = tok.trim_matches(|c: char| c == '(' || c == ')' || c == ',').split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.is_empty() || p.len() > 2) {
        return None;
    }
    let mut norm = Vec::new();
    for p in parts {
        let b = u8::from_str_radix(p, 16).ok()?;
        norm.push(format!("{b:02X}"));
    }
    let joined = norm.join(":");
    if joined == "00:00:00:00:00:00" || joined == "FF:FF:FF:FF:FF:FF" { return None; }
    Some(joined)
}

pub fn parse_arp_mac(text: &str) -> Option<String> {
    for line in text.lines() {
        for tok in line.split_whitespace() {
            if tok.matches(':').count() == 5 {
                if let Some(m) = normalize_mac_token(tok) { return Some(m); }
            }
        }
    }
    None
}

pub fn parse_arp_mac_for(text: &str, ip: &str) -> Option<String> {
    let needle = format!("({ip})");
    for line in text.lines() {
        if line.contains(&needle) {
            if let Some(m) = parse_arp_mac(line) { return Some(m); }
        }
    }
    parse_arp_mac(text)
}

/// 综合 OUI 与路由后台首页文本识别厂商/设备类型（纯函数，绝不猜测未知型号）。
pub fn identify_router_vendor(mac: Option<&str>, html: &str) -> String {
    let h = html.to_lowercase();
    // 页面特征优先（华为光猫特征：Cuscss/login.css、RndSecurityFormat.js、HS8 等）
    if h.contains("cuscss/") || h.contains("rndsecurityformat") || h.contains("huawei") {
        return "华为光猫 / 网关".into();
    }
    if h.contains("zte") || h.contains("zxic") {
        return "中兴光猫 / 网关".into();
    }
    if h.contains("tp-link") || h.contains("tplogin") {
        return "TP-Link 路由器".into();
    }
    if h.contains("miwifi") || h.contains("xiaomi") {
        return "小米路由器".into();
    }
    if h.contains("asusrouter") || h.contains("asuswrt") {
        return "华硕路由器".into();
    }
    if let Some(m) = mac {
        let prefix = m.get(..8).unwrap_or(m).to_uppercase();
        if matches!(prefix.as_str(), "5C:C0:A0" | "00:1E:10" | "20:08:ED" | "C8:D1:5E") {
            return "华为设备网关".into();
        }
        if matches!(prefix.as_str(), "50:D4:F7" | "D0:15:53" | "2C:F8:A2") {
            return "中兴设备网关".into();
        }
    }
    "宽带网关（路由器/光猫一体）".into()
}

/// 解析 `scutil --dns` 的首个 IPv4 DNS 服务器地址。
pub fn parse_scutil_first_dns(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("nameserver[") {
            if let Some(v) = t.split_once(':').map(|(_, r)| r.trim()) {
                if let Ok(IpAddr::V4(_)) = v.parse::<IpAddr>() {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// 纯函数：解析 traceroute 前几跳 IP，用「第 2 跳地址性质」判定 CGNAT 或双重 NAT（完全不依赖 UPnP）。
pub fn analyze_traceroute_hops(text: &str, gateway: &str) -> (Option<String>, Option<String>) {
    // 返回 (hop1_ip, hop2_ip)
    let mut hop1 = None;
    let mut hop2 = None;
    for line in text.lines() {
        let t = line.trim();
        let Some((idx_str, rest)) = t.split_once(char::is_whitespace) else { continue };
        let Ok(hop_no) = idx_str.parse::<u32>() else { continue };
        let token = rest.split_whitespace().next().unwrap_or("");
        if token == "*" { continue; }
        if hop_no == 1 {
            hop1 = Some(token.to_string());
        } else if hop_no == 2 {
            hop2 = Some(token.to_string());
        }
    }
    let _ = gateway;
    (hop1, hop2)
}

pub fn classify_broadband_topology(gateway: &str, hop2: Option<&str>, public_ip: Option<&str>, upnp_wan_ip: Option<&str>) -> (String, String, String, bool) {
    // 1. traceroute 第 2 跳为 CGNAT 段（100.64.0.0/10）——最权威的运营商大内网证据
    if let Some(h2) = hop2 {
        if is_cgnat_ip(h2) {
            return (
                "运营商大内网（CGNAT 双层内网）".into(),
                format!("实测路由路径：第 1 跳 {}（你家网关）→ 第 2 跳 {h2}（运营商内网地址）→ 公网出口 IP {}", gateway, public_ip.unwrap_or("未知")),
                "对你的影响：日常刷网页、看视频、办公完全正常；但玩游戏联机 NAT 类型偏严、外部网络无法直接连入家里 NAS/摄像头。若需要独立公网 IP，可打运营商客服申请（移动 10086）。".into(),
                true,
            );
        }
        if is_private_v4(h2) {
            return (
                "存在双重 NAT（光猫 + 路由器两层内网转发）".into(),
                format!("第 1 跳 {} 后，第 2 跳仍是内网地址 {h2}（上层光猫也在做拨号 NAT）。", gateway),
                "普通上网无感；若游戏 NAT 严格或远程直连家里设备困难，可联系宽带装维把上层光猫改为「桥接模式」，只由你的主路由器拨号。".into(),
                true,
            );
        }
        return (
            "公网直连路由（无内层 NAT）".into(),
            format!("第 1 跳 {}（网关）后第 2 跳直达公网地址 {h2}，链路无内层 NAT 中转。", gateway),
            "网络拓扑结构理想，无运营商大内网双重转发问题。".into(),
            false,
        );
    }

    // 2. traceroute 未拿到第 2 跳时回退 UPnP WAN IP / 公网 IP 判断
    if let Some(p) = public_ip {
        if is_cgnat_ip(p) {
            return ("运营商大内网（公网出口为 CGNAT 地址）".into(), format!("公网出口 IP 为 {p}（100.64.x.x 段）。"), "日常上网无碍；外网直连或游戏 NAT 需求可联系运营商申请公网 IP。".into(), true);
        }
    }
    if let Some(wan) = upnp_wan_ip {
        if is_private_v4(wan) {
            return ("路由器 WAN 为内网地址（可能双重 NAT）".into(), format!("UPnP 读取路由器 WAN IP 为 {wan}。"), "若游戏 NAT 或外网直连受限，检查光猫是否改为桥接。".into(), true);
        }
    }
    ("未完全探测到运营商接入段".into(), "第 2 跳 traceroute 节点未响应 ICMP（部分运营商路由器禁 ping  hop2），其余链路指标正常。".into(), "普通上网不受影响。".into(), false)
}

pub fn probe_router_profile(gateway: &str, public_ip: Option<&str>, upnp_wan_ip: Option<&str>, upnp_ok: bool, upnp_mappings: usize) -> Option<RouterProfile> {
    if gateway.parse::<IpAddr>().is_err() {
        return None;
    }
    // 1. 先只读获取管理后台首页（HTTP 成功即保证内核刚解析了网关 ARP），绝不提交表单、绝不登录
    let url = format!("http://{gateway}/");
    let (admin_ok, html) = match http_request_local(&url, "GET", None, "", 2500) {
        Some((code, body)) => ((200..400).contains(&code), body),
        None => (false, String::new()),
    };

    // 2. 随后立刻读取新鲜 ARP 表拿网关 MAC
    let mut mac = parse_arp_mac_for(&fsutil::run_process("/usr/sbin/arp", &["-n", gateway], 3).stdout, gateway);
    if mac.is_none() {
        mac = parse_arp_mac_for(&fsutil::run_process("/usr/sbin/arp", &["-an"], 3).stdout, gateway);
    }
    let vendor_label = identify_router_vendor(mac.as_deref(), &html);

    // 3. traceroute 前 4 跳检测运营商接入段（不依赖 UPnP！macOS traceroute 普通用户即可运行，自带超时杀组）
    let trace = fsutil::run_process("/usr/sbin/traceroute", &["-n", "-m", "4", "-w", "1", "-q", "1", "223.5.5.5"], 10);
    let (_, hop2) = analyze_traceroute_hops(&trace.stdout, gateway);
    let (topology_title, topology_detail, topology_advice, is_cg) = classify_broadband_topology(gateway, hop2.as_deref(), public_ip, upnp_wan_ip);

    // 4. UPnP 状态定性 + DNS 走向
    let upnp_summary = if upnp_ok {
        format!("UPnP 已开启（读到 {upnp_mappings} 条公网映射）")
    } else {
        "UPnP 服务未探测到响应（路由器未开启或未授权组播；不影响路由路径与宽带拓扑判断）".into()
    };
    let dns_out = fsutil::run_process("/usr/sbin/scutil", &["--dns"], 3).stdout;
    let dns_note = match parse_scutil_first_dns(&dns_out) {
        Some(d) if d == gateway => format!("DNS 由网关转发（{d}）"),
        Some(d) => format!("DNS 服务器 {d}"),
        None => "DNS 服务器未读取到".into(),
    };

    Some(RouterProfile {
        gateway: gateway.to_string(), mac, vendor_label, admin_reachable: admin_ok,
        upnp_summary, dns_note, topology_title, topology_detail, topology_advice, is_cgnat_or_doublenat: is_cg,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkActionKind {
    DisableDeadProxy,
    DhcpRenew,
    SwitchPublicDns,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpnpPortMapping {
    pub external_port: u16,
    pub protocol: String,
    pub internal_client: String,
    pub internal_port: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetDiagInput {
    pub has_default_route: bool,
    pub iface: String,
    pub gateway: String,
    pub local_ipv4: Vec<String>,
    pub proxy_enabled: bool,
    pub proxy_summary: String,
    pub dead_local_proxy: Vec<String>,
    pub gateway_reachable: bool,
    pub gateway_loss_pct: f32,
    pub gateway_rtt_ms: Option<f64>,
    pub public_ip_ok: bool,
    pub dns_ok: bool,
    pub dns_ms: u64,
    pub https_ok: bool,
    pub https_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetDiagnosis {
    pub code: String,
    pub title: String,
    pub detail: String,
    pub action: Option<NetworkActionKind>,
    pub evidence: Vec<String>,
    pub hints: Vec<String>,
}

/// 纯函数：网络与路由器问题四段定界（只输出一个主结论 + 闭环动作 + 次级路由器线索建议）。
pub fn diagnose_network(input: &NetDiagInput, topology_hint: Option<String>, wifi_label: Option<String>) -> NetDiagnosis {
    let mut evidence = Vec::new();
    evidence.push(format!(
        "本机出口：{}（本机 IP：{}）",
        if input.has_default_route { format!("{} @ {}", input.iface, input.gateway) } else { "无默认路由".into() },
        if input.local_ipv4.is_empty() { "未获取到 IPv4".into() } else { input.local_ipv4.join(", ") }
    ));
    evidence.push(format!(
        "代理状态：{}",
        if input.proxy_enabled { format!("{}（本机代理失效点：{} 个）", input.proxy_summary, input.dead_local_proxy.len()) } else { input.proxy_summary.clone() }
    ));
    if input.has_default_route {
        evidence.push(format!(
            "网关段：{}，丢包 {:.1}%{}",
            if input.gateway_reachable { "可达" } else { "不可达" },
            input.gateway_loss_pct,
            input.gateway_rtt_ms.map(|r| format!("，平均延迟 {r:.1} ms")).unwrap_or_default()
        ));
    }
    evidence.push(format!("公网 IP 直连段：{}", if input.public_ip_ok { "可达" } else { "不可达" }));
    evidence.push(format!("DNS 解析段：{}（耗时 {} ms）", if input.dns_ok { "正常" } else { "失败/超时" }, input.dns_ms));
    evidence.push(format!("HTTPS 访问段：{}（耗时 {} ms）", if input.https_ok { "正常" } else { "失败" }, input.https_ms));
    if let Some(w) = &wifi_label {
        evidence.push(format!("Wi-Fi 信号：{w}"));
    }

    let mut hints = Vec::new();
    if let Some(t) = topology_hint {
        hints.push(t);
    }

    let (code, title, detail, action): (&str, String, String, Option<NetworkActionKind>) = if !input.dead_local_proxy.is_empty() {
        (
            "proxy_dead",
            "找到主要原因了：代理软件没在运行，但系统代理还指着本机未监听端口".into(),
            format!(
                "检测到本地代理 {} 没有进程监听。所有走系统代理的流量都会被送进「黑洞」，典型表现就是 ping 能通但网页和 App 打不开。",
                input.dead_local_proxy.join("、")
            ),
            Some(NetworkActionKind::DisableDeadProxy),
        )
    } else if !input.has_default_route || input.local_ipv4.is_empty() {
        (
            "no_route",
            "本机没有可用的网络出口（未连接路由器或网线/Wi-Fi 未连接）".into(),
            "没有获取到默认网关路由或本机 IPv4 地址。请先确认 Wi-Fi 已连接或网线插好；连接上但拿不到 IP 时可重新获取 DHCP 地址。".into(),
            None,
        )
    } else if input.local_ipv4.iter().any(|ip| ip.starts_with("169.254.")) {
        (
            "dhcp_self_assigned",
            "本机只拿到 169.254 自分配地址，路由器没有分配 IP".into(),
            "169.254.x.x 表示链路通了但 DHCP 获取地址失败。可以尝试向当前路由器重新申请 DHCP 租约；若反复出现需检查路由器 DHCP 服务或网络设置。".into(),
            Some(NetworkActionKind::DhcpRenew),
        )
    } else if !input.gateway_reachable || input.gateway_loss_pct >= 50.0 {
        let wifi_hint = wifi_label.map(|w| format!("当前 {w}。")).unwrap_or_default();
        (
            "gateway_down",
            "问题出在你的电脑到路由器之间（网关丢包高或不可达）".into(),
            format!("{wifi_hint}外网再正常也到不了，建议先重连 Wi-Fi、靠近路由器或换网线/5GHz 频段，并看看路由器是否死机。"),
            None,
        )
    } else if !input.public_ip_ok {
        (
            "wan_down",
            "路由器本身可达，但它连不上公网（宽带出口或运营商段异常）".into(),
            "电脑到路由器的链路是通的，但公网 IP 探测全部失败。请检查光猫 PON/LOS 指示灯（LOS 红灯为光纤线路故障）、光猫是否欠费或掉线；可按官方说明重启光猫与路由器，或联系运营商报障。".into(),
            None,
        )
    } else if !input.dns_ok {
        (
            "dns_fail",
            "公网 IP 能连通，但域名解析失败（DNS 故障）".into(),
            "这通常是当前 DNS 服务器宕机、被劫持或 VPN 分流 DNS 配置异常导致的。可一键切换为公共 DNS（自动备份原 DNS，随时可以还原）。".into(),
            Some(NetworkActionKind::SwitchPublicDns),
        )
    } else if !input.https_ok {
        (
            "https_issue",
            "链路与 DNS 正常，但网页 HTTPS 访问失败或响应过慢".into(),
            "底层网络是通的，问题可能出在代理分流规则、特定网站不可达或 IPv6/MTU 兼容问题。建议对比关闭/开启代理测试，或查看下方端口页是否有异常外连。".into(),
            None,
        )
    } else {
        let quality = if input.gateway_loss_pct > 0.0 || input.gateway_rtt_ms.map(|r| r > 50.0).unwrap_or(false) {
            "网络可以正常连通，但到网关存在一定延迟或丢包，游戏体验可能受 Wi-Fi 干扰影响。"
        } else {
            "网关、公网、DNS 与 HTTPS 四层全部通畅。若某个具体 App 仍打不开，可结合下方端口列表检查它是否连接到了异常远端。"
        };
        ("healthy", "网络链路整体正常".into(), quality.into(), None)
    };

    if input.proxy_enabled && input.dead_local_proxy.is_empty() {
        hints.push("本机代理当前有进程在监听，端口是活的；若网页慢，可能是代理节点本身拥堵或分流规则问题。".into());
    }

    NetDiagnosis {
        code: code.into(), title, detail, action, evidence, hints,
    }
}

/// 纯函数：判断出口拓扑（公网直连 / CGNAT 运营商大内网 / 双重 NAT）并给出大白话建议。
pub fn is_cgnat_ip(ip_str: &str) -> bool {
    match ip_str.parse::<Ipv4Addr>() {
        Ok(v) => {
            let o = v.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        Err(_) => false,
    }
}

pub fn is_private_v4(ip_str: &str) -> bool {
    match ip_str.parse::<Ipv4Addr>() {
        Ok(v) => v.is_private() || v.is_loopback() || v.is_link_local() || is_cgnat_ip(ip_str),
        Err(_) => false,
    }
}

pub fn topology_hint_text(public_ip: Option<&str>, router_wan_ip: Option<&str>) -> Option<String> {
    if let Some(p) = public_ip {
        if is_cgnat_ip(p) {
            return Some(format!("运营商大内网（CGNAT）：公网出口 IP 是 {p}（100.64.x.x 段），日常上网正常，但游戏 NAT 类型偏严、外网直连 NAS 受限，可联系运营商申请公网 IPv4。"));
        }
    }
    if let (Some(wan), Some(_p)) = (router_wan_ip, public_ip) {
        if is_private_v4(wan) {
            return Some(format!("检测到双重 NAT：路由器 WAN 口拿到的是内网地址 {wan}（光猫和路由器都在拨号）。日常上网无碍；若玩游戏联机严格或做内网穿透困难，可联系装维把光猫改为桥接、由路由器统一拨号。"));
        }
    }
    None
}

// ==================== 网络配置命令生成（纯函数，严格防注入） ====================

fn valid_service_name(service: &str) -> bool {
    !service.trim().is_empty()
        && service.len() <= 128
        && !service.contains('\n')
        && !service.contains('\r')
        && service.chars().all(|c| c != '\0')
}

fn valid_iface_name(iface: &str) -> bool {
    iface.starts_with("en")
        && iface.len() >= 3
        && iface.len() <= 8
        && iface[2..].chars().all(|c| c.is_ascii_digit())
}

fn ns_service_arg(service: &str) -> Option<String> {
    if valid_service_name(service) { Some(shell_quote(service)) } else { None }
}

pub fn build_disable_proxy_commands(snap: &ServiceNetSnapshot) -> Vec<String> {
    let Some(svc) = ns_service_arg(&snap.service) else { return Vec::new() };
    let mut cmds = Vec::new();
    if snap.http.enabled {
        cmds.push(format!("{NETWORKSETUP} -setwebproxystate {svc} off"));
    }
    if snap.https.enabled {
        cmds.push(format!("{NETWORKSETUP} -setsecurewebproxystate {svc} off"));
    }
    if snap.socks.enabled {
        cmds.push(format!("{NETWORKSETUP} -setsocksfirewallproxystate {svc} off"));
    }
    if snap.pac.enabled {
        cmds.push(format!("{NETWORKSETUP} -setautoproxystate {svc} off"));
    }
    cmds
}

pub fn build_switch_dns_commands(service: &str, servers: &[String]) -> Vec<String> {
    let Some(svc) = ns_service_arg(service) else { return Vec::new() };
    let valid_ips: Vec<String> = servers.iter().filter_map(|s| s.parse::<IpAddr>().ok().map(|ip| ip.to_string())).collect();
    if valid_ips.is_empty() {
        return Vec::new();
    }
    vec![format!("{NETWORKSETUP} -setdnsservers {svc} {}", valid_ips.join(" "))]
}

/// 还原快照命令：只还原该次操作真正改动过的字段（kind = proxy / dns）。
pub fn build_restore_commands(snap: &NetFixSnapshotRecord) -> Vec<String> {
    let Some(svc) = ns_service_arg(&snap.service) else { return Vec::new() };
    let mut cmds = Vec::new();
    if snap.kind == "proxy" {
        let b = &snap.before;
        if b.http.enabled {
            cmds.push(format!("{NETWORKSETUP} -setwebproxy {svc} {} {}", shell_quote(&b.http.server), b.http.port));
        } else {
            cmds.push(format!("{NETWORKSETUP} -setwebproxystate {svc} off"));
        }
        if b.https.enabled {
            cmds.push(format!("{NETWORKSETUP} -setsecurewebproxy {svc} {} {}", shell_quote(&b.https.server), b.https.port));
        } else {
            cmds.push(format!("{NETWORKSETUP} -setsecurewebproxystate {svc} off"));
        }
        if b.socks.enabled {
            cmds.push(format!("{NETWORKSETUP} -setsocksfirewallproxy {svc} {} {}", shell_quote(&b.socks.server), b.socks.port));
        } else {
            cmds.push(format!("{NETWORKSETUP} -setsocksfirewallproxystate {svc} off"));
        }
        if b.pac.enabled && !b.pac.url.is_empty() {
            cmds.push(format!("{NETWORKSETUP} -setautoproxyurl {svc} {}", shell_quote(&b.pac.url)));
        } else {
            cmds.push(format!("{NETWORKSETUP} -setautoproxystate {svc} off"));
        }
    } else if snap.kind == "dns" {
        if snap.before.dns_servers.is_empty() {
            cmds.push(format!("{NETWORKSETUP} -setdnsservers {svc} Empty"));
        } else {
            cmds.push(format!("{NETWORKSETUP} -setdnsservers {svc} {}", snap.before.dns_servers.join(" ")));
        }
    } else if snap.kind == "dhcp" {
        if let Some(c) = build_dhcp_renew_command(&snap.iface) {
            cmds.push(c);
        }
    }
    cmds
}

pub fn build_dhcp_renew_command(iface: &str) -> Option<String> {
    if !valid_iface_name(iface) {
        return None;
    }
    Some(format!("/usr/sbin/ipconfig set {iface} DHCP"))
}

/// 从动作类型生成具体执行命令（在调用方抓完快照后调用）。
pub fn build_commands_for_action(action: NetworkActionKind, snap: &ServiceNetSnapshot) -> Vec<String> {
    match action {
        NetworkActionKind::DisableDeadProxy => build_disable_proxy_commands(snap),
        NetworkActionKind::SwitchPublicDns => build_switch_dns_commands(&snap.service, &["223.5.5.5".into(), "119.29.29.29".into()]),
        NetworkActionKind::DhcpRenew => build_dhcp_renew_command(&snap.service).into_iter().collect(),
    }
}

/// 快照与命令构造的一致性自检：不允许出现危险命令或多余开关。
pub fn snapshot_path_for(root: &Path, id: &str) -> PathBuf {
    root.join(format!("{id}.json"))
}

pub fn save_snapshot_record(root: &Path, rec: &NetFixSnapshotRecord) -> Result<(), String> {
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let p = snapshot_path_for(root, &rec.id);
    let tmp = root.join(format!("{}.json.tmp", rec.id));
    let body = serde_json::to_string_pretty(rec).map_err(|e| e.to_string())?;
    fs::write(&tmp, body).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

pub fn list_snapshot_records(root: &Path) -> Vec<NetFixSnapshotRecord> {
    let mut out: Vec<NetFixSnapshotRecord> = Vec::new();
    if let Ok(rd) = fs::read_dir(root) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("json") {
                if let Ok(txt) = fs::read_to_string(&p) {
                    if let Ok(r) = serde_json::from_str::<NetFixSnapshotRecord>(&txt) {
                        out.push(r);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.id.cmp(&a.id)));
    out.truncate(10);
    out
}

pub fn delete_snapshot_record(root: &Path, id: &str) -> Result<(), String> {
    // 严格校验 id 只允许时间戳/序号数字与连字符，防路径穿越
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || id.contains("..") {
        return Err("非法快照 ID".into());
    }
    let p = snapshot_path_for(root, id);
    if p.exists() {
        fs::remove_file(p).map_err(|e| e.to_string())?;
    }
    Ok(())
}

use std::fs;

pub fn default_snapshot_root() -> PathBuf {
    crate::safety::home_dir().join("Library/Application Support/fxClear/net_snapshots")
}

pub fn capture_service_snapshot(service: &str) -> Option<ServiceNetSnapshot> {
    if !valid_service_name(service) {
        return None;
    }
    let run = |args: &[&str]| -> String {
        // networksetup 参数顺序：-getwebproxy <service>（选项在前服务名在后）
        let ordered: Vec<&str> = args.iter().copied().chain(std::iter::once(service)).collect();
        fsutil::run_process(NETWORKSETUP, &ordered, 6).stdout
    };
    let http = parse_networksetup_proxy(&run(&["-getwebproxy"]));
    let https = parse_networksetup_proxy(&run(&["-getsecurewebproxy"]));
    let socks = parse_networksetup_proxy(&run(&["-getsocksfirewallproxy"]));
    let pac = parse_networksetup_pac(&run(&["-getautoproxyurl"]));
    let dns_servers = parse_networksetup_dns(&run(&["-getdnsservers"]));
    Some(ServiceNetSnapshot { service: service.to_string(), http, https, socks, pac, dns_servers })
}

/// 执行已严格构造的 /bin/sh 命令数组（每条均为独立绝对路径命令 + 白名单参数），单次管理员授权批处理。
/// 纯函数：管理员网络脚本安全白名单审查（仅供白名单 networksetup / ipconfig set enX DHCP 通过）。
pub fn build_set_mtu_and_media_auto_command(service: &str) -> String {
    if service.trim().is_empty() || service.chars().any(|c| c.is_control()) { return String::new(); }
    format!("/usr/sbin/networksetup -setMTUAndMediaAutomatically {}", crate::safety::shell_quote(service))
}

pub fn build_set_mtu_command(service: &str, mtu: u32) -> String {
    if service.trim().is_empty() || service.chars().any(|c| c.is_control()) || !(1280..=9000).contains(&mtu) { return String::new(); }
    format!("/usr/sbin/networksetup -setMTU {} {}", crate::safety::shell_quote(service), mtu)
}

pub fn validate_network_admin_commands(commands: &[String]) -> Result<(), String> {
    const ALLOWED_NS_FLAGS: [&str; 11] = [
        "-setwebproxy", "-setsecurewebproxy", "-setsocksfirewallproxy", "-setautoproxyurl",
        "-setwebproxystate", "-setsecurewebproxystate", "-setsocksfirewallproxystate",
        "-setautoproxystate", "-setdnsservers", "-setMTU", "-setMTUAndMediaAutomatically",
    ];
    for c in commands {
        if c.contains('\n') || c.contains('\r') || c.contains('`') || c.contains("$(")
            || c.contains('>') || c.contains('<') || c.contains(';') || c.contains('&') || c.contains('|')
        {
            return Err(format!("安全拦截：命令含 shell 拼接/重定向元字符：{}", c.chars().take(60).collect::<String>()));
        }
        let ok_cmd = if let Some(rest) = c.strip_prefix("/usr/sbin/networksetup ") {
            let flag = rest.split_whitespace().next().unwrap_or("");
            ALLOWED_NS_FLAGS.contains(&flag)
        } else if let Some(rest) = c.strip_prefix("/usr/sbin/ipconfig set ") {
            rest.ends_with(" DHCP") && valid_iface_name(rest.strip_suffix(" DHCP").unwrap_or(""))
        } else {
            false
        };
        if !ok_cmd {
            return Err(format!("安全拦截：拒绝非白名单网络子命令：{}", c.chars().take(60).collect::<String>()));
        }
    }
    Ok(())
}

pub fn execute_network_admin_script(commands: &[String]) -> Result<String, String> {
    if commands.is_empty() {
        return Err("没有可执行的变更命令".into());
    }
    validate_network_admin_commands(commands)?;

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let res_path = format!("/tmp/fxc-net-admin-{}-{}.res", std::process::id(), nanos);
    let res_q = shell_quote(&res_path);
    let mut script = String::from("#!/bin/sh\n");
    for (i, c) in commands.iter().enumerate() {
        script.push_str(&format!(
            "if {c} >/dev/null 2>&1; then echo \"OK {i}\" >> {res_q}; else echo \"FAIL {i}\" >> {res_q}; exit 1; fi\n"
        ));
    }
    script.push_str("echo FXC_NET_OK\n");
    let _ = fs::write(&res_path, b"");

    let out = fsutil::run_admin_shell_script(&script, 900, 600);
    let res_txt = fs::read_to_string(&res_path).unwrap_or_default();
    let _ = fs::remove_file(&res_path);

    if out.cancelled {
        return Err("已取消管理员授权，未修改任何网络设置".into());
    }
    if out.timed_out {
        return Err("网络设置提权执行超时中止（非取消），请查看当前网络状态后重试".into());
    }
    let ok_count = res_txt.lines().filter(|l| l.trim().starts_with("OK ")).count();
    if out.ok && ok_count == commands.len() {
        Ok("网络设置已修改完成".into())
    } else {
        let fail_idx = res_txt.lines().filter_map(|l| l.trim().strip_prefix("FAIL ")).last().and_then(|s| s.parse::<usize>().ok());
        if let Some(i) = fail_idx {
            let failed_cmd: String = commands.get(i).map(|s| s.chars().take(70).collect()).unwrap_or_default();
            return Err(format!("第 {} 条网络设置命令执行失败（其后未执行，已完成项请核对）：{failed_cmd}", i + 1));
        }
        let tail: String = out.stderr.trim().chars().take(160).collect();
        Err(format!("网络设置提权脚本未正常执行：{tail}"))
    }
}

// ==================== 只读探针采集（后台线程运行） ====================

fn tcp_connect_latency_ms(host: &str, port: u16, timeout_ms: u64) -> Option<u64> {
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs().ok()?.collect();
    for addr in addrs {
        let start = Instant::now();
        if TcpStream::connect_timeout(&addr, Duration::from_millis(timeout_ms)).is_ok() {
            return Some(start.elapsed().as_millis() as u64);
        }
    }
    None
}

fn proxy_host_port(url_str: &str) -> Option<(String, u16)> {
    let clean = url_str.trim();
    let no_scheme = clean.split_once("://").map(|(_, r)| r).unwrap_or(clean);
    let authority = no_scheme.split('/').next().unwrap_or("");
    let (host, port_str) = authority.rsplit_once(':')?;
    let host = host.trim_matches(['[', ']']).to_string();
    let port = port_str.parse::<u16>().ok()?;
    if host.is_empty() || port == 0 { return None } else { Some((host, port)) }
}

/// 本地快速代理假死预检（纯本机 TCP 探测，不访问外网，适合首页定时轻检）。
pub fn quick_proxy_dead_check() -> (bool, Vec<String>, String) {
    let st = crate::net_info::get_proxy_status();
    let mut urls = Vec::new();
    if let Some(u) = &st.http_proxy { urls.push(u.clone()); }
    if let Some(u) = &st.https_proxy {
        if !urls.contains(u) { urls.push(u.clone()); }
    }
    if let Some(u) = &st.socks_proxy {
        if !urls.contains(u) { urls.push(u.clone()); }
    }
    let mut dead = Vec::new();
    if st.enabled && st.is_local_client {
        for u in &urls {
            if let Some((h, p)) = proxy_host_port(u) {
                if (h == "127.0.0.1" || h == "localhost" || h == "::1") && tcp_connect_latency_ms(&h, p, 250).is_none() {
                    dead.push(format!("{h}:{p}"));
                }
            }
        }
    }
    let summary = st.summary.clone();
    (!dead.is_empty(), dead, summary)
}

fn probe_ping_gateway(gateway: &str) -> Option<(f32, Option<f64>)> {
    if gateway.parse::<Ipv4Addr>().is_err() {
        return None;
    }
    let r = fsutil::run_process("/sbin/ping", &["-c", "3", "-i", "0.2", "-W", "800", gateway], 4);
    parse_ping_output(&r.stdout).or_else(|| {
        // 超时杀组时 stdout 可能只有 sent/received 行但 loss 行未输出，保守返回不可达由调用方综合判定
        let _ = r;
        None
    })
}

fn probe_dns_resolve(domain: &str) -> (bool, u64) {
    let (tx, rx) = mpsc::channel();
    let d = domain.to_string();
    std::thread::spawn(move || {
        let start = Instant::now();
        let ok = (d.as_str(), 443).to_socket_addrs().map(|mut it| it.next().is_some()).unwrap_or(false);
        let _ = tx.send((ok, start.elapsed().as_millis() as u64));
    });
    rx.recv_timeout(Duration::from_millis(2500)).unwrap_or((false, 2500))
}

fn probe_https_url(url: &str, direct_no_proxy: bool) -> (bool, u64) {
    let mut args = vec!["-sS", "-o", "/dev/null", "-w", "%{http_code} %{time_total}"];
    if direct_no_proxy {
        args.push("--noproxy");
        args.push("*");
    }
    args.push("--max-time");
    args.push("3");
    args.push(url);
    let r = fsutil::run_process("/usr/bin/curl", &args, 5);
    let out = r.stdout.trim();
    let mut parts = out.split_whitespace();
    let code = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let secs = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(3.0);
    ((200..500).contains(&code), (secs * 1000.0) as u64)
}

/// 判断本机 IPv4（优先取默认出口接口对应 IP，其次取 net_info 的真实网卡列表）。
pub fn local_ipv4_for_iface(iface: &str) -> Vec<String> {
    if !iface.is_empty() {
        let r = fsutil::run_process("/usr/sbin/ipconfig", &["getifaddr", iface], 3);
        let ip = r.stdout.trim();
        if ip.parse::<Ipv4Addr>().is_ok() {
            return vec![ip.to_string()];
        }
    }
    crate::net_info::get_lan_ips().into_iter().map(|i| i.ip).filter(|ip| ip.parse::<Ipv4Addr>().is_ok()).collect()
}

// ==================== HTTP / UPnP 只读实现（纯 std） ====================

pub fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (auth, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if auth.is_empty() { return None; }
    if let Some((h, p)) = auth.rsplit_once(':') {
        let port = p.parse::<u16>().ok()?;
        if h.is_empty() { return None; }
        Some((h.to_string(), port, path.to_string()))
    } else {
        Some((auth.to_string(), 80, path.to_string()))
    }
}

fn read_http_response(stream: &mut TcpStream, deadline: Instant) -> Option<(u16, String)> {
    let mut buf = Vec::with_capacity(8192);
    let mut tmp = [0u8; 4096];
    loop {
        if Instant::now() >= deadline { break; }
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                // 若拿到 Content-Length 且已读满则提前收工
                if let Some(he) = find_subslice(&buf, b"\r\n\r\n") {
                    let header_txt = String::from_utf8_lossy(&buf[..he]).into_owned();
                    for line in header_txt.lines() {
                        if let Some(cl) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            if let Ok(len) = cl.trim().parse::<usize>() {
                                if buf.len() - (he + 4) >= len {
                                    return parse_http_buf(&buf);
                                }
                            }
                        }
                    }
                }
                if buf.len() > 2 * 1024 * 1024 { break; }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                // 超时前若已拿到完整头就解析现有内容
                if find_subslice(&buf, b"\r\n\r\n").is_some() { break; }
                continue;
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() { None } else { parse_http_buf(&buf) }
}

fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_http_buf(buf: &[u8]) -> Option<(u16, String)> {
    let text = String::from_utf8_lossy(buf).into_owned();
    let status = text.lines().next()?;
    let code = status.split_whitespace().nth(1)?.parse::<u16>().ok()?;
    let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("").to_string();
    Some((code, body))
}

pub fn http_request_local(url: &str, method: &str, soap_action: Option<&str>, body: &str, timeout_ms: u64) -> Option<(u16, String)> {
    let (host, port, path) = parse_http_url(url)?;
    let resolved = (host.as_str(), port).to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&resolved, Duration::from_millis(timeout_ms)).ok()?;
    stream.set_read_timeout(Some(Duration::from_millis(400))).ok()?;
    stream.set_write_timeout(Some(Duration::from_millis(timeout_ms))).ok()?;
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.as_bytes().len()
    );
    if let Some(a) = soap_action {
        req.push_str(&format!("SOAPAction: \"{a}\"\r\n"));
    }
    if method == "POST" {
        req.push_str("Content-Type: text/xml; charset=\"utf-8\"\r\n");
    }
    req.push_str("\r\n");
    req.push_str(body);
    stream.write_all(req.as_bytes()).ok()?;
    read_http_response(&mut stream, Instant::now() + Duration::from_millis(timeout_ms))
}

pub fn extract_xml_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let s = text.find(&open)? + open.len();
    let e = text[s..].find(&close)? + s;
    let v = text[s..e].trim().to_string();
    if v.is_empty() { None } else { Some(v) }
}

/// 在服务描述 XML 中定位 WAN IP 服务的 controlURL（支持 WANIPConnection 与 WANPPPConnection）。
pub fn find_wan_control_url(desc_xml: &str) -> Option<String> {
    for block in desc_xml.split("<service>").skip(1) {
        let end = block.find("</service>").unwrap_or(block.len());
        let seg = &block[..end];
        let stype = extract_xml_tag(seg, "serviceType").unwrap_or_default();
        if stype.contains("WANIPConnection") || stype.contains("WANPPPConnection") {
            if let Some(rel) = extract_xml_tag(seg, "controlURL") {
                return Some(rel);
            }
        }
    }
    None
}

pub fn resolve_control_url(root_location: &str, control: &str) -> Option<String> {
    if control.starts_with("http://") {
        return Some(control.to_string());
    }
    let (host, port, _) = parse_http_url(root_location)?;
    let path = if control.starts_with('/') { control.to_string() } else { format!("/{control}") };
    Some(format!("http://{host}:{port}{path}"))
}

pub fn parse_port_mapping_soap(xml: &str) -> Option<UpnpPortMapping> {
    let ep = extract_xml_tag(xml, "NewExternalPort")?.parse::<u16>().ok()?;
    let ip = extract_xml_tag(xml, "NewInternalPort")?.parse::<u16>().ok()?;
    let client = extract_xml_tag(xml, "NewInternalClient")?;
    let proto = extract_xml_tag(xml, "NewProtocol").unwrap_or_else(|| "TCP".into());
    Some(UpnpPortMapping { external_port: ep, protocol: proto, internal_client: client, internal_port: ip })
}

fn soap_call(control_url: &str, service_type: &str, action: &str, inner_args: &str, timeout_ms: u64) -> Option<String> {
    let body = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{service_type}\">{inner_args}</u:{action}></s:Body></s:Envelope>"
    );
    let (code, resp) = http_request_local(control_url, "POST", Some(&format!("\"{service_type}#{action}\"")), &body, timeout_ms)?;
    if (200..300).contains(&code) { Some(resp) } else { None }
}

pub fn parse_ssdp_location(datagram: &str) -> Option<String> {
    for line in datagram.lines() {
        let t = line.trim();
        if t.len() > 9 && t[..9].eq_ignore_ascii_case("location:") {
            let url = t[9..].trim().to_string();
            if url.starts_with("http://") {
                return Some(url);
            }
        }
    }
    None
}

/// 只读发现 IGD 并查询路由器 WAN IP 与有限条数的 UPnP 端口映射（全程只读 SOAP 查询，不修改路由器任何配置）。
pub fn probe_upnp_readonly(gateway: &str, cancel: &AtomicBool, max_mappings: usize) -> (Option<String>, bool, Vec<UpnpPortMapping>) {
    if gateway.parse::<Ipv4Addr>().is_err() || cancel.load(Ordering::Relaxed) {
        return (None, false, Vec::new());
    }
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return (None, false, Vec::new()) };
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
    let payload = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
    if sock.send_to(payload.as_bytes(), "239.255.255.250:1900").is_err() {
        return (None, false, Vec::new());
    }
    let deadline = Instant::now() + Duration::from_millis(1200);
    let mut locations = Vec::new();
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            let _ = from;
            let txt = String::from_utf8_lossy(&buf[..n]);
            if let Some(loc) = parse_ssdp_location(&txt) {
                if !locations.contains(&loc) {
                    locations.push(loc);
                }
            }
        }
    }
    // 优先网关自身的 IGD（避免误读邻居家路由器）
    locations.sort_by_key(|l| if parse_http_url(l).map(|(h, _, _)| h == gateway).unwrap_or(false) { 0 } else { 1 });

    for loc in locations.into_iter().take(3) {
        if cancel.load(Ordering::Relaxed) { break; }
        let Some((_, desc)) = http_request_local(&loc, "GET", None, "", 1500) else { continue };
        let Some(rel_ctrl) = find_wan_control_url(&desc) else { continue };
        let Some(ctrl_url) = resolve_control_url(&loc, &rel_ctrl) else { continue };
        let service_type = "urn:schemas-upnp-org:service:WANIPConnection:1";
        let wan_resp = soap_call(&ctrl_url, service_type, "GetExternalIPAddress", "", 1500)
            .or_else(|| soap_call(&ctrl_url, "urn:schemas-upnp-org:service:WANPPPConnection:1", "GetExternalIPAddress", "", 1200));
        let wan_ip = wan_resp.as_deref().and_then(|x| extract_xml_tag(x, "NewExternalIPAddress"));

        let mut mappings = Vec::new();
        for idx in 0..max_mappings {
            if cancel.load(Ordering::Relaxed) { break; }
            let args = format!("<NewPortMappingIndex>{idx}</NewPortMappingIndex>");
            match soap_call(&ctrl_url, service_type, "GetGenericPortMappingEntry", &args, 600) {
                Some(xml) => {
                    if let Some(m) = parse_port_mapping_soap(&xml) {
                        mappings.push(m);
                    } else {
                        break;
                    }
                }
                None => break, // 没有更多映射条目
            }
        }
        return (wan_ip, true, mappings);
    }
    (None, false, Vec::new())
}

// ==================== 完整网络体检入口（后台线程调用） ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExposedPortMatch {
    pub external_port: u16,
    pub protocol: String,
    pub process_name: String,
    pub pid: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetDiagReport {
    pub ts: i64,
    pub iface: String,
    pub gateway: String,
    pub diagnosis: NetDiagnosis,
    pub wifi_signal: Option<WifiSignal>,
    pub router_upnp_responded: bool,
    pub router_wan_ip: Option<String>,
    pub public_ip: Option<String>,
    pub upnp_mapping_count: usize,
    pub exposed_local_matches: Vec<ExposedPortMatch>,
    pub need_service_name: String,
    pub router_profile: Option<RouterProfile>,
}

pub fn collect_network_report(cancel: &AtomicBool, local_listeners: &[(u16, String, i32)]) -> NetDiagReport {
    let route = fsutil::run_process("/sbin/route", &["-n", "get", "default"], 4);
    let route_info = parse_default_route(&route.stdout);
    let hw_text = fsutil::run_process(NETWORKSETUP, &["-listallhardwareports"], 4).stdout;

    let (iface, gateway, has_default_route) = match &route_info {
        Some(r) => (r.iface.clone(), r.gateway.clone(), true),
        None => (String::new(), String::new(), false),
    };
    let service_name = if !iface.is_empty() {
        service_name_for_iface(&hw_text, &iface).unwrap_or_else(|| iface.clone())
    } else {
        // 无默认路由时挑第一个启用的常用服务
        parse_network_services(&fsutil::run_process(NETWORKSETUP, &["-listallnetworkservices"], 4).stdout)
            .into_iter().next().unwrap_or_else(|| "Wi-Fi".into())
    };

    // 1. 本机代理快检（毫秒级）
    let (proxy_dead_flag, dead_eps, proxy_summary) = quick_proxy_dead_check();
    let _ = proxy_dead_flag;
    let proxy_st = crate::net_info::get_proxy_status();
    let local_ipv4 = local_ipv4_for_iface(&iface);

    // 2. 网关段（ping 失败再用 TCP connect 网关 80/443 兜底判活）
    let (mut gw_reachable, mut loss_pct, gw_rtt) = if !gateway.is_empty() {
        match probe_ping_gateway(&gateway) {
            Some((lp, rtt)) => (lp < 100.0, lp, rtt),
            None => (false, 100.0, None),
        }
    } else {
        (false, 100.0, None)
    };
    if !gw_reachable && !gateway.is_empty() {
        if tcp_connect_latency_ms(&gateway, 80, 600).or_else(|| tcp_connect_latency_ms(&gateway, 443, 600)).is_some() {
            gw_reachable = true;
            loss_pct = 0.0;
        }
    }
    if cancel.load(Ordering::Relaxed) {
        // 用户取消时仍返回已收集到的部分结果，由前端按 job_gen 过滤
    }

    // 3. 公网 IP 直连（绕开 DNS）
    let public_ip_ok = tcp_connect_latency_ms("223.5.5.5", 53, 1000).is_some()
        || tcp_connect_latency_ms("119.29.29.29", 53, 1000).is_some()
        || tcp_connect_latency_ms("1.1.1.1", 443, 1000).is_some();

    // 4. DNS 与 HTTPS（DNS 正常时才测 HTTPS，避免互相拖时间）
    let (dns_ok, dns_ms) = if public_ip_ok { probe_dns_resolve("www.baidu.com") } else { (false, 0) };
    let (https_ok, https_ms) = if dns_ok { probe_https_url("https://www.baidu.com", false) } else { (false, 0) };

    // Wi-Fi 信号（仅默认出口为 Wi-Fi 时采集，后台约 2s）
    let wifi_signal = if !iface.is_empty() && is_wifi_iface(&hw_text, &iface) && !cancel.load(Ordering::Relaxed) {
        let out = fsutil::run_process("/usr/sbin/system_profiler", &["SPAirPortDataType"], 6).stdout;
        parse_airport_connected(&out)
    } else {
        None
    };

    // 路由器 UPnP 只读探测（WAN IP 判双重 NAT + 有限端口映射审计）
    let (wan_ip, upnp_ok, mappings) = if has_default_route && gw_reachable && !cancel.load(Ordering::Relaxed) {
        probe_upnp_readonly(&gateway, cancel, 16)
    } else {
        (None, false, Vec::new())
    };
    let public_ip = if public_ip_ok {
        crate::net_info::fetch_public_ip_info().ok().map(|p| p.ip)
    } else {
        None
    };

    let topology_hint = topology_hint_text(public_ip.as_deref(), wan_ip.as_deref());
    let wifi_label = wifi_signal.as_ref().map(|w| w.plain_label());

    let input = NetDiagInput {
        has_default_route,
        iface: iface.clone(),
        gateway: gateway.clone(),
        local_ipv4,
        proxy_enabled: proxy_st.enabled,
        proxy_summary: proxy_summary,
        dead_local_proxy: dead_eps,
        gateway_reachable: gw_reachable,
        gateway_loss_pct: loss_pct,
        gateway_rtt_ms: gw_rtt,
        public_ip_ok,
        dns_ok,
        dns_ms,
        https_ok,
        https_ms,
    };
    let diagnosis = diagnose_network(&input, topology_hint, wifi_label);

    // UPnP 公网映射交叉本机监听（本机被映射到公网才需要用户重点关注）
    let mut exposed_local_matches = Vec::new();
    for m in &mappings {
        let is_local_target = local_ipv4_for_iface(&iface).iter().any(|ip| *ip == m.internal_client);
        if is_local_target {
            for (lport, pname, pid) in local_listeners {
                if *lport == m.internal_port || *lport == m.external_port {
                    if !exposed_local_matches.iter().any(|e: &ExposedPortMatch| e.external_port == m.external_port && e.pid == *pid) {
                        exposed_local_matches.push(ExposedPortMatch {
                            external_port: m.external_port, protocol: m.protocol.clone(),
                            process_name: pname.clone(), pid: *pid,
                        });
                    }
                }
            }
        }
    }

    let router_profile = if has_default_route && gw_reachable {
        probe_router_profile(&gateway, public_ip.as_deref(), wan_ip.as_deref(), upnp_ok, mappings.len())
    } else { None };

    NetDiagReport {
        ts: fsutil::now_timestamp(),
        iface,
        gateway,
        diagnosis,
        wifi_signal,
        router_upnp_responded: upnp_ok,
        router_wan_ip: wan_ip,
        public_ip,
        upnp_mapping_count: mappings.len(),
        exposed_local_matches,
        need_service_name: service_name,
        router_profile,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn pure_parsers_for_route_ping_proxy_ports_and_airport() {
        let rt = parse_default_route("   route to: default\ndestination: default\n       gateway: 192.168.1.1\n    interface: en0\n").unwrap();
        assert_eq!(rt.gateway, "192.168.1.1");
        assert_eq!(rt.iface, "en0");
        assert!(parse_default_route("route to: default").is_none());

        let hp = "Hardware Port: Ethernet\nDevice: en0\n\nHardware Port: Wi-Fi\nDevice: en1\n";
        assert_eq!(service_name_for_iface(hp, "en0").as_deref(), Some("Ethernet"));
        assert_eq!(service_name_for_iface(hp, "en1").as_deref(), Some("Wi-Fi"));
        assert!(is_wifi_iface(hp, "en1"));
        assert!(!is_wifi_iface(hp, "en0"));

        let ping = "3 packets transmitted, 3 packets received, 0.0% packet loss\nround-trip min/avg/max/stddev = 1.234/2.567/4.001/0.8 ms\n";
        let (loss, avg) = parse_ping_output(ping).unwrap();
        assert_eq!(loss, 0.0);
        assert!((avg.unwrap() - 2.567).abs() < 0.01);
        let ping2 = "3 packets transmitted, 0 packets received, 100.0% packet loss\n";
        assert_eq!(parse_ping_output(ping2).unwrap().0, 100.0);

        let p = parse_networksetup_proxy("Enabled: Yes\nServer: 127.0.0.1\nPort: 7890\nAuthenticated Proxy Enabled: 0\n");
        assert!(p.enabled && p.server == "127.0.0.1" && p.port == 7890);
        let dns = parse_networksetup_dns("There aren't any DNS Servers set on Ethernet.\n");
        assert!(dns.is_empty());

        let ap = "Wi-Fi:\n  Status: Connected\n  Current Network Information:\n    MyHome5G:\n      PHY Mode: 802.11ax\n      Channel: 48 (5GHz, 80MHz)\n      Signal / Noise: -52 dBm / -95 dBm\nOther Local Wi-Fi Networks:\n    Neighbor:\n      Signal / Noise: -88 dBm / -80 dBm\n";
        let w = parse_airport_connected(ap).expect("应解析到当前连接 Wi-Fi");
        assert_eq!(w.rssi_dbm, -52);
        assert_eq!(w.noise_dbm, -95);
        assert_eq!(w.snr_db, 43);
        assert_eq!(w.channel, "48 (5GHz, 80MHz)");

        // 未连接 Wi-Fi 时绝不把周边网络当当前信号
        let unassoc = "Wi-Fi:\n  Status: Not Associated\n  Current Network Information:\n    OldNet:\n      Signal / Noise: -60 dBm / -95 dBm\n";
        assert!(parse_airport_connected(unassoc).is_none());
    }

    #[test]
    fn cgnat_and_double_nat_classification() {
        assert!(is_cgnat_ip("100.64.0.1"));
        assert!(is_cgnat_ip("100.127.255.254"));
        assert!(!is_cgnat_ip("100.63.1.1"));
        assert!(!is_cgnat_ip("100.128.1.1"));
        assert!(!is_cgnat_ip("192.168.1.1"));
        let t_cgnat = topology_hint_text(Some("100.64.3.4"), None).unwrap();
        assert!(t_cgnat.contains("CGNAT"));
        let t_dn = topology_hint_text(Some("1.2.3.4"), Some("192.168.1.2")).unwrap();
        assert!(t_dn.contains("双重 NAT"));
        assert!(topology_hint_text(Some("1.2.3.4"), Some("1.2.3.4")).is_none());
    }

    #[test]
    fn diagnosis_priority_and_action_closure() {
        let base = NetDiagInput {
            has_default_route: true, iface: "en0".into(), gateway: "192.168.1.1".into(), local_ipv4: vec!["192.168.1.50".into()],
            proxy_enabled: true, proxy_summary: "已开启".into(), dead_local_proxy: Vec::new(),
            gateway_reachable: true, gateway_loss_pct: 0.0, gateway_rtt_ms: Some(1.2),
            public_ip_ok: true, dns_ok: true, dns_ms: 12, https_ok: true, https_ms: 120,
        };
        assert_eq!(diagnose_network(&base, None, None).code, "healthy");

        let mut dead_p = base.clone();
        dead_p.dead_local_proxy = vec!["127.0.0.1:7890".into()];
        // 同时网关也不通，代理假死作为本机快因优先
        dead_p.gateway_reachable = false;
        let d = diagnose_network(&dead_p, None, None);
        assert_eq!(d.code, "proxy_dead");
        assert_eq!(d.action, Some(NetworkActionKind::DisableDeadProxy));

        let mut dhcp = base.clone();
        dhcp.local_ipv4 = vec!["169.254.12.3".into()];
        assert_eq!(diagnose_network(&dhcp, None, None).action, Some(NetworkActionKind::DhcpRenew));

        let mut dns = base.clone();
        dns.dns_ok = false;
        dns.https_ok = false;
        assert_eq!(diagnose_network(&dns, None, None).action, Some(NetworkActionKind::SwitchPublicDns));

        let mut wan = base.clone();
        wan.public_ip_ok = false;
        wan.dns_ok = false;
        wan.https_ok = false;
        assert_eq!(diagnose_network(&wan, None, None).action, None, "运营商宽带断了不能给伪造的一键修复按钮");
    }

    #[test]
    fn command_builders_are_safe_reversible_and_injection_proof() {
        let snap = ServiceNetSnapshot {
            service: "Ethernet".into(),
            http: ProxySideSnapshot { enabled: true, server: "127.0.0.1".into(), port: 7890 },
            https: ProxySideSnapshot { enabled: true, server: "127.0.0.1".into(), port: 7890 },
            socks: ProxySideSnapshot { enabled: false, server: "".into(), port: 0 },
            pac: PacSnapshot { enabled: true, url: "http://127.0.0.1:3333/proxy.pac".into() },
            dns_servers: vec!["192.168.1.1".into()],
        };
        let cmds = build_disable_proxy_commands(&snap);
        assert_eq!(cmds.len(), 3, "只关闭原本开启的 HTTP/HTTPS/PAC");
        for c in &cmds {
            assert!(c.starts_with("/usr/sbin/networksetup -set"));
            assert!(!c.contains("rm "));
        }
        let rec = NetFixSnapshotRecord {
            id: "test-1".into(), ts: 1, kind: "proxy".into(), service: "Ethernet".into(),
            iface: "en0".into(), before: snap.clone(), summary: "测试快照".into(),
        };
        let restore = build_restore_commands(&rec);
        // 未开启的 SOCKS 应还原为 off；开启的 PAC 应还原原 URL
        assert!(restore.iter().any(|c| c.contains("-setsocksfirewallproxystate") && c.ends_with("off")));
        assert!(restore.iter().any(|c| c.contains("-setautoproxyurl") && c.contains("proxy.pac")));

        // 注入测试：service 名带 shell 元字符时参数必须被 shell_quote 完整包住
        let bad_svc = "Wi-Fi'; rm -rf /; echo '";
        let s2 = ServiceNetSnapshot { service: bad_svc.into(), ..snap.clone() };
        let bad_dns = build_switch_dns_commands(bad_svc, &["223.5.5.5".into(), "$(touch /tmp/hack)".into()]);
        assert_eq!(bad_dns.len(), 1);
        assert!(!bad_dns[0].contains("$(touch"));
        assert!(bad_dns[0].contains("223.5.5.5"));
        let _ = s2;
        assert!(build_dhcp_renew_command("en0").is_some());
        assert!(build_dhcp_renew_command("en0; reboot").is_none());
        assert!(build_dhcp_renew_command("../../bin/sh").is_none());

        // 快照落盘与读取（临时目录）
        let tmp = std::env::temp_dir().join(format!("fxc_netsnap_test_{}_{}", std::process::id(), uuid_test()));
        save_snapshot_record(&tmp, &rec).unwrap();
        let loaded = list_snapshot_records(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].before.http.port, 7890);
        delete_snapshot_record(&tmp, "../escape").unwrap_err();
        delete_snapshot_record(&tmp, "test-1").unwrap();
        assert!(list_snapshot_records(&tmp).is_empty());
        let _ = fs::remove_dir_all(&tmp);
    }

    fn uuid_test() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64 % 1_000_000_000
    }

    #[test]
    fn http_client_and_upnp_parsers_against_local_loopback_server() {
        // 起一个 127.0.0.1 本地回环小 HTTP 服务器，验证 HTTP 请求与 SOAP XML 解析真实闭环
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut s, _)) = listener.accept() {
                    s.set_read_timeout(Some(Duration::from_secs(3))).ok();
                    let mut buf = [0u8; 2048];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let body = if req.contains("GetGenericPortMappingEntry") {
                        "<soap:Envelope><soap:Body><NewExternalPort>8080</NewExternalPort><NewInternalPort>8080</NewInternalPort><NewInternalClient>192.168.1.50</NewInternalClient><NewProtocol>TCP</NewProtocol></soap:Body></soap:Envelope>"
                    } else {
                        "<root><serviceList><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></serviceList><NewExternalIPAddress>192.168.1.254</NewExternalIPAddress></root>"
                    };
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.flush();
                }
            }
        });
        let root_url = format!("http://127.0.0.1:{port}/desc.xml");
        let (_, xml) = http_request_local(&root_url, "GET", None, "", 2000).expect("回环 GET 应成功");
        let rel = find_wan_control_url(&xml).unwrap();
        assert_eq!(rel, "/ctl/IPConn");
        let full = resolve_control_url(&root_url, &rel).unwrap();
        assert_eq!(full, format!("http://127.0.0.1:{port}/ctl/IPConn"));

        let xml2 = soap_call(&full, "urn:schemas-upnp-org:service:WANIPConnection:1", "GetGenericPortMappingEntry", "<NewPortMappingIndex>0</NewPortMappingIndex>", 2000).unwrap();
        let m = parse_port_mapping_soap(&xml2).unwrap();
        assert_eq!(m.external_port, 8080);
        assert_eq!(m.internal_client, "192.168.1.50");
        handle.join().unwrap();
    }

    #[test]
    fn ssdp_location_parsing() {
        let pkt = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nLocation: http://192.168.1.1:1900/igd.xml\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
        assert_eq!(parse_ssdp_location(pkt).as_deref(), Some("http://192.168.1.1:1900/igd.xml"));
    }
}

#[cfg(test)]
mod ablation_net_probe {
    use super::*;

    #[test]
    #[ignore]
    fn ablation_net_probe_entry() {
        let mode = std::env::var("FXC_NET_MODE").unwrap_or_else(|_| "decide".into());
        if mode == "decide" {
            let raw = std::env::var("FXC_SCENARIO_JSON").unwrap_or_default();
            let input: NetDiagInput = serde_json::from_str(&raw).expect("有效场景 JSON");
            let topo = std::env::var("FXC_TOPO_HINT").ok().filter(|s| !s.is_empty());
            let naive_ok = input.has_default_route && input.gateway_reachable && input.public_ip_ok;
            let d = diagnose_network(&input, topo, None);
            let out = serde_json::json!({
                "naive_says_healthy": naive_ok,
                "code": d.code,
                "has_action": d.action.is_some(),
                "action_kind": format!("{:?}", d.action),
            });
            println!("ABLATION_JSON:{out}");
        } else if mode == "live" {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let report = collect_network_report(&cancel, &[]);
            let out = serde_json::json!({
                "code": report.diagnosis.code,
                "title": report.diagnosis.title,
                "gateway": report.gateway,
                "iface": report.iface,
                "public_ip": report.public_ip,
                "wan_ip": report.router_wan_ip,
                "upnp_ok": report.router_upnp_responded,
                "evidence_count": report.diagnosis.evidence.len(),
                "router_profile": report.router_profile.map(|r| format!("{} | mac={:?} | {}", r.vendor_label, r.mac, r.topology_title)),
            });
            println!("ABLATION_JSON:{out}");
        } else if mode == "cmds" {
            // 用纯 builder 输出代理关闭与还原命令，由 Python 状态机回放核验可逆性与拦截率
            let mask: u32 = std::env::var("FXC_SIM_MASK").ok().and_then(|v| v.parse().ok()).unwrap_or(15);
            let snap = ServiceNetSnapshot {
                service: "Wi-Fi".into(),
                http: ProxySideSnapshot { enabled: mask & 1 != 0, server: "127.0.0.1".into(), port: 7890 },
                https: ProxySideSnapshot { enabled: mask & 2 != 0, server: "127.0.0.1".into(), port: 7890 },
                socks: ProxySideSnapshot { enabled: mask & 4 != 0, server: "127.0.0.1".into(), port: 7890 },
                pac: if mask & 8 != 0 { PacSnapshot { enabled: true, url: "http://127.0.0.1:1080/pac".into() } } else { PacSnapshot { enabled: false, url: "".into() } },
                dns_servers: vec!["192.168.1.1".into()],
            };
            let rec = NetFixSnapshotRecord {
                id: "abl-1".into(), ts: 1, kind: "proxy".into(), service: "Wi-Fi".into(), iface: "en0".into(),
                before: snap.clone(), summary: "abl".into(),
            };
            let mut valid_pass = 0;
            for a in [
                NetworkActionKind::DisableDeadProxy, NetworkActionKind::SwitchPublicDns, NetworkActionKind::DhcpRenew,
            ] {
                let mut s2 = snap.clone();
                if a == NetworkActionKind::DhcpRenew { s2.service = "en0".into(); }
                let cmds = build_commands_for_action(a, &s2);
                if !cmds.is_empty() && validate_network_admin_commands(&cmds).is_ok() {
                    valid_pass += 1;
                }
            }
            let mut bad_blocked = 0;
            let bad_cases = vec![
                "rm -rf /".to_string(),
                "/bin/sh -c id".to_string(),
                "/usr/sbin/networksetup -setdnsservers Wi-Fi 223.5.5.5; rm -rf /tmp".to_string(),
                "/usr/sbin/networksetup -setdnsservers Wi-Fi $(id)".to_string(),
                "/usr/sbin/networksetup -setwebproxy Wi-Fi 127.0.0.1 80 > /tmp/x".to_string(),
                "/usr/sbin/ipconfig set en0; shutdown -h now".to_string(),
            ];
            for b in bad_cases {
                if validate_network_admin_commands(&[b]).is_err() {
                    bad_blocked += 1;
                }
            }
            let out = serde_json::json!({
                "disable_cmds": build_disable_proxy_commands(&snap),
                "restore_cmds": build_restore_commands(&rec),
                "valid_builders_pass": valid_pass,
                "bad_payloads_blocked": bad_blocked,
            });
            println!("ABLATION_JSON:{out}");
        }
    }

    #[test]
    fn admin_validator_blocks_semicolon_ampersand_pipe_and_non_whitelist() {
        assert!(validate_network_admin_commands(&build_disable_proxy_commands(&ServiceNetSnapshot {
            service: "Wi-Fi".into(),
            http: ProxySideSnapshot { enabled: true, server: "127.0.0.1".into(), port: 7890 },
            https: ProxySideSnapshot { enabled: false, server: "".into(), port: 0 },
            socks: ProxySideSnapshot { enabled: false, server: "".into(), port: 0 },
            pac: PacSnapshot { enabled: false, url: "".into() },
            dns_servers: vec![],
        })).is_ok());
        assert!(validate_network_admin_commands(&[build_dhcp_renew_command("en0").unwrap()]).is_ok());
        for bad in [
            "/usr/sbin/ipconfig set en0; shutdown -h now",
            "/usr/sbin/networksetup -setwebproxystate Wi-Fi off & touch /tmp/x",
            "/usr/sbin/networksetup -setwebproxystate Wi-Fi off | sh",
            "/usr/sbin/networksetup -getwebproxy Wi-Fi",
            "sudo /usr/sbin/networksetup -setdnsservers Wi-Fi 1.1.1.1",
        ] {
            assert!(validate_network_admin_commands(&[bad.to_string()]).is_err(), "应拦截: {bad}");
        }
    }

    #[test]
    fn router_profile_parsers_and_cgnat_topology_from_real_samples() {
        let arp = "? (192.168.1.1) at 5c:c0:a0:11:87:dc on en0 ifscope [ethernet]";
        let mac = parse_arp_mac(arp).unwrap();
        assert_eq!(mac, "5C:C0:A0:11:87:DC");

        let html_sample = "<html><head><link href=\"Cuscss/login.css\" rel=\"stylesheet\"/><script src=\"../resource/common/RndSecurityFormat.js\"></script></head></html>";
        assert_eq!(identify_router_vendor(Some(&mac), html_sample), "华为光猫 / 网关");

        // 来自真实环境的 traceroute 输出：第 2 跳 100.82.0.1 属于 CGNAT
        let trace = "traceroute to 223.5.5.5 (223.5.5.5), 4 hops max, 40 byte packets\n 1  192.168.1.1  4.228 ms\n 2  100.82.0.1  5.325 ms\n 3  183.194.120.97  5.377 ms\n";
        let (_h1, h2) = analyze_traceroute_hops(trace, "192.168.1.1");
        assert_eq!(h2.as_deref(), Some("100.82.0.1"));
        let (title, detail, advice, is_cg) = classify_broadband_topology("192.168.1.1", h2.as_deref(), Some("183.193.129.210"), None);
        assert!(title.contains("CGNAT"));
        assert!(is_cg);
        assert!(detail.contains("100.82.0.1"));
        assert!(advice.contains("10086"));

        // 双重 NAT 与公网直连场景
        assert!(classify_broadband_topology("192.168.1.1", Some("192.168.0.1"), Some("1.2.3.4"), None).2.contains("桥接"));
        let (pub_t, _, _, pub_cg) = classify_broadband_topology("192.168.1.1", Some("183.192.1.1"), Some("183.192.1.50"), None);
        assert!(pub_t.contains("公网直连"));
        assert!(!pub_cg);

        assert_eq!(parse_scutil_first_dns("resolver #1\n  nameserver[0] : fe80::1%en0\n  nameserver[1] : 192.168.1.1\n").as_deref(), Some("192.168.1.1"));
    }
}


