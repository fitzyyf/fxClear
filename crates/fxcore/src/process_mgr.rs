use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fsutil;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: i32,
    pub cpu_percent: f32,
    pub mem_bytes: u64,
    pub name: String,
    pub path: String,
    pub protected: bool,
    pub protect_reason: String,
    pub app_bundle: Option<String>,
}

/// 从进程可执行文件路径反推其所属的最外层 .app 包路径
pub fn extract_app_bundle(path: &str) -> Option<String> {
    let idx = path.find(".app/").or_else(|| {
        if path.ends_with(".app") { Some(path.len() - 5) } else { None }
    })?;
    let end = idx + 4;
    let cand = &path[..end];
    if cand.starts_with('/') && cand.ends_with(".app") {
        Some(cand.to_string())
    } else {
        None
    }
}

pub fn evaluate_protection(pid: i32, path: &str, name: &str) -> (bool, String) {
    let self_pid = std::process::id() as i32;
    if pid <= 1 {
        return (true, "系统核心进程（kernel_task / launchd）".into());
    }
    if pid == self_pid {
        return (true, "fxClear 当前进程（保护自身）".into());
    }
    if path.starts_with("/System/") || path.starts_with("/System/Volumes/Preboot/") {
        return (true, "macOS 系统进程（/System 受保护）".into());
    }
    if path.starts_with("/usr/libexec/") || path.starts_with("/usr/sbin/") || path.starts_with("/sbin/") {
        return (true, "系统后台守护进程（禁止误杀）".into());
    }
    if matches!(name, "WindowServer" | "loginwindow" | "securityd" | "mds" | "launchservicesd") {
        return (true, "系统关键服务".into());
    }
    (false, String::new())
}

pub fn parse_ps_output(text: &str) -> Vec<ProcessInfo> {
    let re = regex::Regex::new(r"(?m)^\s*(\d+)\s+([\d.]+)\s+(\d+)\s+(.+?)\s*$").unwrap();
    let mut out = Vec::new();
    for cap in re.captures_iter(text) {
        let Some(pid) = cap.get(1).and_then(|m| m.as_str().parse::<i32>().ok()) else { continue };
        let cpu = cap.get(2).and_then(|m| m.as_str().parse::<f32>().ok()).unwrap_or(0.0);
        let rss_kb = cap.get(3).and_then(|m| m.as_str().parse::<u64>().ok()).unwrap_or(0);
        let path = cap.get(4).map(|m| m.as_str().to_string()).unwrap_or_default();
        let name = Path::new(&path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let (protected, reason) = evaluate_protection(pid, &path, &name);
        let app_bundle = extract_app_bundle(&path);
        out.push(ProcessInfo {
            pid,
            cpu_percent: cpu,
            mem_bytes: rss_kb * 1024,
            name,
            path,
            protected,
            protect_reason: reason,
            app_bundle,
        });
    }
    out
}

pub fn list_processes() -> Vec<ProcessInfo> {
    let res = fsutil::run_process("/bin/ps", &["-axo", "pid,pcpu,rss,comm"], 10);
    if !res.ok() {
        return Vec::new();
    }
    let mut list = parse_ps_output(&res.stdout);
    list.sort_by(|a, b| b.mem_bytes.cmp(&a.mem_bytes));
    list
}

/// 向非保护进程发送信号（force=false 发 SIGTERM 优雅退出，force=true 发 SIGKILL 强制结束）
pub fn signal_process(pid: i32, force: bool) -> Result<String, String> {
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err("安全红线：禁止向 PID 0/1 或 fxClear 自身发送信号".into());
    }
    // 用 ps 复查目标进程路径是否受保护，防止传入系统 PID
    let res = fsutil::run_process("/bin/ps", &["-p", &pid.to_string(), "-o", "comm="], 5);
    let path = res.stdout.trim().to_string();
    let name = Path::new(&path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (prot, reason) = evaluate_protection(pid, &path, &name);
    if prot {
        return Err(format!("已拦截对受保护进程的操作（{reason}）"));
    }
    if path.is_empty() {
        return Ok(format!("进程 PID {pid} 已自行退出"));
    }

    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    let rc = unsafe { libc::kill(pid, sig) };
    if rc == 0 {
        Ok(format!("已向 {} (PID {}) 发送 {} 信号", name, pid, if force { "SIGKILL 强制结束" } else { "SIGTERM 优雅退出" }))
    } else {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EPERM) {
            Err(format!("权限不足：{} (PID {}) 属于 root 或其他用户，无法在用户态结束（请使用终端 sudo）", name, pid))
        } else {
            Err(format!("结束进程失败：{err}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_and_extracts_bundle_and_protects_system() {
        let sample = "  PID  %CPU    RSS COMM\n    1   0.1  12345 /sbin/launchd\n  501   2.5 524288 /Applications/OrbStack.app/Contents/MacOS/OrbStack\n  999   0.0   1024 /Users/tester/Library/Application Support/My App/Helper Tool\n";
        let list = parse_ps_output(sample);
        assert_eq!(list.len(), 3);
        assert!(list[0].protected);
        assert!(!list[1].protected);
        assert_eq!(list[1].app_bundle.as_deref(), Some("/Applications/OrbStack.app"));
        assert_eq!(list[1].mem_bytes, 524288 * 1024);
        assert_eq!(list[2].name, "Helper Tool");
        assert_eq!(extract_app_bundle("/Applications/Google Chrome.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper"), Some("/Applications/Google Chrome.app".into()));
        // 绝对禁止杀自身与 PID 1
        assert!(signal_process(1, true).is_err());
        assert!(signal_process(std::process::id() as i32, true).is_err());
    }
}
