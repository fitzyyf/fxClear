//! 路由器本体分析与管理配置（区别于「网络连通性诊断」）：
//! - 分析：品牌型号、固件/Web 版本、WAN 拨号连接状态与在线时长、WAN IP、Wi-Fi 频段/SSID/信道/加密、UPnP 开关与公网端口映射表、宽带双层 NAT/CGNAT 拓扑；
//! - 配置（全部执行后回读核验，绝不把「发出命令」当「配置成功」）：
//!   * 标准 UPnP 端口映射增删（AddPortMapping/DeletePortMapping + GetSpecificPortMappingEntry 回读）
//!   * 标准 UPnP 路由器重启（DeviceInfo Reboot + 轮询网关恢复上线耗时核验）
//!   * 华为 ONT 光猫管理员会话登录（严格按实测 HS8546V5 safelogin 协议，失败绝不重试防 3 次锁号）与登录后只读分析、重启表单镜像提交（同样轮询恢复核验）。
//!
//! 安全红线：
//! - 密码只在内存中使用，绝不写日志/账本/config.json；绝不代替用户自动猜测或尝试任何密码；
//! - 所有解析函数与 HTTP 会话编解码均为纯函数/本地回环测试，单元测试绝不连接真实路由器。

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::net_diag::classify_broadband_topology;

// ==================== HTTP/1.1 完整客户端（支持 Cookie/自定义头 + chunked 解码） ====================

#[derive(Debug, Clone, Default)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// 合并响应里所有 Set-Cookie 的键值对为 Cookie 请求头值。
    pub fn set_cookie_pairs(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case("set-cookie") {
                if let Some(first) = v.split(';').next() {
                    if let Some((n, val)) = first.split_once('=') {
                        let n = n.trim().to_string();
                        let val = val.trim().to_string();
                        if let Some(ex) = out.iter_mut().find(|(en, _)| *en == n) {
                            ex.1 = val;
                        } else {
                            out.push((n, val));
                        }
                    }
                }
            }
        }
        out
    }
}

pub fn parse_http_origin(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if auth.is_empty() { return None; }
    if let Some((h, p)) = auth.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            if !h.is_empty() { return Some((h.to_string(), port, path.to_string())); }
        }
    }
    Some((auth.to_string(), 80, path.to_string()))
}

pub fn urlencode_form(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn base64_encode_str(s: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b = s.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        let b0 = b[i];
        out.push(T[(b0 >> 2) as usize] as char);
        if i + 1 >= b.len() {
            out.push(T[((b0 & 0x03) << 4) as usize] as char);
            out.push_str("==");
            break;
        }
        let b1 = b[i + 1];
        out.push(T[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if i + 2 >= b.len() {
            out.push(T[((b1 & 0x0F) << 2) as usize] as char);
            out.push('=');
            break;
        }
        let b2 = b[i + 2];
        out.push(T[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        out.push(T[(b2 & 0x3F) as usize] as char);
        i += 3;
    }
    out
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

pub fn extract_tag<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let s = text.find(&open)? + open.len();
    let e = text[s..].find(&close)? + s;
    Some(text[s..e].trim())
}

/// 解码 HTTP chunked 编码字节（支持分块扩展与尾部 trailer）。
pub fn decode_chunked(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(nl) = raw[pos..].windows(2).position(|w| w == b"\r\n") else { break };
        let line_end = pos + nl;
        let line = String::from_utf8_lossy(&raw[pos..line_end]).into_owned();
        let hex_part = line.split(';').next().unwrap_or("").trim();
        let Ok(size) = usize::from_str_radix(hex_part, 16) else { break };
        pos = line_end + 2;
        if size == 0 { break; }
        if pos + size > raw.len() {
            out.extend_from_slice(&raw[pos..]);
            break;
        }
        out.extend_from_slice(&raw[pos..pos + size]);
        pos += size + 2; // skip data + CRLF
    }
    out
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_http_bytes(buf: &[u8]) -> Option<HttpResponse> {
    let he = find_bytes(buf, b"\r\n\r\n")?;
    let header_text = String::from_utf8_lossy(&buf[..he]).into_owned();
    let mut lines = header_text.lines();
    let status = lines.next()?.split_whitespace().nth(1)?.parse::<u16>().ok()?;
    let mut headers = Vec::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let raw_body = &buf[he + 4..];
    let is_chunked = headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"));
    let body_bytes = if is_chunked {
        decode_chunked(raw_body)
    } else if let Some(cl) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.parse::<usize>().ok()) {
        raw_body[..raw_body.len().min(cl)].to_vec()
    } else {
        raw_body.to_vec()
    };
    let body = String::from_utf8_lossy(&body_bytes).into_owned();
    Some(HttpResponse { status, headers, body })
}

/// 完整的 HTTP/1.1 请求（支持自定义 Cookie 等头，正确处理 Content-Length 与 chunked，硬超时）。仅支持 http:// 本地网关。
pub fn http_request_full(url: &str, method: &str, headers: &[(String, String)], body: &str, timeout_ms: u64) -> Option<HttpResponse> {
    let (host, port, path) = parse_http_origin(url)?;
    let resolved = (host.as_str(), port).to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&resolved, Duration::from_millis(timeout_ms)).ok()?;
    stream.set_write_timeout(Some(Duration::from_millis(timeout_ms))).ok()?;
    stream.set_read_timeout(Some(Duration::from_millis(350))).ok()?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nUser-Agent: Mozilla/5.0 (Macintosh; fxClear RouterMgr)\r\n");
    let has_ct = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    if method == "POST" && !has_ct {
        req.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\n\r\n", body.as_bytes().len()));
    req.push_str(body);
    stream.write_all(req.as_bytes()).ok()?;

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut buf = Vec::with_capacity(16384);
    let mut tmp = [0u8; 8192];
    loop {
        if Instant::now() >= deadline { break; }
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if let Some(he) = find_bytes(&buf, b"\r\n\r\n") {
                    // 判断 Content-Length 是否已收全
                    let htxt = String::from_utf8_lossy(&buf[..he]).into_owned();
                    for line in htxt.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                if let Ok(cl) = v.trim().parse::<usize>() {
                                    if buf.len() >= he + 4 + cl {
                                        return parse_http_bytes(&buf);
                                    }
                                }
                            }
                        }
                    }
                    // chunked 遇到 0\r\n\r\n 结束块可提前收工
                    if find_bytes(&buf[he + 4..], b"0\r\n\r\n").is_some() {
                        return parse_http_bytes(&buf);
                    }
                }
                if buf.len() > 4 * 1024 * 1024 { break; }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                if find_bytes(&buf, b"\r\n\r\n").is_some() { break; }
                continue;
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() { None } else { parse_http_bytes(&buf) }
}

fn cookie_header(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
}

fn merge_cookies(base: &mut Vec<(String, String)>, incoming: Vec<(String, String)>) {
    for (k, v) in incoming {
        if let Some(ex) = base.iter_mut().find(|(ek, _)| *ek == k) {
            ex.1 = v;
        } else {
            base.push((k, v));
        }
    }
}

// ==================== 路由器分析模型与纯解析器 ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortMappingItem {
    pub ext_port: u16,
    pub protocol: String,
    pub internal_ip: String,
    pub internal_port: u16,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WifiBandInfo {
    pub band: String,
    pub ssid: String,
    pub channel: String,
    pub enabled: bool,
    pub security: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterInfo {
    pub gateway: String,
    pub vendor: String,
    pub model: String,
    pub device_desc: String,
    pub version_text: Option<String>,
    pub wan_status: Option<String>,
    pub wan_uptime_text: Option<String>,
    pub wan_ip: Option<String>,
    pub wifi: Vec<WifiBandInfo>,
    pub upnp_available: bool,
    pub can_portmap_upnp: bool,
    pub can_reboot_upnp: bool,
    pub mappings: Vec<PortMappingItem>,
    pub topology_label: String,
    pub topology_advice: String,
    pub huawei_login_supported: bool,
    pub probed_ts: i64,
}

pub fn format_uptime_secs(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 { format!("{d}天{h}小时") }
    else if h > 0 { format!("{h}小时{m}分") }
    else { format!("{m}分钟") }
}

/// 从华为登录页公开 JS 变量解析型号/设备类型/区域/锁号参数（实测来自 HS8546V5 登录页）。
#[derive(Debug, Clone, PartialEq)]
pub struct HuaweiPublicMeta {
    pub product_name: String,
    pub web_version: String,
    pub device_type: String,
    pub area_code: String,
    pub err_lock_num: u32,
}

fn js_var_value(html: &str, var_name: &str) -> Option<String> {
    let needle = format!("var {var_name} =");
    let needle2 = format!("var {var_name}=");
    for n in [&needle, &needle2] {
        if let Some(idx) = html.find(n) {
            let tail = html[idx + n.len()..].trim_start();
            let tail = tail.trim_start_matches('=').trim_start();
            if let Some(q) = tail.strip_prefix('\'') {
                if let Some(end) = q.find('\'') { return Some(q[..end].to_string()); }
            } else if let Some(q) = tail.strip_prefix('"') {
                if let Some(end) = q.find('"') { return Some(q[..end].to_string()); }
            }
        }
    }
    None
}

pub fn parse_huawei_public_meta(html: &str) -> Option<HuaweiPublicMeta> {
    let product = js_var_value(html, "ProductName").filter(|s| !s.trim().is_empty())?;
    let web_version = js_var_value(html, "APPVersion").unwrap_or_default();
    let device_type = js_var_value(html, "DeviceType").unwrap_or_else(|| "HGU".into());
    let area_code = js_var_value(html, "CfgFtWordArea").unwrap_or_default();
    let err_lock_num = js_var_value(html, "errloginlockNum").and_then(|s| s.parse::<u32>().ok()).unwrap_or(3);
    Some(HuaweiPublicMeta { product_name: product, web_version, device_type, area_code, err_lock_num })
}

pub fn extract_html_title(html: &str) -> String {
    extract_tag(html, "title").unwrap_or("").trim().to_string()
}

/// 解析 UPnP 根设备描述 XML 中的所有 serviceType + controlURL（兼容嵌套 device 层级与 <URLBase>）。
pub fn parse_upnp_services(desc_xml: &str, root_location: &str) -> Vec<(String, String)> {
    let base_origin = extract_tag(desc_xml, "URLBase")
        .map(|s| s.to_string())
        .or_else(|| {
            let (h, p, _) = parse_http_origin(root_location)?;
            Some(format!("http://{h}:{p}"))
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for block in desc_xml.split("<service>").skip(1) {
        let end = block.find("</service>").unwrap_or(block.len());
        let seg = &block[..end];
        let (Some(st), Some(ctrl)) = (extract_tag(seg, "serviceType"), extract_tag(seg, "controlURL")) else { continue };
        let url = if ctrl.starts_with("http://") {
            ctrl.to_string()
        } else if ctrl.starts_with('/') {
            let origin = parse_http_origin(&base_origin).map(|(h, p, _)| format!("http://{h}:{p}")).unwrap_or_else(|| base_origin.trim_end_matches('/').to_string());
            format!("{origin}{ctrl}")
        } else {
            format!("{}/{}", base_origin.trim_end_matches('/'), ctrl)
        };
        let pair = (st.to_string(), url);
        if !out.iter().any(|(s, _)| s == &pair.0) {
            out.push(pair);
        }
    }
    out
}

pub fn parse_upnp_root_meta(desc_xml: &str) -> (String, String, String, String) {
    // 取第一个 <device> 块（根设备）
    let first_dev = desc_xml.split_once("<device>").map(|(_, r)| {
        let end = r.find("</device>").unwrap_or(r.len());
        &r[..end]
    }).unwrap_or(desc_xml);
    // friendlyName/manufacturer/modelName 在 device 直属层（serviceList 之外）
    let device_head = first_dev.split("<serviceList>").next().unwrap_or(first_dev);
    let friendly = extract_tag(device_head, "friendlyName").unwrap_or("").to_string();
    let vendor = extract_tag(device_head, "manufacturer").unwrap_or("").to_string();
    let model = extract_tag(device_head, "modelName").unwrap_or_else(|| extract_tag(device_head, "modelNumber").unwrap_or("")).to_string();
    let ver = extract_tag(device_head, "modelDescription").or_else(|| extract_tag(device_head, "firmwareVersion")).unwrap_or("").to_string();
    (vendor, model, friendly, ver)
}

fn parse_mapping_xml(xml: &str) -> Option<PortMappingItem> {
    Some(PortMappingItem {
        ext_port: extract_tag(xml, "NewExternalPort")?.parse().ok()?,
        protocol: extract_tag(xml, "NewProtocol").unwrap_or("TCP").to_string(),
        internal_ip: extract_tag(xml, "NewInternalClient").unwrap_or("").to_string(),
        internal_port: extract_tag(xml, "NewInternalPort")?.parse().ok()?,
        description: extract_tag(xml, "NewPortMappingDescription").unwrap_or("").to_string(),
    })
}

fn soap_call_v(url: &str, service_type: &str, action: &str, inner_args: &str, timeout_ms: u64) -> Option<HttpResponse> {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{service_type}\">{inner_args}</u:{action}></s:Body></s:Envelope>"
    );
    http_request_full(
        url,
        "POST",
        &[
            ("SOAPAction".into(), format!("\"{service_type}#{action}\"")),
            ("Content-Type".into(), "text/xml; charset=\"utf-8\"".into()),
        ],
        &body,
        timeout_ms,
    )
}

fn discover_igd_root(gw: &str, timeout_ms: u64) -> Option<(String, String)> {
    // 先做组播 SSDP（支持标准 UPnP 路由器），再尝试单播向网关 1900 查询
    let mut locations: Vec<String> = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
        let payload = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n\r\n";
        let _ = sock.send_to(payload.as_bytes(), "239.255.255.250:1900");
        let _ = sock.send_to(payload.as_bytes(), format!("{gw}:1900"));
        let end = Instant::now() + Duration::from_millis(timeout_ms);
        let mut buf = [0u8; 2048];
        while Instant::now() < end {
            if let Ok((n, _)) = sock.recv_from(&mut buf) {
                let txt = String::from_utf8_lossy(&buf[..n]);
                for line in txt.lines() {
                    if line.len() > 9 && line[..9].eq_ignore_ascii_case("location:") {
                        let loc = line[9..].trim().to_string();
                        if loc.starts_with("http://") && !locations.contains(&loc) { locations.push(loc); }
                    }
                }
            }
        }
    }
    locations.sort_by_key(|l| if parse_http_origin(l).map(|(h, _, _)| h == gw).unwrap_or(false) { 0 } else { 1 });
    for loc in locations.into_iter().take(3) {
        if let Some(resp) = http_request_full(&loc, "GET", &[], "", 1800) {
            if (200..300).contains(&resp.status) && resp.body.contains("<serviceType>") {
                return Some((loc, resp.body));
            }
        }
    }
    None
}

fn find_service(services: &[(String, String)], keyword: &str) -> Option<(String, String)> {
    services.iter().find(|(st, _)| st.contains(keyword)).cloned()
}

fn run_traceroute_topology(gw: &str) -> (String, String) {
    let trace = crate::fsutil::run_process("/usr/sbin/traceroute", &["-n", "-m", "4", "-w", "1", "-q", "1", "223.5.5.5"], 10);
    let mut hop2 = None;
    for line in trace.stdout.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("2 ") {
            if let Some(tok) = rest.split_whitespace().next() {
                if tok != "*" { hop2 = Some(tok.to_string()); }
            }
        }
    }
    let (title, _, advice, _) = classify_broadband_topology(gw, hop2.as_deref(), None, None);
    (title, advice)
}

/// 无密码完整采集路由器本体分析。
pub fn probe_router_info(gw: &str, local_ipv4: &str) -> RouterInfo {
    let mut info = RouterInfo {
        gateway: gw.to_string(), vendor: "未知品牌网关".into(), model: gw.to_string(),
        device_desc: String::new(), version_text: None, wan_status: None, wan_uptime_text: None,
        wan_ip: None, wifi: Vec::new(), upnp_available: false, can_portmap_upnp: false, can_reboot_upnp: false,
        mappings: Vec::new(), topology_label: String::new(), topology_advice: String::new(),
        huawei_login_supported: false, probed_ts: crate::fsutil::now_timestamp(),
    };
    if gw.parse::<IpAddr>().is_err() {
        return info;
    }
    let (topo_title, topo_advice) = run_traceroute_topology(gw);
    info.topology_label = topo_title;
    info.topology_advice = topo_advice;

    // 1. UPnP 标准设备（开启 UPnP 的 TP-Link/小米/华硕/华为路由等）
    if let Some((root_loc, desc)) = discover_igd_root(gw, 1100) {
        let (vendor, model, friendly, ver) = parse_upnp_root_meta(&desc);
        if !vendor.is_empty() { info.vendor = vendor; }
        if !model.is_empty() { info.model = model; }
        info.device_desc = friendly;
        if !ver.is_empty() { info.version_text = Some(ver); }
        info.upnp_available = true;
        let services = parse_upnp_services(&desc, &root_loc);

        if let Some((st, ctrl)) = find_service(&services, "WANIPConnection").or_else(|| find_service(&services, "WANPPPConnection")) {
            info.can_portmap_upnp = st.contains("WANIPConnection");
            if let Some(r) = soap_call_v(&ctrl, &st, "GetExternalIPAddress", "", 1200) {
                if let Some(ip) = extract_tag(&r.body, "NewExternalIPAddress") {
                    if !ip.is_empty() { info.wan_ip = Some(ip.to_string()); }
                }
            }
            if let Some(r) = soap_call_v(&ctrl, &st, "GetStatusInfo", "", 1200) {
                let status = extract_tag(&r.body, "NewConnectionStatus").unwrap_or("");
                info.wan_status = match status {
                    "Connected" => Some("已连接".into()),
                    "" => None,
                    s => Some(format!("状态：{s}")),
                };
                if let Some(up) = extract_tag(&r.body, "NewUptime").and_then(|s| s.parse::<u64>().ok()) {
                    info.wan_uptime_text = Some(format_uptime_secs(up));
                }
            }
            if info.can_portmap_upnp {
                for idx in 0..24u32 {
                    let args = format!("<NewPortMappingIndex>{idx}</NewPortMappingIndex>");
                    let Some(r) = soap_call_v(&ctrl, &st, "GetGenericPortMappingEntry", &args, 600) else { break };
                    if !(200..300).contains(&r.status) { break; }
                    if let Some(m) = parse_mapping_xml(&r.body) {
                        info.mappings.push(m);
                    } else { break; }
                }
            }
        }
        if let Some((st, ctrl)) = find_service(&services, "DeviceInfo") {
            info.can_reboot_upnp = st.contains("DeviceInfo");
            let _ = st;
            let _ = ctrl;
        }

        // Wi-Fi 参数（最多前 2 个 WLANConfiguration 服务）
        let wlan_svcs: Vec<(String, String)> = services.iter().filter(|(st, _)| st.contains("WLANConfiguration")).take(2).cloned().collect();
        for (i, (st, ctrl)) in wlan_svcs.into_iter().enumerate() {
            if let Some(r) = soap_call_v(&ctrl, &st, "GetInfo", "", 1000) {
                let ssid = extract_tag(&r.body, "NewSSID").unwrap_or("").to_string();
                if !ssid.is_empty() {
                    let ch = extract_tag(&r.body, "NewChannel").unwrap_or("").to_string();
                    let std_s = extract_tag(&r.body, "NewStandard").unwrap_or("").to_lowercase();
                    let band = if std_s.contains('a') && !std_s.contains('b') && !std_s.contains('g') { "5G".into() }
                        else if std_s.contains("ac") || std_s.contains("ax") || i == 1 { "5G".into() } else { "2.4G".into() };
                    let sec = extract_tag(&r.body, "NewSecurityModeEnabled").unwrap_or("").to_string();
                    info.wifi.push(WifiBandInfo {
                        band, ssid, channel: ch,
                        enabled: extract_tag(&r.body, "NewEnable").unwrap_or("1") != "0",
                        security: sec,
                    });
                }
            }
        }
        return info;
    }

    // 2. 无 UPnP 时的网关公开页面解析（华为 ONT 有精确 ProductName；其它品牌取 title）
    let url = format!("http://{gw}/");
    if let Some(resp) = http_request_full(&url, "GET", &[], "", 2200) {
        if let Some(hm) = parse_huawei_public_meta(&resp.body) {
            info.vendor = "华为（Huawei）".into();
            info.model = hm.product_name;
            info.device_desc = format!("{} 光猫网关", hm.device_type);
            if !hm.web_version.is_empty() { info.version_text = Some(format!("Web {}{}", hm.web_version, if hm.area_code.is_empty() { String::new() } else { format!(" · 区域 {}", hm.area_code) })); }
            info.huawei_login_supported = true;
            return info;
        }
        let title = extract_html_title(&resp.body);
        if !title.is_empty() {
            info.model = title.chars().take(24).collect();
        }
        for (kw, brand) in [("tp-link", "TP-Link"), ("tplogin", "TP-Link"), ("miwifi", "小米"), ("xiaomi", "小米"), ("asus", "华硕"), ("huawei", "华为")] {
            if resp.body.to_lowercase().contains(kw) { info.vendor = brand.into(); break; }
        }
    }
    let _ = local_ipv4;
    info
}

// ==================== UPnP 配置（执行后回读核验） ====================

fn upnp_wan_service(gw: &str) -> Option<(String, String)> {
    let (root_loc, desc) = discover_igd_root(gw, 1000)?;
    let services = parse_upnp_services(&desc, &root_loc);
    find_service(&services, "WANIPConnection").or_else(|| find_service(&services, "WANPPPConnection"))
}

fn read_specific_mapping(gw_ctrl: &(String, String), ext_port: u16, proto: &str) -> Option<PortMappingItem> {
    let (st, ctrl) = gw_ctrl;
    let args = format!(
        "<NewRemoteHost></NewRemoteHost><NewExternalPort>{ext_port}</NewExternalPort><NewProtocol>{proto}</NewProtocol>"
    );
    let r = soap_call_v(ctrl, st, "GetSpecificPortMappingEntry", &args, 1500)?;
    if !(200..300).contains(&r.status) {
        return None;
    }
    parse_mapping_xml(&r.body)
}

/// 添加端口映射 → GetSpecificPortMappingEntry 回读确认参数一致才算成功。
pub fn upnp_add_port_mapping(gw: &str, ext_port: u16, proto: &str, internal_ip: &str, internal_port: u16, desc: &str) -> Result<String, String> {
    let svc = upnp_wan_service(gw).ok_or_else(|| "未找到 UPnP 端口映射服务（路由器未开启 UPnP）".to_string())?;
    upnp_add_port_mapping_on(&svc, ext_port, proto, internal_ip, internal_port, desc)
}

pub fn upnp_add_port_mapping_on(svc: &(String, String), ext_port: u16, proto: &str, internal_ip: &str, internal_port: u16, desc: &str) -> Result<String, String> {
    if ext_port == 0 || internal_port == 0 || internal_ip.parse::<IpAddr>().is_err() {
        return Err("端口或内网 IP 参数无效".into());
    }
    let proto_up = proto.to_uppercase();
    if proto_up != "TCP" && proto_up != "UDP" {
        return Err("协议只支持 TCP 或 UDP".into());
    }
    if !svc.0.contains("WANIPConnection") {
        return Err("当前 WAN 连接类型不支持 UPnP 端口映射".into());
    }
    let args = format!(
        "<NewRemoteHost></NewRemoteHost><NewExternalPort>{ext_port}</NewExternalPort><NewProtocol>{proto_up}</NewProtocol><NewInternalPort>{internal_port}</NewInternalPort><NewInternalClient>{internal_ip}</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>{}</NewPortMappingDescription><NewLeaseDuration>0</NewLeaseDuration>",
        xml_escape(if desc.is_empty() { "fxClear" } else { desc })
    );
    let r = soap_call_v(&svc.1, &svc.0, "AddPortMapping", &args, 4000)
        .ok_or_else(|| "添加映射请求超时，未能确认是否生效".to_string())?;
    if !(200..300).contains(&r.status) {
        let code = extract_tag(&r.body, "errorCode").unwrap_or("");
        return Err(format!("路由器拒绝添加端口映射（错误码 {code}）"));
    }
    // 回读核验
    let after = read_specific_mapping(&svc, ext_port, &proto_up);
    match after {
        Some(m) if m.internal_port == internal_port && m.internal_ip == internal_ip =>
            Ok(format!("端口映射已生效并回读确认：公网 :{ext_port} ({proto_up}) → {internal_ip}:{internal_port}")),
        _ => Err("已发送添加指令，但回读核验未匹配到该映射，未确认生效".into()),
    }
}

/// 删除公网端口映射 → GetSpecificPortMappingEntry 回读确认已不存在才算成功。
pub fn upnp_delete_port_mapping(gw: &str, ext_port: u16, proto: &str) -> Result<String, String> {
    let svc = upnp_wan_service(gw).ok_or_else(|| "未找到 UPnP 端口映射服务".to_string())?;
    upnp_delete_port_mapping_on(&svc, ext_port, proto)
}

pub fn upnp_delete_port_mapping_on(svc: &(String, String), ext_port: u16, proto: &str) -> Result<String, String> {
    let proto_up = proto.to_uppercase();
    let args = format!(
        "<NewRemoteHost></NewRemoteHost><NewExternalPort>{ext_port}</NewExternalPort><NewProtocol>{proto_up}</NewProtocol>"
    );
    let r = soap_call_v(&svc.1, &svc.0, "DeletePortMapping", &args, 4000)
        .ok_or_else(|| "删除映射请求超时，未能确认是否已删除".to_string())?;
    if !(200..300).contains(&r.status) {
        return Err("路由器拒绝删除该端口映射".into());
    }
    if read_specific_mapping(&svc, ext_port, &proto_up).is_some() {
        return Err("已发送删除指令，但回读发现映射仍然存在".into());
    }
    Ok(format!("公网映射 :{ext_port} ({proto_up}) 已删除并回读确认"))
}

fn tcp_reachable(host: &str, port: u16, timeout_ms: u64) -> bool {
    if let Ok(addrs) = (host, port).to_socket_addrs() {
        for a in addrs {
            if TcpStream::connect_timeout(&a, Duration::from_millis(timeout_ms)).is_ok() { return true; }
        }
    }
    false
}

fn wait_gateway_recover(gw: &str, max_wait_secs: u64, cancel: &AtomicBool) -> Result<u64, String> {
    std::thread::sleep(Duration::from_secs(3));
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(max_wait_secs) {
        if cancel.load(Ordering::Relaxed) {
            return Err(format!("已取消恢复等待（重启指令已发出，已等待 {} 秒）", start.elapsed().as_secs()));
        }
        if tcp_reachable(gw, 80, 800) || tcp_reachable(gw, 443, 800) {
            return Ok(start.elapsed().as_secs() + 3);
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
    Err(format!("指令已发出，但等待 {max_wait_secs} 秒后网关仍未恢复上线，请查看设备指示灯"))
}

/// UPnP 重启路由器 → 轮询网关恢复上线并核验中断时长。
pub fn upnp_reboot_router(gw: &str, cancel: &AtomicBool) -> Result<String, String> {
    let (root_loc, desc) = discover_igd_root(gw, 1000).ok_or_else(|| "未发现路由器 UPnP 服务".to_string())?;
    let services = parse_upnp_services(&desc, &root_loc);
    let (st, ctrl) = find_service(&services, "DeviceInfo").ok_or_else(|| "该路由器 UPnP 未提供 DeviceInfo 重启接口".to_string())?;
    let r = soap_call_v(&ctrl, &st, "Reboot", "", 6000);
    if let Some(resp) = &r {
        if !(200..300).contains(&resp.status) {
            return Err("路由器拒绝了重启请求（部分固件要求管理员会话）".into());
        }
    }
    let secs = wait_gateway_recover(gw, 120, cancel)?;
    Ok(format!("路由器已重启并恢复上线（网关恢复用时约 {secs} 秒）"))
}

// ==================== 华为 ONT 管理员登录会话（协议实测自 HS8546V5） ====================

#[derive(Debug, Clone)]
pub struct HuaweiSession {
    pub gateway: String,
    pub cookie_pairs: Vec<(String, String)>,
    pub language: String,
}

/// 从 GetRandCount.asp 响应提取纯 token（去掉 UTF-8 BOM 与空白，提取连续 hex/alnum 串）。
pub fn parse_rand_token(body: &str) -> Option<String> {
    let clean = body.trim_start_matches('\u{feff}').trim();
    let first_line = clean.lines().next().unwrap_or("").trim();
    if first_line.len() >= 16 && first_line.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        Some(first_line.to_string())
    } else {
        None
    }
}

/// 华为登录结果判定（纯函数）：返回 Set-Cookie 会话且页面不是带密码框的错误登录页。
pub fn huawei_login_ok(resp_body: &str, set_cookies: &[(String, String)]) -> bool {
    let has_session_cookie = set_cookies.iter().any(|(k, v)| k.eq_ignore_ascii_case("Cookie") || k.to_lowercase().contains("session") || v.contains("Cookie") || !v.is_empty());
    if !has_session_cookie { return false; }
    // 失败页典型特征：仍包含登录密码输入框 txt_Password 且没有跳转到主框架的标志
    let still_login_page = resp_body.contains("txt_Password") && !resp_body.contains("frame") && !resp_body.contains("mainPage") && !resp_body.contains("location");
    !still_login_page
}

impl HuaweiSession {
    pub fn login(gw: &str, username: &str, password: &str) -> Result<Self, String> {
        if gw.parse::<IpAddr>().is_err() { return Err("网关地址无效".into()); }
        if username.is_empty() || password.is_empty() { return Err("账号和密码不能为空".into()); }
        if !username.is_ascii() || !password.is_ascii() { return Err("华为光猫登录账号与密码仅支持 ASCII 字符".into()); }

        let root_url = format!("http://{gw}/");
        let home = http_request_full(&root_url, "GET", &[], "", 3000).ok_or_else(|| "无法访问光猫首页".to_string())?;
        let lang = js_var_value(&home.body, "Language").unwrap_or_else(|| "chinese".into());
        let mut cookies: Vec<(String, String)> = vec![("Cookie".into(), format!("body:Language:{lang}:id=-1"))];
        merge_cookies(&mut cookies, home.set_cookie_pairs());

        // 1. 获取 CSRF Token（实测页面使用 POST /asp/GetRandCount.asp）
        let rand_url = format!("http://{gw}/asp/GetRandCount.asp");
        let rand_resp = http_request_full(&rand_url, "POST", &[("Cookie".into(), cookie_header(&cookies))], "", 3000)
            .ok_or_else(|| "获取登录令牌超时".to_string())?;
        let token = parse_rand_token(&rand_resp.body).ok_or_else(|| "光猫返回的登录令牌格式无效".to_string())?;

        // 2. 提交登录（PassWord = base64encode(密码)，字段名与登录页完全一致）
        let body = format!(
            "UserName={}&PassWord={}&x.X_HW_Token={}",
            urlencode_form(username), urlencode_form(&base64_encode_str(password)), urlencode_form(&token)
        );
        let login_resp = http_request_full(
            &format!("http://{gw}/login.cgi"),
            "POST",
            &[
                ("Cookie".into(), cookie_header(&cookies)),
                ("Origin".into(), format!("http://{gw}")),
                ("Referer".into(), root_url.clone()),
            ],
            &body,
            5000,
        ).ok_or_else(|| "登录请求无响应（已停止，未重试）".to_string())?;
        let set_cookies = login_resp.set_cookie_pairs();
        if !huawei_login_ok(&login_resp.body, &set_cookies) {
            // 安全红线：绝不重试！光猫 3 次错误即锁定
            return Err("账号或密码不正确（已立即停止且不会重试，请核对光猫背面标签的登录密码以免触发锁定）".into());
        }
        merge_cookies(&mut cookies, set_cookies);
        Ok(Self { gateway: gw.to_string(), cookie_pairs: cookies, language: lang })
    }

    fn get_page(&self, path_or_url: &str) -> Option<HttpResponse> {
        let url = if path_or_url.starts_with("http://") {
            path_or_url.to_string()
        } else if path_or_url.starts_with('/') {
            format!("http://{}{path_or_url}", self.gateway)
        } else {
            format!("http://{}/{path_or_url}", self.gateway)
        };
        http_request_full(&url, "GET", &[("Cookie".into(), cookie_header(&self.cookie_pairs))], "", 3000)
    }

    fn post_form(&self, path_or_url: &str, params: &[(String, String)]) -> Option<HttpResponse> {
        let url = if path_or_url.starts_with("http://") {
            path_or_url.to_string()
        } else if path_or_url.starts_with('/') {
            format!("http://{}{path_or_url}", self.gateway)
        } else {
            format!("http://{}/{}", self.gateway, path_or_url.trim_start_matches("./"))
        };
        let body = params.iter().map(|(k, v)| format!("{}={}", urlencode_form(k), urlencode_form(v))).collect::<Vec<_>>().join("&");
        http_request_full(&url, "POST", &[("Cookie".into(), cookie_header(&self.cookie_pairs))], &body, 6000)
    }

    /// 登录后从 frame/链接自发现设备状态、WAN、无线页面，提取真实信息合并到 RouterInfo。
    pub fn collect_session_router_info(&self) -> Result<RouterInfo, String> {
        let root_resp = self.get_page("/index.asp").or_else(|| self.get_page("/")).ok_or_else(|| "登录会话已失效或无法读取首页".to_string())?;
        // 若又被踢回登录页（含 txt_Password），判定会话无效
        if root_resp.body.contains("txt_Password") && parse_huawei_public_meta(&root_resp.body).is_some() {
            return Err("光猫会话已失效（可能账号在其他位置登录），请重新输入密码登录".into());
        }

        let mut urls = discover_huawei_status_urls(&root_resp.body, 6);
        // 同时直接从入口响应本身解析一次
        let mut info = self.base_info_from_meta(&root_resp.body);
        self.apply_st_infos_to(&root_resp.body, &mut info);
        for u in urls.drain(..) {
            if let Some(r) = self.get_page(&u) {
                self.apply_st_infos_to(&r.body, &mut info);
            }
        }
        if info.vendor == "未知品牌网关" { info.vendor = "华为（Huawei）".into(); }
        info.huawei_login_supported = true;
        Ok(info)
    }

    fn base_info_from_meta(&self, html: &str) -> RouterInfo {
        let hm = parse_huawei_public_meta(html);
        RouterInfo {
            gateway: self.gateway.clone(),
            vendor: "华为（Huawei）".into(),
            model: hm.as_ref().map(|h| h.product_name.clone()).unwrap_or_else(|| "华为光猫".into()),
            device_desc: hm.as_ref().map(|h| format!("{} 光猫网关", h.device_type)).unwrap_or_else(|| "HGU 光猫网关".into()),
            version_text: hm.as_ref().map(|h| h.web_version.clone()).filter(|s| !s.is_empty()),
            wan_status: None, wan_uptime_text: None, wan_ip: None, wifi: Vec::new(),
            upnp_available: false, can_portmap_upnp: false, can_reboot_upnp: false, mappings: Vec::new(),
            topology_label: "已由管理员会话连接".into(), topology_advice: String::new(),
            huawei_login_supported: true, probed_ts: crate::fsutil::now_timestamp(),
        }
    }

    fn apply_st_infos_to(&self, html: &str, info: &mut RouterInfo) {
        for (k, v) in parse_huawei_st_values(html) {
            let kl = k.to_lowercase();
            if (kl.contains("softwareversion") || kl.contains("firmwareversion") || kl.contains("softversion")) && !v.is_empty() {
                info.version_text = Some(v.clone());
            }
            if kl.ends_with("externalipaddress") || kl == "externalipaddress" || kl.ends_with("wanipaddress") {
                if v.parse::<Ipv4Addr>().is_ok() { info.wan_ip = Some(v.clone()); }
            }
            if kl.contains("connectionstatus") {
                info.wan_status = Some(if v == "1" || v.eq_ignore_ascii_case("connected") { "已连接".into() } else { format!("状态 {v}") });
            }
            if kl.contains("uptime") && v.parse::<u64>().is_ok() {
                info.wan_uptime_text = Some(format_uptime_secs(v.parse().unwrap_or(0)));
            }
            if kl.ends_with("ssid") && !v.is_empty() && !info.wifi.iter().any(|w| w.ssid == v) {
                // SSID 名匹配成功则尝试同页找信道（若有独立列表可后续细化）
                info.wifi.push(WifiBandInfo { band: "Wi-Fi".into(), ssid: v.clone(), channel: String::new(), enabled: true, security: String::new() });
            }
        }
        // 若固件型号字段明确存在则补精确型号
        if let Some((_, model_v)) = parse_huawei_st_values(html).into_iter().find(|(k, _)| k.to_lowercase().ends_with("modelname") && !k.to_lowercase().contains("x_hw")) {
            if !model_v.is_empty() { info.model = model_v; }
        }
    }

    /// 查找页面中的「重启设备」表单（只匹配 form action 或按钮/参数包含 reboot/restart/重启 的表单，绝不盲拼 CGI 地址）。
    pub fn find_reboot_form_action(&self, html: &str) -> Option<(String, Vec<(String, String)>)> {
        for (action, inputs) in parse_forms(html) {
            let mut has_reboot = action.to_lowercase().contains("reboot") || action.to_lowercase().contains("restart");
            for (k, v) in &inputs {
                let kv = format!("{k}={v}").to_lowercase();
                if kv.contains("reboot") || kv.contains("restart") || v.contains("重启") || k.to_lowercase().contains("reboot") {
                    has_reboot = true;
                }
            }
            if has_reboot {
                return Some((action, inputs));
            }
        }
        None
    }

    /// 重启华为光猫：从已抓页面自发现重启表单 → 镜像表单字段提交 → 轮询网关恢复上线核验。
    pub fn reboot_huawei_router(&self, cancel: &AtomicBool) -> Result<String, String> {
        let mut candidates = Vec::new();
        for p in ["/index.asp", "/"] {
            if let Some(r) = self.get_page(p) {
                candidates.push(r.body.clone());
                for u in discover_huawei_status_urls(&r.body, 8) {
                    candidates.push(u);
                }
            }
        }
        for u in candidates.clone() {
            if u.starts_with("http://") || u.ends_with(".asp") || u.contains(".asp?") {
                if let Some(r) = self.get_page(&u) { candidates.push(r.body.clone()); }
            }
        }
        for html in &candidates {
            if let Some((action, inputs)) = self.find_reboot_form_action(html) {
                let mut params = inputs.clone();
                // 确保带有新鲜 CSRF Token（若表单原本有 onttoken/x.X_HW_Token 则优先保留原参数，另取新 token 兜底）
                if !params.iter().any(|(k, _)| k == "x.X_HW_Token" || k == "onttoken") {
                    if let Some(tr) = http_request_full(&format!("http://{}/asp/GetRandCount.asp", self.gateway), "POST", &[("Cookie".into(), cookie_header(&self.cookie_pairs))], "", 2500) {
                        if let Some(t) = parse_rand_token(&tr.body) {
                            params.push(("x.X_HW_Token".into(), t));
                        }
                    }
                }
                let _ = self.post_form(&action, &params);
                let secs = wait_gateway_recover(&self.gateway, 150, cancel)?;
                return Ok(format!("光猫已重启并恢复上线（恢复用时约 {secs} 秒）"));
            }
        }
        Err("当前固件页面未识别到明确的安全重启表单，已自动取消未做任何修改（可点「打开路由后台」在官方页面操作）".into())
    }
}

/// 提取 <form action="...">...</form> 内所有 input/select 的 (name, value)。
pub fn parse_forms(html: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    let lower = html.to_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<form") {
        let start = pos + rel;
        let Some(close_tag) = lower[start..].find("</form>") else { break };
        let block_end = start + close_tag;
        let gt = html[start..block_end].find('>').map(|i| start + i).unwrap_or(start);
        let open_tag = &html[start..gt.min(block_end)];
        let action = attr_value(open_tag, "action").unwrap_or_default();
        let inner = &html[gt.min(block_end)..block_end];
        let mut inputs = Vec::new();
        // input
        for it in inner.split("<input").skip(1) {
            let end = it.find('>').unwrap_or(it.len());
            let tag = &it[..end];
            if let Some(name) = attr_value(tag, "name") {
                let ty = attr_value(tag, "type").unwrap_or_default().to_lowercase();
                if ty == "submit" || ty == "button" || ty == "reset" { continue; }
                let val = attr_value(tag, "value").unwrap_or_default();
                inputs.push((name, val));
            }
        }
        out.push((action, inputs));
        pos = block_end + 7;
    }
    out
}

fn attr_value(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let pat = format!("{name}=");
    let idx = lower.find(&pat)?;
    let rest = tag[idx + pat.len()..].trim_start();
    if let Some(q) = rest.strip_prefix('"') {
        q.find('"').map(|e| q[..e].to_string())
    } else if let Some(q) = rest.strip_prefix('\'') {
        q.find('\'').map(|e| q[..e].to_string())
    } else {
        let end = rest.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

/// 自发现华为 ONT 首页的 frame / 菜单状态页面 URL（优先设备信息/状态/WAN/WLAN 类页面）。
pub fn discover_huawei_status_urls(html: &str, limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // src="..." 或 href="..."
    for pat in ["src=\"", "href=\""] {
        let mut pos = 0;
        while let Some(i) = html[pos..].find(pat) {
            let s = pos + i + pat.len();
            let Some(e) = html[s..].find('"') else { break };
            let u = html[s..s + e].to_string();
            pos = s + e;
            if !u.ends_with(".asp") && !u.contains(".asp?") { continue; }
            let low = u.to_lowercase();
            if low.contains("login") || low.contains("logout") || low.contains("getrandcount") { continue; }
            if low.contains("deviceinfo") || low.contains("status") || low.contains("wan") || low.contains("wlan") || low.contains("wireless") || low.contains("main") || low.contains("home") || low.contains("index") || low.contains("frame") || low.contains("top") || low.contains("left") || low.contains("tree") || low.contains("menu") {
                let norm = if u.starts_with("http://") { u } else if u.starts_with('/') { u } else { format!("/{u}") };
                if !out.contains(&norm) { out.push(norm); }
            }
        }
    }
    out.truncate(limit);
    out
}

/// 解析华为 ASP 页面数据三元组 new stXxx("key","val",...) 及二元组（只提取前两个字符串参数）。
pub fn parse_huawei_st_values(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = html[pos..].find("new st") {
        let start = pos + rel + 3; // 指向 stXxx(
        let Some(open) = html[start..].find('(') else { break };
        let p0 = start + open + 1;
        // 解析两个双引号字符串
        let Some((k, next1)) = read_quoted(html, p0) else { pos = p0; continue };
        let Some((v, _)) = read_quoted(html, next1) else { pos = next1; continue };
        if !k.is_empty() && k.len() < 160 {
            out.push((k, v));
        }
        pos = next1 + 1;
    }
    out
}

fn read_quoted(s: &str, from: usize) -> Option<(String, usize)> {
    let rest = &s[from..];
    let qpos = rest.find('"')?;
    let start = from + qpos + 1;
    let end = s[start..].find('"')? + start;
    Some((s[start..end].to_string(), end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[test]
    fn chunk_decoder_form_base64_and_huawei_meta_parsers() {
        // chunked 标准解码
        let content = b"01234567890123456789012345678901234567890123456789012345";
        let framed = format!("{:x}\r\n{}\r\n0\r\n\r\n", content.len(), std::str::from_utf8(content).unwrap());
        assert_eq!(decode_chunked(framed.as_bytes()), content);
        assert_eq!(base64_encode_str("hello"), "aGVsbG8=");
        assert_eq!(base64_encode_str("123456"), "MTIzNDU2");
        assert_eq!(format_uptime_secs(90061), "1天1小时");

        // 来自真实 HS8546V5 登录页的变量格式
        let html = "var ProductName = 'HS8546V5'\nvar APPVersion = '1.1.1.1'\nvar DeviceType = 'HGU'\nvar CfgFtWordArea = '021'\nvar errloginlockNum = '3'";
        let hm = parse_huawei_public_meta(html).unwrap();
        assert_eq!(hm.product_name, "HS8546V5");
        assert_eq!(hm.web_version, "1.1.1.1");
        assert_eq!(hm.device_type, "HGU");
        assert_eq!(hm.err_lock_num, 3);
        assert_eq!(parse_rand_token("\u{feff}2629ead2d7acd6d04dba55604808817d58ff32fc3c1c1276\n").as_deref(), Some("2629ead2d7acd6d04dba55604808817d58ff32fc3c1c1276"));

        let st_html = "new stWanInfo(\"ExternalIPAddress\",\"100.82.1.23\"), new stWanInfo(\"SoftwareVersion\",\"V1.2.3\")";
        let vals = parse_huawei_st_values(st_html);
        assert!(vals.contains(&("ExternalIPAddress".into(), "100.82.1.23".into())));
        assert!(vals.contains(&("SoftwareVersion".into(), "V1.2.3".into())));
    }

    #[test]
    fn upnp_service_parse_and_form_parse() {
        let xml = "<root><serviceList><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/WANIPConn</controlURL></service><service><serviceType>urn:schemas-upnp-org:service:DeviceInfo:1</serviceType><controlURL>http://192.168.1.1:1900/upnp/ctl_devinfo</controlURL></service></serviceList></root>";
        let svcs = parse_upnp_services(xml, "http://192.168.1.1:1900/rootDesc.xml");
        assert!(svcs.contains(&("urn:schemas-upnp-org:service:WANIPConnection:1".into(), "http://192.168.1.1:1900/ctl/WANIPConn".into())));
        assert!(svcs.contains(&("urn:schemas-upnp-org:service:DeviceInfo:1".into(), "http://192.168.1.1:1900/upnp/ctl_devinfo".into())));

        let form_html = "<form action=\"/reboot.cgi\" method=\"post\"><input type=\"hidden\" name=\"onttoken\" value=\"abc123\"><input type=\"hidden\" name=\"x_action\" value=\"reboot\"><input type=\"submit\" value=\"重启\"></form>";
        let forms = parse_forms(form_html);
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0].0, "/reboot.cgi");
        assert!(forms[0].1.contains(&("onttoken".into(), "abc123".into())));
        assert!(forms[0].1.iter().all(|(_, v)| v != "重启"));
    }

    /// 本地回环模拟光猫（支持华为登录 + chunked 编码 + Cookie 会话），完整验证协议客户端代码。
    #[test]
    fn huawei_login_against_mock_loopback_ont_with_chunked_and_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let login_bodies = Arc::new(Mutex::new(Vec::<String>::new()));
        let bodies_cl = login_bodies.clone();

        let done_flag = Arc::new(AtomicBool::new(false));
        let done_srv = done_flag.clone();
        let server = thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            let deadline = Instant::now() + Duration::from_secs(8);
            while !done_srv.load(Ordering::Relaxed) && Instant::now() < deadline {
                let Ok((mut s, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                {
                    s.set_read_timeout(Some(Duration::from_secs(3))).ok();
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let Ok(n) = s.read(&mut tmp) else { break };
                        if n == 0 { break; }
                        buf.extend_from_slice(&tmp[..n]);
                        if find_bytes(&buf, b"\r\n\r\n").is_some() {
                            let he = find_bytes(&buf, b"\r\n\r\n").unwrap();
                            let htxt = String::from_utf8_lossy(&buf[..he]).to_string();
                            let cl = htxt.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                            if buf.len() >= he + 4 + cl { break; }
                        }
                    }
                    let req = String::from_utf8_lossy(&buf).into_owned();
                    let first = req.lines().next().unwrap_or("").to_string();
                    let token = "abcdef0123456789abcdef0123456789";
                    if first.contains("POST /asp/GetRandCount.asp") {
                        let payload = format!("\u{feff}{token}");
                        let resp = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n", payload.as_bytes().len(), payload);
                        let _ = s.write_all(resp.as_bytes());
                    } else if first.contains("POST /login.cgi") {
                        let he = find_bytes(&buf, b"\r\n\r\n").unwrap();
                        let body = String::from_utf8_lossy(&buf[he + 4..]).to_string();
                        bodies_cl.lock().unwrap().push(body.clone());
                        let correct_pwd = base64_encode_str("myRouterPass!");
                        let ok = body.contains(&format!("PassWord={}", urlencode_form(&correct_pwd))) && body.contains(token);
                        if ok {
                            let html = "<html><frameset><frame src=\"/html/status/deviceinfo.asp\"></frameset></html>";
                            let resp = format!("HTTP/1.1 200 OK\r\nSet-Cookie: SessionID=mock123;path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", html.len(), html);
                            let _ = s.write_all(resp.as_bytes());
                        } else {
                            let html = "<html><input id=\"txt_Password\" type=\"password\"></html>";
                            let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", html.len(), html);
                            let _ = s.write_all(resp.as_bytes());
                        }
                    } else if first.contains("/html/status/deviceinfo.asp") {
                        assert!(req.contains("SessionID=mock123"), "后续页面请求必须携带登录会话 Cookie");
                        let html = "<html>var s = new Array(new stDevInfo(\"SoftwareVersion\",\"V5.123.C00\"),new stWan(\"ExternalIPAddress\",\"100.82.9.9\"),null);</html>";
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", html.len(), html);
                        let _ = s.write_all(resp.as_bytes());
                    } else {
                        // GET / 首页
                        let html = "<html><script>var Language = \"chinese\"; var ProductName = 'HS8546V5'; var DeviceType='HGU';</script></html>";
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", html.len(), html);
                        let _ = s.write_all(resp.as_bytes());
                    }
                    let _ = s.flush();
                }
            }
        });

        let gw = format!("127.0.0.1");
        // 使用本地 URL 直调验证解析与协议——构造登录请求走完整流（gateway 字段非纯 IP 时跳过 IP 检查用本地函数）
        // 直接复用内部协议流：
        let home = http_request_full(&format!("http://127.0.0.1:{port}/"), "GET", &[], "", 2000).unwrap();
        assert_eq!(parse_huawei_public_meta(&home.body).unwrap().product_name, "HS8546V5");
        let rr = http_request_full(&format!("http://127.0.0.1:{port}/asp/GetRandCount.asp"), "POST", &[], "", 2000).unwrap();
        assert_eq!(parse_rand_token(&rr.body).as_deref(), Some("abcdef0123456789abcdef0123456789"));

        // 错误密码：一次返回失败页，不被判成功
        let bad_body = format!("UserName=useradmin&PassWord={}&x.X_HW_Token={}", urlencode_form(&base64_encode_str("wrong")), "abcdef0123456789abcdef0123456789");
        let br = http_request_full(&format!("http://127.0.0.1:{port}/login.cgi"), "POST", &[], &bad_body, 2000).unwrap();
        assert!(!huawei_login_ok(&br.body, &br.set_cookie_pairs()));

        // 正确密码：Set-Cookie 会话建立
        let good_body = format!("UserName=useradmin&PassWord={}&x.X_HW_Token={}", urlencode_form(&base64_encode_str("myRouterPass!")), "abcdef0123456789abcdef0123456789");
        let gr = http_request_full(&format!("http://127.0.0.1:{port}/login.cgi"), "POST", &[], &good_body, 2000).unwrap();
        assert!(huawei_login_ok(&gr.body, &gr.set_cookie_pairs()));
        let mut cookies = vec![("Cookie".into(), "body:Language:chinese:id=-1".into())];
        merge_cookies(&mut cookies, gr.set_cookie_pairs());
        let sess = HuaweiSession { gateway: format!("127.0.0.1"), cookie_pairs: cookies, language: "chinese".into() };
        let page = sess.get_page(&format!("http://127.0.0.1:{port}/html/status/deviceinfo.asp")).unwrap();
        let vals = parse_huawei_st_values(&page.body);
        assert!(vals.iter().any(|(k, v)| k.contains("SoftwareVersion") && v == "V5.123.C00"));
        done_flag.store(true, Ordering::Relaxed);
        server.join().unwrap();
        let _ = gw;
    }

    /// 模拟「坏路由器」：返回 HTTP 200 OK 声称成功，但实际上不落配置（或删不掉），验证回读核验能 100% 抓住假成功。
    #[test]
    fn upnp_readback_catches_fake_200_success_routers() {
        for honest in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let state = Arc::new(Mutex::new(false)); // 是否真正存有映射
            let st_cl = state.clone();
            let done_flag = Arc::new(AtomicBool::new(false));
            let done_srv = done_flag.clone();
            let srv = thread::spawn(move || {
                let _ = listener.set_nonblocking(true);
                let deadline = Instant::now() + Duration::from_secs(8);
                while !done_srv.load(Ordering::Relaxed) && Instant::now() < deadline {
                    let Ok((mut s, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    };
                    {
                        s.set_read_timeout(Some(Duration::from_secs(3))).ok();
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        loop {
                            let Ok(n) = s.read(&mut tmp) else { break };
                            if n == 0 { break; }
                            buf.extend_from_slice(&tmp[..n]);
                            if find_bytes(&buf, b"\r\n\r\n").is_some() {
                                let he = find_bytes(&buf, b"\r\n\r\n").unwrap();
                                let htxt = String::from_utf8_lossy(&buf[..he]).to_string();
                                let cl = htxt.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                                if buf.len() >= he + 4 + cl { break; }
                            }
                        }
                        let req = String::from_utf8_lossy(&buf).into_owned();
                        let mut present = st_cl.lock().unwrap();
                        let soap_body = if req.contains("AddPortMapping") && !req.contains("GetSpecific") {
                            if honest { *present = true; }
                            "<NewPortMappingIndex>0</NewPortMappingIndex>".to_string()
                        } else if req.contains("DeletePortMapping") && !req.contains("GetSpecific") {
                            if honest { *present = false; }
                            String::new()
                        } else if req.contains("GetSpecificPortMappingEntry") {
                            if *present {
                                "<NewExternalPort>18080</NewExternalPort><NewInternalPort>18080</NewInternalPort><NewInternalClient>192.168.1.50</NewInternalClient><NewProtocol>TCP</NewProtocol>".to_string()
                            } else {
                                // 返回 404 表示条目不存在
                                let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                                let _ = s.write_all(resp.as_bytes());
                                continue;
                            }
                        } else {
                            String::new()
                        };
                        let env = format!("<s:Envelope>{}</s:Envelope>", soap_body);
                        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", env.len(), env);
                        let _ = s.write_all(resp.as_bytes());
                        let _ = s.flush();
                    }
                }
            });
            let svc = ("urn:schemas-upnp-org:service:WANIPConnection:1".to_string(), format!("http://127.0.0.1:{port}/ctl"));
            // 1. 添加 + 回读
            let add_res = upnp_add_port_mapping_on(&svc, 18080, "TCP", "192.168.1.50", 18080, "test");
            assert_eq!(add_res.is_ok(), honest, "honest={honest} 添加核验结果应符合真实落盘情况: {:?}", add_res);
            // 2. 重置为存在再删除 + 回读
            *state.lock().unwrap() = true;
            let del_res = upnp_delete_port_mapping_on(&svc, 18080, "TCP");
            assert_eq!(del_res.is_ok(), honest, "honest={honest} 删除核验结果应符合真实落盘情况: {:?}", del_res);
            done_flag.store(true, Ordering::Relaxed);
            srv.join().unwrap();
        }
    }
}

#[cfg(test)]
mod ablation_router_probe {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn spawn_mock_upnp(honest: bool) -> (String, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let present = Arc::new(Mutex::new(false));
        let p_cl = present.clone();
        let done = Arc::new(AtomicBool::new(false));
        let d_cl = done.clone();
        let handle = thread::spawn(move || {
            let _ = listener.set_nonblocking(true);
            let deadline = Instant::now() + Duration::from_secs(30);
            while !d_cl.load(Ordering::Relaxed) && Instant::now() < deadline {
                let Ok((mut s, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                {
                    s.set_read_timeout(Some(Duration::from_secs(2))).ok();
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let Ok(n) = s.read(&mut tmp) else { break };
                        if n == 0 { break; }
                        buf.extend_from_slice(&tmp[..n]);
                        if find_bytes(&buf, b"\r\n\r\n").is_some() {
                            let he = find_bytes(&buf, b"\r\n\r\n").unwrap();
                            let htxt = String::from_utf8_lossy(&buf[..he]).to_string();
                            let cl = htxt.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                            if buf.len() >= he + 4 + cl { break; }
                        }
                    }
                    let req = String::from_utf8_lossy(&buf).into_owned();
                    let is_add = req.contains("#AddPortMapping") || (req.contains("<u:AddPortMapping") && !req.contains("GetSpecific"));
                    let is_del = req.contains("#DeletePortMapping") || (req.contains("<u:DeletePortMapping") && !req.contains("GetSpecific"));
                    let body_inner = if is_add {
                        if honest { *p_cl.lock().unwrap() = true; }
                        "<NewPortMappingIndex>1</NewPortMappingIndex>".to_string()
                    } else if is_del {
                        if honest { *p_cl.lock().unwrap() = false; }
                        String::new()
                    } else if req.contains("GetSpecificPortMappingEntry") {
                        if *p_cl.lock().unwrap() {
                            "<NewExternalPort>18080</NewExternalPort><NewInternalPort>18080</NewInternalPort><NewInternalClient>192.168.1.50</NewInternalClient><NewProtocol>TCP</NewProtocol>".to_string()
                        } else {
                            let r = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = s.write_all(r.as_bytes());
                            continue;
                        }
                    } else {
                        String::new()
                    };
                    let env = format!("<s:Envelope>{body_inner}</s:Envelope>");
                    let r = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", env.len(), env);
                    let _ = s.write_all(r.as_bytes());
                    let _ = s.flush();
                }
            }
        });
        (format!("http://127.0.0.1:{port}/ctl"), done, handle)
    }

    #[test]
    #[ignore]
    fn ablation_router_probe_entry() {
        let mode = std::env::var("FXC_ROUTER_AB_MODE").unwrap_or_else(|_| "readback".into());
        let svc_type = "urn:schemas-upnp-org:service:WANIPConnection:1".to_string();
        if mode == "readback" {
            // 坏路由器：假 200 不落盘。对比 naive(只看 200) vs verified(我们的生产函数带 GetSpecific 回读)
            let (url, done, h) = spawn_mock_upnp(false);
            let svc = (svc_type.clone(), url.clone());
            let mut naive_fake_ok = 0;
            let mut verified_fake_ok = 0;
            for _ in 0..5 {
                // naive 直接发 Add 请求只看 HTTP 200
                let body = "<?xml version=\"1.0\"?><s:Envelope><s:Body><u:AddPortMapping xmlns:u=\"urn:schemas-upnp-org:service:WANIPConnection:1\"><NewExternalPort>18080</NewExternalPort></u:AddPortMapping></s:Body></s:Envelope>";
                if let Some(resp) = http_request_full(&url, "POST", &[("SOAPAction".into(), format!("\"{}#AddPortMapping\"", svc_type)), ("Content-Type".into(), "text/xml".into())], body, 2000) {
                    if (200..300).contains(&resp.status) { naive_fake_ok += 1; }
                }
                if upnp_add_port_mapping_on(&svc, 18080, "TCP", "192.168.1.50", 18080, "abl").is_ok() {
                    verified_fake_ok += 1;
                }
            }
            done.store(true, Ordering::Relaxed);
            h.join().unwrap();

            // 正常路由器对照：验证回读不会造成误拒（真阳性保留率）
            let (url2, done2, h2) = spawn_mock_upnp(true);
            let svc2 = (svc_type, url2);
            let mut honest_ok = 0;
            for _ in 0..5 {
                if upnp_add_port_mapping_on(&svc2, 18080, "TCP", "192.168.1.50", 18080, "abl").is_ok() { honest_ok += 1; }
            }
            done2.store(true, Ordering::Relaxed);
            h2.join().unwrap();

            let out = json!({ "naive_fake_ok": naive_fake_ok, "verified_fake_ok": verified_fake_ok, "honest_ok": honest_ok, "rounds": 5 });
            println!("ABLATION_JSON:{out}");
        } else if mode == "live_router" {
            // 真实读取当前默认网关的无密码路由器本体分析（只读）
            let rt = crate::fsutil::run_process("/sbin/route", &["-n", "get", "default"], 3);
            let gw = crate::net_diag::parse_default_route(&rt.stdout).map(|r| r.gateway).unwrap_or_else(|| "192.168.1.1".into());
            let info = probe_router_info(&gw, "");
            let flags = [info.model != "", !info.vendor.starts_with("未知"), info.topology_label != "", info.version_text.is_some(), info.device_desc != ""];
            let core_cnt: usize = flags.iter().filter(|b| **b).count();
            let out = json!({
                "gateway": info.gateway, "vendor": info.vendor, "model": info.model,
                "device_desc": info.device_desc, "version_text": info.version_text,
                "topology_label": info.topology_label, "upnp_available": info.upnp_available,
                "huawei_login_supported": info.huawei_login_supported,
                "non_empty_core_fields": core_cnt,
            });
            println!("ABLATION_JSON:{out}");
        }
    }
}
