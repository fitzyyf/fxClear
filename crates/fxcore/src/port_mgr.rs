use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use crate::fsutil;
use crate::process_mgr;

#[derive(Debug, Clone)]
pub struct PortProcess {
    pub pid: i32,
    pub name: String,
    pub command: String,
    pub exe_path: String,
    pub cwd: String,
    pub rss_bytes: u64,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub user: String,
    pub protected: bool,
    pub protect_reason: String,
    pub app_bundle: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerScope {
    Local,  // 本机内部（127.0.0.1 / ::1）
    Lan,    // 局域网其他设备（192.168.* / 10.* / 172.16-31.* 等）
    Public, // 公网远程地址
}

#[derive(Debug, Clone)]
pub struct PortPeer {
    pub ip: String,
    pub port: u16,
    pub count: u32,
    pub scope: PeerScope,
    pub inbound_to_me: bool, // true=对方主动连接本端口；false=本机主动连对方
}

#[derive(Debug, Clone)]
pub struct PortBinding {
    pub id: String,
    pub proto: String,
    pub port: u16,
    pub addr: String,
    pub state: String,
    pub exposed_lan: bool,
    pub processes: Vec<PortProcess>,
    pub peers: Vec<PortPeer>,
    pub has_external_access: bool,
    pub external_lan_count: u32,
    pub external_public_count: u32,
    pub rx_bps: f64,
    pub tx_bps: f64,
}

pub fn parse_lsof_f_field(text: &str) -> Vec<PortBinding> {
    parse_lsof_f_field_with_rates(text, &HashMap::new())
}

pub fn parse_lsof_f_field_with_rates(text: &str, rates: &HashMap<i32, (f64, f64)>) -> Vec<PortBinding> {
    #[derive(Default, Clone)]
    struct RawConn {
        pid: i32,
        cmd: String,
        uid: u32,
        typ: String,
        name: String,
        tcp_state: String,
    }

    let mut current_pid: i32 = 0;
    let mut current_cmd = String::new();
    let mut current_uid: u32 = 0;
    let mut conns: Vec<RawConn> = Vec::new();
    let mut raw_links: Vec<(i32, String, String, String)> = Vec::new();
    let mut cur: Option<RawConn> = None;


    for line in text.lines() {
        let mut ch = line.chars();
        let Some(tag) = ch.next() else { continue };
        let val = ch.as_str();
        match tag {
            'p' => {
                if let Some(c) = cur.take() {
                    record_link(&c, &mut conns, &mut raw_links);
                }
                current_pid = val.trim().parse::<i32>().unwrap_or(0);
                current_cmd.clear();
                current_uid = 0;
            }
            'c' => current_cmd = val.trim().to_string(),
            'u' => current_uid = val.trim().parse::<u32>().unwrap_or(0),
            'f' => {
                if let Some(c) = cur.take() {
                    record_link(&c, &mut conns, &mut raw_links);
                }
                cur = Some(RawConn {
                    pid: current_pid,
                    cmd: current_cmd.clone(),
                    uid: current_uid,
                    ..Default::default()
                });
            }
            't' => if let Some(c) = &mut cur { c.typ = val.trim().to_string(); },
            'n' => if let Some(c) = &mut cur { c.name = val.trim().to_string(); },
            'T' => {
                if let Some(c) = &mut cur {
                    if let Some(rest) = val.trim().strip_prefix("ST=") {
                        c.tcp_state = rest.to_string();
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(c) = cur.take() {
        record_link(&c, &mut conns, &mut raw_links);
    }

    fn record_link(c: &RawConn, conns: &mut Vec<RawConn>, links: &mut Vec<(i32, String, String, String)>) {
        if c.name.is_empty() { return; }
        let proto = if c.typ == "UDP" { "UDP".to_string() } else { "TCP".to_string() };
        if let Some(arrow) = c.name.find("->") {
            let lp = c.name[..arrow].trim().to_string();
            let rp = c.name[arrow + 2..].trim().to_string();
            links.push((c.pid, proto.clone(), lp, rp));
        }
        conns.push(c.clone());
    }

    // 按 (协议, 端口, 地址摘要, 状态) 聚合
    struct Agg {
        proto: String,
        port: u16,
        addr: String,
        state: String,
        exposed: bool,
        pids: BTreeMap<i32, (String, u32)>, // pid -> (name, uid)
    }
    let mut groups: BTreeMap<String, Agg> = BTreeMap::new();

    for c in conns {
        // 跳过 name 中不指向有效本地端口的项（形如 "localhost:xxx->remote" 只取左半边本地端口）
        let local_part = c.name.split("->").next().unwrap_or(&c.name).trim();
        let Some((addr, port)) = split_addr_port(local_part) else { continue };
        if port == 0 {
            continue;
        }
        let is_udp = c.typ == "UDP";
        let proto = if is_udp { "UDP".to_string() } else { "TCP".to_string() };
        let exposed = addr == "*" || addr == "0.0.0.0" || addr == "[::]" || addr == "::" || addr.starts_with("0.0.0.0") || addr.ends_with("::");
        let state = if proto == "UDP" {
            if c.tcp_state == "CONNECTED" { "已连接".into() } else { "监听".into() }
        } else if c.tcp_state.is_empty() {
            "监听".to_string()
        } else {
            c.tcp_state.clone()
        };

        let key = format!("{proto}:{port}");
        let entry = groups.entry(key).or_insert_with(|| Agg {
            proto: proto.clone(),
            port,
            addr: addr.clone(),
            state: state.clone(),
            exposed: false,
            pids: BTreeMap::new(),
        });
        if exposed {
            entry.exposed = true;
            entry.addr = "*".into();
        } else if entry.addr != "*" && !entry.addr.split(", ").any(|x| x == addr) {
            if entry.addr == "" { entry.addr = addr; } else { entry.addr = format!("{}, {}", entry.addr, addr); }
        }
        entry.pids.insert(c.pid, (c.cmd, c.uid));
    }

    // 收集全部 PID，一次 ps 查询拿到完整命令行与可执行路径
    let mut all_pids: HashSet<i32> = HashSet::new();
    for g in groups.values() {
        for &pid in g.pids.keys() {
            if pid > 0 { all_pids.insert(pid); }
        }
    }
    let mut cmd_map: HashMap<i32, String> = HashMap::new();
    let mut rss_map: HashMap<i32, u64> = HashMap::new();
    let mut cwd_map: HashMap<i32, String> = HashMap::new();
    if !all_pids.is_empty() {
        let pids_str: Vec<String> = all_pids.iter().map(|p| p.to_string()).collect();
        let joined = pids_str.join(",");
        let ps = fsutil::run_process("/bin/ps", &["-o", "pid=,rss=,args=", "-p", &joined], 8);
        for line in ps.stdout.lines() {
            let t = line.trim_start();
            let mut parts = t.splitn(3, char::is_whitespace);
            let p0 = parts.next().unwrap_or("");
            let p1 = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            if let Ok(pid) = p0.parse::<i32>() {
                if let Ok(rss_kb) = p1.parse::<u64>() {
                    rss_map.insert(pid, rss_kb * 1024);
                }
                cmd_map.insert(pid, rest.trim_start().to_string());
            }
        }

        let cwd_res = fsutil::run_process("/usr/sbin/lsof", &["-a", "-p", &joined, "-d", "cwd", "-Fn"], 8);
        let mut cur_pid: i32 = 0;
        for line in cwd_res.stdout.lines() {
            if let Some(p) = line.strip_prefix('p') {
                cur_pid = p.trim().parse::<i32>().unwrap_or(0);
            } else if let Some(n) = line.strip_prefix('n') {
                if cur_pid > 0 {
                    cwd_map.insert(cur_pid, n.trim().to_string());
                }
            }
        }
    }

    let mut pid_listen_ports: HashMap<i32, HashSet<u16>> = HashMap::new();
    for g in groups.values() {
        if g.state == "LISTEN" || g.proto == "UDP" {
            for &pid in g.pids.keys() {
                pid_listen_ports.entry(pid).or_default().insert(g.port);
            }
        }
    }

    let mut peers_by_group: HashMap<String, HashMap<(String, u16, bool), u32>> = HashMap::new();
    for (pid, proto, lp, rp) in &raw_links {
        let Some((_, lport)) = split_addr_port(lp) else { continue };
        let Some((rip, rport)) = split_addr_port(rp) else { continue };
        let inbound = pid_listen_ports.get(pid).map(|s| s.contains(&lport)).unwrap_or(false);
        let gk = format!("{proto}:{lport}");
        let entry = peers_by_group.entry(gk).or_default().entry((rip.clone(), rport, inbound)).or_insert(0);
        *entry += 1;
    }

    let mut out = Vec::new();
    for (_k, g) in groups {
        let mut procs = Vec::new();
        for (pid, (fallback_name, uid)) in &g.pids {
            let cmd = cmd_map.get(pid).cloned().unwrap_or_else(|| fallback_name.clone());
            let exe_path = exe_path_of_pid(*pid).unwrap_or_else(|| cmd.split_whitespace().next().unwrap_or("").to_string());
            let name = if !fallback_name.is_empty() { fallback_name.clone() } else {
                Path::new(&exe_path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| cmd.clone())
            };
            let (protected, protect_reason) = process_mgr::evaluate_protection(*pid, &exe_path, &name);
            let app_bundle = process_mgr::extract_app_bundle(&exe_path).or_else(|| {
                // java/node/python 进程可能由 .app 包内 Runtime 启动
                process_mgr::extract_app_bundle(&cmd)
            });
            let (rx_bps, tx_bps) = rates.get(pid).copied().unwrap_or((0.0, 0.0));
            procs.push(PortProcess {
                pid: *pid,
                name,
                command: cmd,
                exe_path,
                cwd: cwd_map.get(pid).cloned().unwrap_or_default(),
                rss_bytes: rss_map.get(pid).copied().unwrap_or(0),
                rx_bps,
                tx_bps,
                user: username_for_uid(*uid),
                protected,
                protect_reason,
                app_bundle,
            });
        }
        procs.sort_by_key(|p| p.pid);

        let gk = format!("{}:{}", g.proto, g.port);
        let mut peers_vec: Vec<PortPeer> = Vec::new();
        let mut ext_lan = 0u32;
        let mut ext_pub = 0u32;
        if let Some(pm) = peers_by_group.get(&gk) {
            for ((ip, pport, inbound), cnt) in pm {
                let sc = classify_peer_ip(ip);
                if *inbound {
                    match sc {
                        PeerScope::Lan => ext_lan += *cnt,
                        PeerScope::Public => ext_pub += *cnt,
                        PeerScope::Local => {}
                    }
                }
                peers_vec.push(PortPeer { ip: ip.clone(), port: *pport, count: *cnt, scope: sc, inbound_to_me: *inbound });
            }
        }
        peers_vec.sort_by(|a, b| b.inbound_to_me.cmp(&a.inbound_to_me).then(b.count.cmp(&a.count)).then(a.ip.cmp(&b.ip)));

        let rx_bps: f64 = procs.iter().map(|p| p.rx_bps).sum();
        let tx_bps: f64 = procs.iter().map(|p| p.tx_bps).sum();

        out.push(PortBinding {
            id: format!("{}:{}:{}", g.proto, g.port, g.state),
            proto: g.proto,
            port: g.port,
            addr: g.addr,
            state: g.state,
            exposed_lan: g.exposed,
            processes: procs,
            peers: peers_vec,
            has_external_access: (ext_lan + ext_pub) > 0,
            external_lan_count: ext_lan,
            external_public_count: ext_pub,
            rx_bps,
            tx_bps,
        });
    }

    out.sort_by(|a, b| {
        // 监听中的排最前，然后按端口号升序
        (a.state != "LISTEN" && a.proto != "UDP")
            .cmp(&(b.state != "LISTEN" && b.proto != "UDP"))
            .then(a.port.cmp(&b.port))
            .then(a.proto.cmp(&b.proto))
    });
    out
}

fn split_addr_port(s: &str) -> Option<(String, u16)> {
    if s.ends_with(":*") {
        return None; // UDP 通配对端，无本地端口绑定时不展示
    }
    let pos = s.rfind(':')?;
    let addr = s[..pos].to_string();
    let pstr = &s[pos + 1..];
    let port: u16 = pstr.parse().ok()?;
    Some((addr, port))
}

fn exe_path_of_pid(pid: i32) -> Option<String> {
    unsafe {
        let mut buf = vec![0u8; 4096];
        let n = libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32);
        if n > 0 {
            buf.truncate(n as usize);
            if let Ok(s) = std::str::from_utf8(&buf) {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// 扫描本机端口：listen_only=true 时只查 TCP LISTEN 与全部 UDP（25ms 级）
pub fn list_ports(listen_only: bool) -> Vec<PortBinding> {
    list_ports_with_rates(listen_only, &HashMap::new())
}

pub fn list_ports_with_rates(listen_only: bool, rates: &HashMap<i32, (f64, f64)>) -> Vec<PortBinding> {
    let mut args = vec!["-nP", "-iTCP", "-iUDP"];
    if listen_only {
        args.push("-sTCP:LISTEN");
    }
    args.extend(["-F", "pcunftT"]);
    let res = fsutil::run_process("/usr/sbin/lsof", &args, 10);
    let text = if !res.stdout.is_empty() { res.stdout } else { String::new() };
    parse_lsof_f_field_with_rates(&text, rates)
}

pub fn classify_peer_ip(ip: &str) -> PeerScope {
    let clean = ip.trim_matches(|c| c == '[' || c == ']');
    let bare = clean.split('%').next().unwrap_or(clean);
    if bare == "::1" || bare == "localhost" || bare.starts_with("127.") {
        return PeerScope::Local;
    }
    if bare.starts_with("192.168.") || bare.starts_with("10.") || bare.starts_with("169.254.") || bare.to_lowercase().starts_with("fe80:") {
        return PeerScope::Lan;
    }
    if bare.starts_with("172.") {
        if let Some(second) = bare.split('.').nth(1).and_then(|x| x.parse::<u32>().ok()) {
            if (16..=31).contains(&second) {
                return PeerScope::Lan;
            }
        }
    }
    PeerScope::Public
}

#[cfg(test)]
mod peer_tests {
    use super::*;

    #[test]
    fn classify_ip_scopes_correctly() {
        assert_eq!(classify_peer_ip("127.0.0.1"), PeerScope::Local);
        assert_eq!(classify_peer_ip("::1"), PeerScope::Local);
        assert_eq!(classify_peer_ip("192.168.1.88"), PeerScope::Lan);
        assert_eq!(classify_peer_ip("172.20.1.5"), PeerScope::Lan);
        assert_eq!(classify_peer_ip("172.32.1.5"), PeerScope::Public);
        assert_eq!(classify_peer_ip("8.8.8.8"), PeerScope::Public);
    }

    #[test]
    fn lsof_established_links_extract_peers_correctly() {
        let sample = "p100\nccaddy\nu501\nf11\ntIPv4\nn*:8080\nTST=LISTEN\np100\nccaddy\nu501\nf12\ntIPv4\nn192.168.1.50:8080->192.168.1.99:52341\nTST=ESTABLISHED\np100\nccaddy\nu501\nf13\ntIPv4\nn192.168.1.50:8080->127.0.0.1:52342\nTST=ESTABLISHED\n";
        let list = parse_lsof_f_field(sample);
        assert_eq!(list.len(), 1);
        let b = &list[0];
        assert!(b.has_external_access, "有 192.168.1.99 连入本端口，应识别为存在外部访问");
        assert_eq!(b.external_lan_count, 1);
        assert!(b.peers.iter().any(|p| p.ip == "192.168.1.99" && p.inbound_to_me && p.scope == PeerScope::Lan));
        assert!(b.peers.iter().any(|p| p.ip == "127.0.0.1" && p.scope == PeerScope::Local));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lsof_fields_and_dedups_v4_v6_same_port() {
        let sample = "p1095\ncOrbStack Helper\nu501\nf87\ntIPv4\nn127.0.0.1:32222\nTST=LISTEN\np100\nccaddy\nu501\nf11\ntIPv4\nn*:8080\nTST=LISTEN\nf12\ntIPv6\nn*:8080\nTST=LISTEN\np200\ncpython3\nu501\nf5\ntIPv4\nn127.0.0.1:8000->127.0.0.1:5000\nTST=ESTABLISHED\n";
        let list = parse_lsof_f_field(sample);
        // *:8080 v4/v6 合并为一个监听项，包含 pid 100
        let star8080: Vec<_> = list.iter().filter(|b| b.port == 8080).collect();
        assert_eq!(star8080.len(), 1, "v4/v6 同端口应合并");
        assert!(star8080[0].exposed_lan);
        assert_eq!(star8080[0].processes.len(), 1);
        assert_eq!(star8080[0].processes[0].pid, 100);
        assert!(!star8080[0].processes[0].protected);
        // LISTEN 排最前
        assert_eq!(list[0].state, "LISTEN");
    }
}

fn username_for_uid(uid: u32) -> String {
    unsafe {
        let pw = libc::getpwuid(uid);
        if !pw.is_null() && !(*pw).pw_name.is_null() {
            let s = std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned();
            if !s.is_empty() { return s; }
        }
    }
    format!("uid={uid}")
}
