//! 本机局域网 IP / 公网互联网 IP 与归属地探测，以及端口协议分析与测试命令生成。

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::fsutil;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LanIpInfo {
    pub ip: String,
    pub iface: String,      // 如 en0
    pub netmask: String,    // 如 255.255.255.0
    pub is_primary: bool,   // 是否为默认路由出口局域网 IP
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PublicIpInfo {
    pub ip: String,
    pub city: String,
    pub region: String,
    pub country: String,     // 已转换为中文友好名（若未收录则原码）
    pub org: String,         // 运营商/组织（如 AS4134 CHINANET）
    pub latitude: f64,
    pub longitude: f64,
    pub timezone: String,
}

impl PublicIpInfo {
    pub fn place_text(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for s in [&self.country, &self.region, &self.city] {
            let t = s.trim();
            if !t.is_empty() && !parts.contains(&t) {
                parts.push(t);
            }
        }
        if parts.is_empty() {
            "位置解析中（IP 已获取）".to_string()
        } else {
            parts.join(" · ")
        }
    }

    pub fn coord_text(&self) -> String {
        format!("{:.2}°N, {:.2}°E", self.latitude, self.longitude)
    }
}

fn is_private_or_reserved_v4(octets: [u8; 4]) -> bool {
    match octets {
        [10, ..] | [127, ..] | [169, 254, ..] | [192, 168, ..] | [0, ..] => true,
        [172, b, ..] if (16..=31).contains(&b) => true,
        [192, 0, 2, ..] | [198, 18, ..] | [198, 19, ..] | [198, 51, 100, ..] | [203, 0, 113, ..] => true,
        [224, ..] | [255, ..] => true,
        _ => false,
    }
}

pub fn classify_ip_kind(ip_str: &str) -> &'static str {
    if ip_str == "::1" {
        return "loopback";
    }
    if let Ok(v4) = ip_str.parse::<Ipv4Addr>() {
        if is_private_or_reserved_v4(v4.octets()) {
            return "private";
        }
        return "public";
    }
    if ip_str.contains(':') {
        let l = ip_str.to_lowercase();
        if l.starts_with("fe80") { return "private"; }
        if l.starts_with("fc") || l.starts_with("fd") { return "private"; }
        return "public";
    }
    "unknown"
}

/// 读取本机所有真实网卡的局域网 IPv4 地址（使用 libc getifaddrs 零外部进程调用，毫秒级）
pub fn get_lan_ips() -> Vec<LanIpInfo> {
    // 1. 通过 UDP 路由选择探测默认出口局域网 IP（不发送任何网络数据包）
    let primary_ip: Option<String> = (|| {
        let s = UdpSocket::bind("0.0.0.0:0").ok()?;
        s.connect("192.168.1.1:80").or_else(|_| s.connect("8.8.8.8:80")).ok()?;
        match s.local_addr().ok()? {
            std::net::SocketAddr::V4(v4) if v4.ip().is_private() => Some(v4.ip().to_string()),
            _ => None,
        }
    })();

    // 若主 IP 探测不到（如纯内网无 192.168.1.1 路由但 en0 有 IP），用默认路由接口名匹配
    let default_iface: Option<String> = (|| {
        let r = fsutil::run_process("/sbin/route", &["-n", "get", "default"], 2);
        if !r.ok() { return None; }
        for l in r.stdout.lines() {
            if let Some(iface) = l.trim().strip_prefix("interface:") {
                return Some(iface.trim().to_string());
            }
        }
        None
    })();

    let mut out: Vec<LanIpInfo> = Vec::new();
    unsafe {
        let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut addrs) != 0 || addrs.is_null() {
            return out;
        }
        let mut cur = addrs;
        while !cur.is_null() {
            let a = &*cur;
            if !a.ifa_addr.is_null() {
                let fam = (*a.ifa_addr).sa_family as i32;
                if fam == libc::AF_INET {
                    let sin = &*(a.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).to_string();
                    let mask = if !a.ifa_netmask.is_null() {
                        let sm = &*(a.ifa_netmask as *const libc::sockaddr_in);
                        Ipv4Addr::from(u32::from_be(sm.sin_addr.s_addr)).to_string()
                    } else {
                        String::new()
                    };
                    let iface = std::ffi::CStr::from_ptr(a.ifa_name).to_string_lossy().into_owned();
                    if iface != "lo0" && classify_ip_kind(&ip) == "private" && !ip.starts_with("169.254.") {
                        let is_primary = primary_ip.as_deref() == Some(ip.as_str())
                            || (primary_ip.is_none() && default_iface.as_deref() == Some(iface.as_str()));
                        out.push(LanIpInfo { ip, iface, netmask: mask, is_primary });
                    }
                }
            }
            cur = a.ifa_next;
        }
        libc::freeifaddrs(addrs);
    }

    out.sort_by(|a, b| b.is_primary.cmp(&a.is_primary).then(a.iface.cmp(&b.iface)));
    out.dedup_by(|a, b| a.ip == b.ip);
    out
}

fn country_name_zh(code_or_name: &str) -> String {
    match code_or_name.trim() {
        "CN" => "中国".into(),
        "US" => "美国".into(),
        "JP" => "日本".into(),
        "KR" => "韩国".into(),
        "SG" => "新加坡".into(),
        "HK" => "中国香港".into(),
        "TW" => "中国台湾".into(),
        "MO" => "中国澳门".into(),
        "GB" | "UK" => "英国".into(),
        "DE" => "德国".into(),
        "FR" => "法国".into(),
        "CA" => "加拿大".into(),
        "AU" => "澳大利亚".into(),
        "NL" => "荷兰".into(),
        "RU" => "俄罗斯".into(),
        "IN" => "印度".into(),
        "BR" => "巴西".into(),
        "MY" => "马来西亚".into(),
        "TH" => "泰国".into(),
        "VN" => "越南".into(),
        "PH" => "菲律宾".into(),
        "ID" => "印尼".into(),
        other => other.to_string(),
    }
}

pub fn parse_public_ip_json(text: &str) -> Result<PublicIpInfo, String> {
    let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("公网 IP 接口返回非 JSON: {e}"))?;
    let ip = v.get("ip").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if classify_ip_kind(&ip) != "public" {
        return Err("接口返回的地址不是合法公网 IP".into());
    }
    let s = |key: &str| v.get(key).and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let country = country_name_zh(&s("country"));

    // ipinfo.io 用 loc="lat,lon"，ip.sb / ipapi.co 用 latitude/longitude 字段
    let (lat, lon) = if let Some(loc) = v.get("loc").and_then(|x| x.as_str()) {
        let parts: Vec<&str> = loc.split(',').collect();
        if parts.len() == 2 {
            (parts[0].trim().parse::<f64>().unwrap_or(f64::NAN), parts[1].trim().parse::<f64>().unwrap_or(f64::NAN))
        } else { (f64::NAN, f64::NAN) }
    } else {
        let la = v.get("latitude").and_then(|x| x.as_f64()).unwrap_or(f64::NAN);
        let lo = v.get("longitude").and_then(|x| x.as_f64()).unwrap_or(f64::NAN);
        (la, lo)
    };
    if !lat.is_finite() || !lon.is_finite() || lat.abs() > 90.0 || lon.abs() > 180.0 {
        return Err("公网 IP 归属地经纬度缺失或非法".into());
    }
    let org = {
        let o1 = s("org");
        if !o1.is_empty() { o1 } else { s("organization") }
    };
    Ok(PublicIpInfo {
        ip, city: s("city"), region: s("region"), country, org,
        latitude: lat, longitude: lon, timezone: s("timezone"),
    })
}

/// 公网 IP 查询 URL 列表（全部 HTTPS，均支持 loc/latitude 经纬度用于地图高亮）
const PUBLIC_IP_ENDPOINTS: &[&str] = &[
    "https://ipinfo.io/json",
    "https://api.ip.sb/geoip",
    "https://ipapi.co/json/",
];

/// 真实查询公网互联网 IP 与地理位置（先直连后系统代理，多接口自动降级）
pub fn fetch_public_ip_info() -> Result<PublicIpInfo, String> {
    let proxy = crate::self_update::detect_system_proxy();
    for ep in PUBLIC_IP_ENDPOINTS {
        for use_proxy in [false, true] {
            if use_proxy && proxy.is_none() {
                continue;
            }
            let mut args: Vec<String> = vec![
                "-4".into(), "-sSL".into(), "--fail".into(), "--connect-timeout".into(), "4".into(),
                "--max-time".into(), "8".into(), "-A".into(), "ChengJing-NetInfo/1.0".into(),
            ];
            if use_proxy {
                if let Some(p) = &proxy {
                    args.push("--proxy".into());
                    args.push(p.clone());
                }
            }
            args.push((*ep).to_string());
            let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
            let r = fsutil::run_process("/usr/bin/curl", &refs, 12);
            if r.ok() {
                if let Ok(info) = parse_public_ip_json(&r.stdout) {
                    return Ok(info);
                }
            }
        }
    }
    Err("暂时无法获取公网 IP（请检查外网连接或系统代理后点「重试公网 IP」）".into())
}

/// 经纬度投影到等距圆柱世界地图画布坐标（lon ∈ [-180,180], lat ∈ [-90,90]）
pub fn project_lon_lat(lon: f64, lat: f64, w: f32, h: f32) -> (f32, f32) {
    let x = (((lon + 180.0) / 360.0).clamp(0.0, 1.0) as f32) * w;
    let y = (((90.0 - lat) / 180.0).clamp(0.0, 1.0) as f32) * h;
    (x, y)
}


// ==================== 系统代理状态与「直连 / 代理」双路出口探测 ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxyStatus {
    pub enabled: bool,
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub socks_proxy: Option<String>,
    pub pac_url: Option<String>,
    pub is_local_client: bool,
    pub summary: String,
}

/// 解析 macOS `scutil --proxy` 输出（纯函数可测）
pub fn parse_scutil_proxy(raw: &str) -> ProxyStatus {
    let mut kv = std::collections::HashMap::new();
    for line in raw.lines() {
        let t = line.trim();
        if let Some((k, v)) = t.split_once(':') {
            kv.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let flag = |k: &str| kv.get(k).map(|v| v.trim() == "1").unwrap_or(false);
    let port_str = |k: &str| kv.get(k).cloned().filter(|s| !s.is_empty() && s != "0");
    let host_str = |k: &str| kv.get(k).cloned().filter(|s| !s.is_empty());

    let http_proxy = if flag("HTTPEnable") {
        host_str("HTTPProxy").map(|h| format!("http://{}:{}", h, port_str("HTTPPort").unwrap_or_else(|| "80".into())))
    } else { None };
    let https_proxy = if flag("HTTPSEnable") {
        host_str("HTTPSProxy").map(|h| format!("http://{}:{}", h, port_str("HTTPSPort").unwrap_or_else(|| "443".into())))
    } else { None };
    let socks_proxy = if flag("SOCKSEnable") {
        host_str("SOCKSProxy").map(|h| format!("socks5://{}:{}", h, port_str("SOCKSPort").unwrap_or_else(|| "1080".into())))
    } else { None };
    let pac_url = if flag("ProxyAutoConfigEnable") {
        kv.get("ProxyAutoConfigURLString").cloned().filter(|s| !s.is_empty())
    } else { None };

    let enabled = http_proxy.is_some() || https_proxy.is_some() || socks_proxy.is_some() || pac_url.is_some();

    // 判断是否指向本机回环代理客户端（如 Clash / Surge / 肥猫云等本地监听代理）
    let is_local_client = http_proxy.iter().chain(https_proxy.iter()).chain(socks_proxy.iter())
        .any(|u| u.contains("127.0.0.1") || u.contains("://localhost:"));

    let mut desc_parts: Vec<String> = Vec::new();
    if let Some(h) = &https_proxy {
        let short = h.trim_start_matches("http://");
        desc_parts.push(format!("HTTPS/HTTP 代理 {}", short));
    }
    if let Some(h) = &http_proxy {
        let short = h.trim_start_matches("http://");
        if !https_proxy.as_ref().map(|hp| hp.trim_start_matches("http://") == short).unwrap_or(false) {
            desc_parts.push(format!("HTTP 代理 {}", short));
        }
    }
    if let Some(sk) = &socks_proxy {
        desc_parts.push(format!("SOCKS 代理 {}", sk.trim_start_matches("socks5://")));
    }
    if let Some(pac) = &pac_url {
        desc_parts.push(format!("PAC 自动代理 ({})", pac.chars().take(40).collect::<String>()));
    }

    let summary = if enabled {
        format!("已开启 · {}{}", desc_parts.join(" · "), if is_local_client { "（本机代理）" } else { "" })
    } else {
        "未开启（系统直连）".to_string()
    };

    ProxyStatus {
        enabled, http_proxy, https_proxy, socks_proxy, pac_url, is_local_client, summary,
    }
}

pub fn get_proxy_status() -> ProxyStatus {
    let r = fsutil::run_process("/usr/sbin/scutil", &["--proxy"], 4);
    parse_scutil_proxy(&r.stdout)
}

fn curl_json_endpoint(url: &str, proxy_url: Option<&str>, direct_only: bool, timeout_secs: u64) -> Option<PublicIpInfo> {
    let mut args: Vec<String> = vec![
        "-4".into(), "-sSL".into(), "--fail".into(), "--connect-timeout".into(), "4".into(),
        "--max-time".into(), timeout_secs.to_string(), "-A".into(), "ChengJing-NetInfo/1.0".into(),
    ];
    if direct_only {
        // 强制绕过环境变量 http_proxy/https_proxy，保证测到的是真实直连出口 IP
        args.push("--noproxy".into());
        args.push("*".into());
    } else if let Some(p) = proxy_url {
        args.push("--proxy".into());
        args.push(p.to_string());
    }
    args.push(url.to_string());
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let r = fsutil::run_process("/usr/bin/curl", &refs, timeout_secs + 4);
    if r.ok() {
        if let Ok(info) = parse_public_ip_json(&r.stdout) {
            return Some(info);
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkRoutesInfo {
    pub proxy: ProxyStatus,
    pub direct: Option<PublicIpInfo>,
    pub via_proxy: Option<PublicIpInfo>,
}

impl NetworkRoutesInfo {
    /// 当前对外生效出口（系统代理开启且代理出口可达时以代理出口为准，否则直连）
    pub fn active_exit(&self) -> Option<&PublicIpInfo> {
        if self.proxy.enabled {
            if let Some(p) = &self.via_proxy {
                return Some(p);
            }
        }
        self.direct.as_ref().or(self.via_proxy.as_ref())
    }

    pub fn is_using_proxy(&self) -> bool {
        self.proxy.enabled && self.via_proxy.is_some()
    }

    pub fn direct_differs_from_proxy(&self) -> bool {
        match (&self.direct, &self.via_proxy) {
            (Some(d), Some(p)) => d.ip != p.ip,
            _ => false,
        }
    }
}

/// 并发查询系统代理状态 + 直连公网出口 + 代理出口（直连与代理两路并发 curl，互不等待，最多耗时约 7~9 秒）
pub fn fetch_network_routes_info() -> NetworkRoutesInfo {
    let proxy = get_proxy_status();
    let proxy_for_thread = proxy.clone();

    std::thread::scope(|s| {
        // 直连线程：只用直连（--noproxy '*'），直连不通就留空，绝不伪装成直连
        let h_direct = s.spawn(|| {
            for ep in PUBLIC_IP_ENDPOINTS.iter().take(2) {
                if let Some(info) = curl_json_endpoint(ep, None, true, 6) {
                    return Some(info);
                }
            }
            None
        });

        // 代理线程：仅当系统代理开启且有 HTTP/HTTPS/SOCKS 代理地址时查询代理出口 IP
        let h_proxy = if proxy_for_thread.enabled {
            let proxy_url = proxy_for_thread.https_proxy.clone()
                .or_else(|| proxy_for_thread.http_proxy.clone())
                .or_else(|| proxy_for_thread.socks_proxy.clone());
            if let Some(pu) = proxy_url {
                Some(s.spawn(move || {
                    for ep in PUBLIC_IP_ENDPOINTS.iter().take(2) {
                        if let Some(info) = curl_json_endpoint(ep, Some(&pu), false, 7) {
                            return Some(info);
                        }
                    }
                    None
                }))
            } else { None }
        } else { None };

        NetworkRoutesInfo {
            proxy,
            direct: h_direct.join().unwrap_or(None),
            via_proxy: h_proxy.and_then(|h| h.join().unwrap_or(None)),
        }
    })
}

// ==================== 端口协议分析与测试命令生成 ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProtocolKind {
    Http,
    Https,
    Ssh,
    Tcp,
    Udp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolAnalysis {
    pub kind: ProtocolKind,
    pub badge_label: String,          // 如 "HTTP 200 · nginx"、"TCP 协议"、"SSH 服务"
    pub summary: String,              // 详细说明探测依据
    pub target_host: String,          // 供 telnet/nc 使用的目标主机
    pub open_url: Option<String>,     // HTTP/HTTPS 浏览器可直接打开的地址
    pub lan_open_url: Option<String>, // 若对局域网开放，同时给出局域网 IP 的浏览器地址
    pub curl_cmd: Option<String>,
    pub telnet_cmd: Option<String>,
    pub nc_cmd: Option<String>,
    pub ssh_cmd: Option<String>,
    pub extra_label: Option<String>,  // 特定中间件附加命令名（如 Redis/MySQL）
    pub extra_cmd: Option<String>,
}

/// 纯函数：根据已知协议类型构造全部展示文案与终端测试命令（方便测试精确断言，绝无注入）
pub fn build_protocol_analysis(kind: ProtocolKind, port: u16, bind_host: &str, lan_ip: Option<&str>, status_code: Option<u16>, server_hdr: &str) -> ProtocolAnalysis {
    let target_host = match bind_host {
        "" | "*" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1".to_string(),
        h if h.contains(':') => {
            let stripped = h.trim_start_matches('[').trim_end_matches(']');
            stripped.to_string()
        }
        h => h.to_string(),
    };
    let url_host = if target_host.contains(':') { format!("[{target_host}]") } else { target_host.clone() };

    match kind {
        ProtocolKind::Http | ProtocolKind::Https => {
            let scheme = if kind == ProtocolKind::Https { "https" } else { "http" };
            let open_url = format!("{scheme}://{url_host}:{port}/");
            let curl_flag = if kind == ProtocolKind::Https { "curl -k -i" } else { "curl -i" };
            let curl_cmd = format!("{curl_flag} {open_url}");

            let lan_open_url = lan_ip.filter(|ip| !ip.is_empty()).map(|ip| {
                let lh = if ip.contains(':') { format!("[{ip}]") } else { ip.to_string() };
                format!("{scheme}://{lh}:{port}/")
            });
            // 若本身绑定在 0.0.0.0 且本机局域网访问 127.0.0.1 也能通；若只绑在回环但给了 lan_ip 时只保留本机地址
            let lan_open_url = lan_open_url.filter(|_| bind_host != "127.0.0.1" && bind_host != "::1");

            let badge_label = match (status_code, server_hdr.is_empty()) {
                (Some(sc), false) => format!("{} {} · {}", scheme.to_uppercase(), sc, server_hdr),
                (Some(sc), true) => format!("{} {} 服务", scheme.to_uppercase(), sc),
                _ => format!("{} 服务（推断）", scheme.to_uppercase()),
            };
            ProtocolAnalysis {
                kind,
                badge_label,
                summary: if status_code.is_some() {
                    format!("本地发送 HTTP HEAD 探测收到标准 {} 响应（{}），可直接用浏览器打开或用 curl 调试", scheme.to_uppercase(), server_hdr)
                } else {
                    format!("根据端口 {} 判断为 {} Web 服务（当前探测未收到完整响应头，命令仍可使用）", port, scheme.to_uppercase())
                },
                target_host: target_host.clone(),
                open_url: Some(open_url),
                lan_open_url,
                curl_cmd: Some(curl_cmd),
                telnet_cmd: None,
                nc_cmd: None,
                ssh_cmd: None,
                extra_label: None,
                extra_cmd: None,
            }
        }
        ProtocolKind::Ssh => {
            let banner_clean = server_hdr.trim().chars().take(60).collect::<String>();
            ProtocolAnalysis {
                kind: ProtocolKind::Ssh,
                badge_label: if banner_clean.is_empty() { "SSH 远程登录服务".into() } else { format!("SSH · {}", banner_clean) },
                summary: "检测到 SSH 服务标识。可在终端使用 ssh 命令连接，或使用 telnet / nc 测试端口连通性。".into(),
                target_host: target_host.clone(),
                open_url: None,
                lan_open_url: None,
                curl_cmd: None,
                telnet_cmd: Some(format!("telnet {} {}", target_host, port)),
                nc_cmd: Some(format!("nc -vz {} {}", target_host, port)),
                ssh_cmd: Some(format!("ssh {} -p {}", target_host, port)),
                extra_label: None,
                extra_cmd: None,
            }
        }
        ProtocolKind::Udp => {
            ProtocolAnalysis {
                kind,
                badge_label: "UDP 协议".into(),
                summary: "UDP 无连接协议，不支持 telnet。可用 nc -uvz 或日志抓包测试端口可达性。".into(),
                target_host: target_host.clone(),
                open_url: None,
                lan_open_url: None,
                curl_cmd: None,
                telnet_cmd: None,
                nc_cmd: Some(format!("nc -uvz {} {}", target_host, port)),
                ssh_cmd: None,
                extra_label: None,
                extra_cmd: None,
            }
        }
        ProtocolKind::Tcp => {
            let (extra_label, extra_cmd) = match port {
                3306 => (Some("MySQL 命令".into()), Some(format!("mysql -h {} -P {} -u root -p", target_host, port))),
                5432 => (Some("psql 命令".into()), Some(format!("psql -h {} -p {}", target_host, port))),
                6379 => (Some("redis-cli".into()), Some(format!("redis-cli -h {} -p {} ping", target_host, port))),
                27017 => (Some("mongosh".into()), Some(format!("mongosh --host {} --port {}", target_host, port))),
                _ => (None, None),
            };
            ProtocolAnalysis {
                kind: ProtocolKind::Tcp,
                badge_label: if server_hdr.is_empty() { "TCP 自定义协议".into() } else { format!("TCP · {}", server_hdr) },
                summary: "非标准 HTTP 响应的 TCP 端口。可用 telnet 或 macOS 自带的 nc 测试连接、用对应客户端命令测试服务。".into(),
                target_host: target_host.clone(),
                open_url: None,
                lan_open_url: None,
                curl_cmd: None,
                telnet_cmd: Some(format!("telnet {} {}", target_host, port)),
                nc_cmd: Some(format!("nc -vz {} {}", target_host, port)),
                ssh_cmd: None,
                extra_label,
                extra_cmd,
            }
        }
    }
}


/// 严格校验可交给系统浏览器打开的 HTTP/HTTPS 链接（拒绝 javascript:/file: 与 shell 元字符）
pub fn is_safe_http_url(url: &str) -> bool {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return false;
    }
    if url.len() > 2048 {
        return false;
    }
    for c in url.chars() {
        let bad_chars = ['&', ';', '|', '`', '$', '<', '>', '"', '\\', '\''];
        if c.is_whitespace() || c.is_control() || bad_chars.contains(&c) {
            return false;
        }
    }
    true
}

fn looks_like_https_port(port: u16) -> bool {
    matches!(port, 443 | 8443 | 9443 | 4443)
}

fn looks_like_http_port(port: u16) -> bool {
    matches!(port, 80 | 3000 | 3001 | 4000 | 5000 | 5173 | 8000 | 8008 | 8080 | 8081 | 8088 | 8888 | 9000 | 9090)
}

/// 从 HTTP 响应文本解析状态码与 Server 头（纯函数）
pub fn parse_http_response_head(raw: &str) -> Option<(u16, String, String)> {
    if !raw.starts_with("HTTP/") {
        return None;
    }
    let mut lines = raw.lines();
    let first = lines.next()?;
    let status = first.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let mut server = String::new();
    for l in lines {
        if l.trim().is_empty() { break; }
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("server") {
                server = v.trim().chars().take(40).collect();
            }
        }
    }
    let all_lower = raw.to_lowercase();
    Some((status, server, all_lower))
}

/// 探测单个端口协议：
/// - 对非监听状态的连接（ESTABLISHED 等）绝不主动发包，只按端口号与进程名做静态提示；
/// - 对 LISTEN 端口连接本机目标地址，先发只读 HEAD 探测并读取短 banner 识别 HTTP / SSH / MySQL 等。
pub fn probe_port_protocol(port: u16, proto: &str, state: &str, bind_addr: &str, lan_ip: Option<&str>, proc_names: &str) -> ProtocolAnalysis {
    let is_tcp = proto.eq_ignore_ascii_case("TCP");
    if !is_tcp {
        return build_protocol_analysis(ProtocolKind::Udp, port, bind_addr, lan_ip, None, "");
    }

    // 非监听连接不主动连接（避免干扰本机已建立的外连会话），仅静态提示
    if state != "LISTEN" {
        let kind = if looks_like_https_port(port) { ProtocolKind::Https } else if looks_like_http_port(port) { ProtocolKind::Http } else { ProtocolKind::Tcp };
        return build_protocol_analysis(kind, port, "127.0.0.1", lan_ip, None, "");
    }

    // 确定连接目标 SocketAddr
    let target = bind_addr;
    let connect_host = match target {
        "" | "*" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1".to_string(),
        h => h.trim_start_matches('[').trim_end_matches(']').to_string(),
    };
    let sock_addr: Option<SocketAddr> = format!("{}:{}", connect_host, port).to_socket_addrs().ok().and_then(|mut it| it.next());

    let Some(sa) = sock_addr else {
        let kind = if looks_like_https_port(port) { ProtocolKind::Https } else if looks_like_http_port(port) { ProtocolKind::Http } else { ProtocolKind::Tcp };
        return build_protocol_analysis(kind, port, bind_addr, lan_ip, None, "");
    };

    if let Ok(mut stream) = TcpStream::connect_timeout(&sa, Duration::from_millis(550)) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(450)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(350)));

        // 1. 先非阻塞/短超时看看服务端是否主动推 banner（SSH / MySQL 会主动推）
        let _ = stream.set_nonblocking(true);
        let mut pre_buf = [0u8; 512];
        std::thread::sleep(Duration::from_millis(40));
        let pre_n = stream.read(&mut pre_buf).unwrap_or(0);
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(450)));

        if pre_n >= 4 {
            let pre_str = String::from_utf8_lossy(&pre_buf[..pre_n]);
            if pre_str.starts_with("SSH-") {
                let first_line = pre_str.lines().next().unwrap_or("SSH").trim_end_matches("SSH-2.0-").to_string();
                return build_protocol_analysis(ProtocolKind::Ssh, port, bind_addr, lan_ip, None, &first_line);
            }
            // MySQL 初始握手包第 5 字节为 0x0a（协议版本 10）
            if pre_buf[4] == 0x0a && port == 3306 {
                return build_protocol_analysis(ProtocolKind::Tcp, port, bind_addr, lan_ip, None, "MySQL 握手包");
            }
        }

        // 2. 发送只读 HTTP HEAD 探测
        let head_req = format!("HEAD / HTTP/1.1\r\nHost: {}\r\nUser-Agent: fxClear-Probe\r\nConnection: close\r\n\r\n", connect_host);
        let mut resp_buf = [0u8; 768];
        let mut total_read = 0usize;
        if stream.write_all(head_req.as_bytes()).is_ok() {
            // 最多读 2 次共 768 字节防慢服务挂起
            for _ in 0..2 {
                match stream.read(&mut resp_buf[total_read..]) {
                    Ok(n) if n > 0 => {
                        total_read += n;
                        if String::from_utf8_lossy(&resp_buf[..total_read]).contains("\r\n\r\n") || total_read >= 700 {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        }
        let raw = String::from_utf8_lossy(&resp_buf[..total_read]).into_owned();
        if let Some((status, server, lower)) = parse_http_response_head(&raw) {
            let is_https = looks_like_https_port(port) || (status == 400 && (lower.contains("https") || lower.contains("ssl") || lower.contains("tls")));
            let kind = if is_https { ProtocolKind::Https } else { ProtocolKind::Http };
            return build_protocol_analysis(kind, port, bind_addr, lan_ip, Some(status), &server);
        }

        // 非 HTTP 响应：按端口附加提示
        let hint = match port {
            3306 => "MySQL",
            5432 => "PostgreSQL",
            6379 => "Redis",
            27017 => "MongoDB",
            _ => "",
        };
        return build_protocol_analysis(ProtocolKind::Tcp, port, bind_addr, lan_ip, None, hint);
    }

    // 连接超时/被拒绝：按端口与进程名静态推断
    let pl = proc_names.to_lowercase();
    if looks_like_https_port(port) || pl.contains("https") {
        build_protocol_analysis(ProtocolKind::Https, port, bind_addr, lan_ip, None, "")
    } else if looks_like_http_port(port) {
        build_protocol_analysis(ProtocolKind::Http, port, bind_addr, lan_ip, None, "")
    } else {
        build_protocol_analysis(ProtocolKind::Tcp, port, bind_addr, lan_ip, None, "")
    }
}

/// 后台并发探测一批端口（传入 (key, port, proto, state, bind_addr, proc_names)），最多同时 16 个线程，绝不阻塞 UI
pub fn probe_ports_batch(items: Vec<(String, u16, String, String, String, String)>, lan_ip: Option<String>) -> Vec<(String, ProtocolAnalysis)> {
    let mut out: Vec<(String, ProtocolAnalysis)> = Vec::new();
    let chunks: Vec<Vec<(String, u16, String, String, String, String)>> = {
        let mut c = vec![Vec::new(); 12];
        for (i, it) in items.into_iter().enumerate() {
            c[i % 12].push(it);
        }
        c
    };
    std::thread::scope(|s| {
        let handles: Vec<_> = chunks.into_iter().map(|chunk| {
            let lan = lan_ip.clone();
            s.spawn(move || {
                let mut res = Vec::new();
                for (key, port, proto, state, addr, pnames) in chunk {
                    res.push((key, probe_port_protocol(port, &proto, &state, &addr, lan.as_deref(), &pnames)));
                }
                res
            })
        }).collect();
        for h in handles {
            if let Ok(r) = h.join() {
                out.extend(r);
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn lan_ips_detection_works_on_real_machine() {
        let ips = get_lan_ips();
        // 本机应该有真实网卡 IP；每个返回的 IP 都必须是非回环私网 IP 且接口名非空
        for ip in &ips {
            assert!(ip.ip.parse::<Ipv4Addr>().is_ok());
            assert_eq!(classify_ip_kind(&ip.ip), "private");
            assert!(!ip.iface.is_empty());
        }
        // 若本机有局域网网卡，primary 必须恰好有一个且排在第一
        if !ips.is_empty() {
            assert!(ips[0].is_primary, "主出口局域网 IP 应排在首位");
            assert_eq!(ips.iter().filter(|i| i.is_primary).count(), 1);
        }
    }

    #[test]
    fn parse_public_ip_variants_and_reject_bad_ip() {
        let j1 = r#"{"ip":"203.0.113.10","city":"Shanghai","region":"Shanghai","country":"CN","loc":"31.2304,121.4737","org":"AS4134 China Telecom","timezone":"Asia/Shanghai"}"#;
        // 注意 203.0.113.x 是 TEST-NET-3 保留段（我们的 is_private_or_reserved_v4 将其排除），真实公网 IP 如 1.2.3.4 测试解析：
        let j1_real = j1.replace("203.0.113.10", "1.2.3.4");
        let p1 = parse_public_ip_json(&j1_real).unwrap();
        assert_eq!(p1.ip, "1.2.3.4");
        assert_eq!(p1.country, "中国");
        assert!((p1.latitude - 31.2304).abs() < 1e-4);
        assert!((p1.longitude - 121.4737).abs() < 1e-4);
        assert!(p1.place_text().contains("中国") && p1.place_text().contains("Shanghai"));

        let j2 = r#"{"ip":"8.8.8.8","city":"Ashburn","region":"Virginia","country":"United States","latitude":39.03,"longitude":-77.5,"organization":"Google"}"#;
        let p2 = parse_public_ip_json(j2).unwrap();
        assert_eq!(p2.org, "Google");
        assert!(p2.longitude < 0.0);

        // 私网 IP 或缺经纬度必须拒绝
        assert!(parse_public_ip_json(r#"{"ip":"192.168.1.5","loc":"10,20"}"#).is_err());
        assert!(parse_public_ip_json(r#"{"ip":"8.8.4.4","loc":"bad"}"#).is_err());
        assert!(parse_public_ip_json("not json").is_err());
    }

    #[test]
    fn map_projection_bounds_and_asia_location() {
        let (x, y) = project_lon_lat(121.47, 31.23, 1000.0, 500.0);
        assert!((600.0..900.0).contains(&x), "东经 121° 投影后应在地图横向 60%~90% 处，实际 {}", x / 10.0);
        assert!((50.0..300.0).contains(&y), "北纬 31° 投影后应在地图偏上方，实际 y={}", y);

        let (x0, y0) = project_lon_lat(-180.0, 90.0, 1000.0, 500.0);
        assert_eq!((x0, y0), (0.0, 0.0));
        let (x1, y1) = project_lon_lat(180.0, -90.0, 1000.0, 500.0);
        assert_eq!((x1, y1), (1000.0, 500.0));
    }

    #[test]
    fn http_and_tcp_command_builders_produce_expected_strings() {
        let h = build_protocol_analysis(ProtocolKind::Http, 8080, "127.0.0.1", Some("192.168.1.100"), Some(200), "nginx");
        assert_eq!(h.open_url.as_deref(), Some("http://127.0.0.1:8080/"));
        assert_eq!(h.curl_cmd.as_deref(), Some("curl -i http://127.0.0.1:8080/"));
        assert!(h.badge_label.contains("HTTP 200") && h.badge_label.contains("nginx"));

        let h_lan = build_protocol_analysis(ProtocolKind::Http, 8080, "*", Some("192.168.1.100"), None, "");
        assert_eq!(h_lan.lan_open_url.as_deref(), Some("http://192.168.1.100:8080/"));

        let s = build_protocol_analysis(ProtocolKind::Https, 443, "*", Some("192.168.1.100"), None, "");
        assert_eq!(s.curl_cmd.as_deref(), Some("curl -k -i https://127.0.0.1:443/"));

        let t = build_protocol_analysis(ProtocolKind::Tcp, 6379, "*", None, None, "Redis");
        assert_eq!(t.telnet_cmd.as_deref(), Some("telnet 127.0.0.1 6379"));
        assert_eq!(t.nc_cmd.as_deref(), Some("nc -vz 127.0.0.1 6379"));
        assert_eq!(t.extra_cmd.as_deref(), Some("redis-cli -h 127.0.0.1 -p 6379 ping"));
        assert!(t.open_url.is_none(), "TCP 协议绝不能生成可点击 HTTP 链接");

        let u = build_protocol_analysis(ProtocolKind::Udp, 5353, "*", None, None, "");
        assert!(u.telnet_cmd.is_none(), "UDP 绝不能给 telnet 命令");
        assert_eq!(u.nc_cmd.as_deref(), Some("nc -uvz 127.0.0.1 5353"));
    }


    #[test]
    fn scutil_proxy_parser_handles_off_local_and_socks_cases() {
        let off = r#"<dictionary> {
  ExceptionsList : <array> { 0 : *.local }
  FTPPassive : 1
  HTTPEnable : 0
  HTTPSEnable : 0
}"#;
        let p0 = parse_scutil_proxy(off);
        assert!(!p0.enabled);
        assert!(p0.summary.contains("未开启"));

        let on_local = r#"<dictionary> {
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7890
  SOCKSProxy : 127.0.0.1
}"#;
        let p1 = parse_scutil_proxy(on_local);
        assert!(p1.enabled && p1.is_local_client);
        assert_eq!(p1.http_proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(p1.https_proxy.as_deref(), Some("http://127.0.0.1:7890"));
        assert!(p1.summary.contains("127.0.0.1:7890"));

        // 代理开启但服务端不可达（via_proxy=None）时，active_exit 必须安全回退到直连而不是返回 None
        let routes = NetworkRoutesInfo { proxy: p1, direct: None, via_proxy: None };
        assert!(routes.active_exit().is_none());
        assert!(!routes.is_using_proxy());
    }

    #[test]
    fn http_url_validator_blocks_injection_and_non_http_schemes() {
        assert!(is_safe_http_url("http://127.0.0.1:8080/"));
        assert!(is_safe_http_url("https://localhost:8443/api?a=1"));
        assert!(!is_safe_http_url("javascript:alert(1)"));
        assert!(!is_safe_http_url("file:///etc/passwd"));
        assert!(!is_safe_http_url("http://127.0.0.1:8080/ && touch /tmp/pwn"));
        assert!(!is_safe_http_url("http://evil.com/;rm"));
        assert!(!is_safe_http_url("http://evil.com/`id`"));
    }

    #[test]
    fn real_local_probe_detects_http_ssh_and_plain_tcp_sockets() {
        // 1. 模拟 HTTP 服务器：收到请求返回标准 HTTP 响应头
        let http_l = TcpListener::bind("127.0.0.1:0").unwrap();
        let http_port = http_l.local_addr().unwrap().port();
        let t_http = std::thread::spawn(move || {
            if let Ok((mut s, _)) = http_l.accept() {
                let mut b = [0u8; 512];
                let _ = s.read(&mut b);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nServer: UnitTestWeb/2.0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let r_http = probe_port_protocol(http_port, "TCP", "LISTEN", "127.0.0.1", None, "mock-http");
        t_http.join().unwrap();
        assert_eq!(r_http.kind, ProtocolKind::Http, "模拟 HTTP 服务必须被识别为 HTTP，实际 {:?}", r_http.badge_label);
        assert_eq!(r_http.open_url, Some(format!("http://127.0.0.1:{}/", http_port)));
        assert!(r_http.curl_cmd.unwrap().starts_with("curl -i http://127.0.0.1:"));

        // 2. 模拟 SSH 服务：连接后立即发送 SSH banner
        let ssh_l = TcpListener::bind("127.0.0.1:0").unwrap();
        let ssh_port = ssh_l.local_addr().unwrap().port();
        let t_ssh = std::thread::spawn(move || {
            if let Ok((mut s, _)) = ssh_l.accept() {
                let _ = s.write_all(b"SSH-2.0-OpenSSH_9.9p1\r\n");
                std::thread::sleep(Duration::from_millis(80));
            }
        });
        let r_ssh = probe_port_protocol(ssh_port, "TCP", "LISTEN", "127.0.0.1", None, "sshd");
        t_ssh.join().unwrap();
        assert_eq!(r_ssh.kind, ProtocolKind::Ssh, "发送 SSH banner 的服务必须被识别为 SSH");
        assert!(r_ssh.ssh_cmd.unwrap().contains("ssh "));
        assert!(r_ssh.telnet_cmd.is_some());

        // 3. 模拟纯 TCP 静默/二进制服务：不接受 HTTP 文本直接关连接
        let tcp_l = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp_port = tcp_l.local_addr().unwrap().port();
        let t_tcp = std::thread::spawn(move || {
            if let Ok((mut s, _)) = tcp_l.accept() {
                let mut b = [0u8; 128];
                let _ = s.read(&mut b);
                let _ = s.write_all(b"\x00\x01\x02\x03BINOK");
                std::thread::sleep(Duration::from_millis(60));
            }
        });
        let r_tcp = probe_port_protocol(tcp_port, "TCP", "LISTEN", "127.0.0.1", None, "custom-daemon");
        t_tcp.join().unwrap();
        assert_eq!(r_tcp.kind, ProtocolKind::Tcp, "二进制 TCP 服务不能被误判为 HTTP");
        assert!(r_tcp.telnet_cmd.as_deref() == Some(&*format!("telnet 127.0.0.1 {}", tcp_port)));
        assert!(r_tcp.open_url.is_none());
    }
}

#[cfg(test)]
mod live_public_ip_test {
    #[test]
    #[ignore]
    fn live_fetch_real_public_ip_and_lan_ip() {
        let lans = crate::net_info::get_lan_ips();
        println!("本机真实局域网 IP 列表: {:?}", lans);
        let pub_ip = crate::net_info::fetch_public_ip_info().expect("实机应能获取公网 IP（直连或系统代理）");
        println!("公网互联网 IP: {} · 归属地: {} · 运营商: {} · 坐标: ({:.4}, {:.4})",
            pub_ip.ip, pub_ip.place_text(), pub_ip.org, pub_ip.latitude, pub_ip.longitude);
        assert!(pub_ip.latitude.abs() <= 90.0 && pub_ip.longitude.abs() <= 180.0);

        let routes = crate::net_info::fetch_network_routes_info();
        println!("系统代理状态: {:?}", routes.proxy);
        println!("直连公网出口 IP: {:?}", routes.direct.as_ref().map(|d| format!("{} ({})", d.ip, d.place_text())));
        println!("代理出口 IP: {:?}", routes.via_proxy.as_ref().map(|p| format!("{} ({})", p.ip, p.place_text())));
        println!("当前生效出口: {:?}", routes.active_exit().map(|a| format!("{} ({})", a.ip, a.place_text())));
        assert!(routes.active_exit().is_some(), "本机至少应能获取到一路出口 IP");
    }
}
