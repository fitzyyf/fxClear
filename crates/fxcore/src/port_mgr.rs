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
    pub user: String,
    pub protected: bool,
    pub protect_reason: String,
    pub app_bundle: Option<String>,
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
}

pub fn parse_lsof_f_field(text: &str) -> Vec<PortBinding> {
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
    let mut cur: Option<RawConn> = None;


    for line in text.lines() {
        let mut ch = line.chars();
        let Some(tag) = ch.next() else { continue };
        let val = ch.as_str();
        match tag {
            'p' => {
                if let Some(c) = cur.take() {
                    if !c.name.is_empty() { conns.push(c); }
                }
                current_pid = val.trim().parse::<i32>().unwrap_or(0);
                current_cmd.clear();
                current_uid = 0;
            }
            'c' => current_cmd = val.trim().to_string(),
            'u' => current_uid = val.trim().parse::<u32>().unwrap_or(0),
            'f' => {
                if let Some(c) = cur.take() {
                    if !c.name.is_empty() { conns.push(c); }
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
        if !c.name.is_empty() { conns.push(c); }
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
    if !all_pids.is_empty() {
        let pids_str: Vec<String> = all_pids.iter().map(|p| p.to_string()).collect();
        let joined = pids_str.join(",");
        let ps = fsutil::run_process("/bin/ps", &["-o", "pid=,args=", "-p", &joined], 8);
        for line in ps.stdout.lines() {
            let t = line.trim_start();
            if let Some(sp) = t.find(char::is_whitespace) {
                if let Ok(pid) = t[..sp].parse::<i32>() {
                    cmd_map.insert(pid, t[sp..].trim().to_string());
                }
            }
        }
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
            procs.push(PortProcess {
                pid: *pid,
                name,
                command: cmd,
                exe_path,
                user: username_for_uid(*uid),
                protected,
                protect_reason,
                app_bundle,
            });
        }
        procs.sort_by_key(|p| p.pid);
        out.push(PortBinding {
            id: format!("{}:{}:{}", g.proto, g.port, g.state),
            proto: g.proto,
            port: g.port,
            addr: g.addr,
            state: g.state,
            exposed_lan: g.exposed,
            processes: procs,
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
    let mut args = vec!["-nP", "-iTCP", "-iUDP"];
    if listen_only {
        args.push("-sTCP:LISTEN");
    }
    args.extend(["-F", "pcunftT"]);
    let res = fsutil::run_process("/usr/sbin/lsof", &args, 10);
    // lsof 部分连接权限受限时也会返回非 0 但 stdout 有内容，所以不能要求 res.ok()
    let text = if !res.stdout.is_empty() { res.stdout } else { String::new() };
    parse_lsof_f_field(&text)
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
