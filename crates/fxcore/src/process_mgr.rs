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

/// 纯函数：从 `ps -p <pid> -o stat=` 的输出判断是否仍在运行（僵尸态 Z 已终止只是尚未被父进程回收，视为已退出）。
pub fn parse_running_from_stat(stat_text: &str, ps_ok: bool) -> bool {
    if !ps_ok {
        return false;
    }
    let s = stat_text.trim();
    !s.is_empty() && !s.starts_with('Z')
}

/// 查询进程是否仍在运行（含僵尸排除）；用于结束进程后的真实退出核验。
pub fn process_is_running(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    if unsafe { libc::kill(pid, 0) } != 0 {
        return std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
    }
    let res = fsutil::run_process("/bin/ps", &["-p", &pid.to_string(), "-o", "stat="], 3);
    parse_running_from_stat(&res.stdout, res.ok())
}

/// 向非保护进程发送信号（force=false 发 SIGTERM 优雅退出，force=true 发 SIGKILL 强制结束）
/// 通过 macOS libproc 内核接口直接读取进程可执行路径，避免 fork 外部 ps 子进程造成延迟与超时。
pub fn process_executable_path(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    let mut buf = vec![0u8; 4096];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    let len = (n as usize).min(buf.len());
    let bytes = &buf[..len];
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    if end == 0 { None } else { Some(String::from_utf8_lossy(&bytes[..end]).into_owned()) }
}

pub fn signal_process(pid: i32, force: bool) -> Result<String, String> {
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err("安全红线：禁止向 PID 0/1 或 fxClear 自身发送信号".into());
    }
    let exited_check = || unsafe { libc::kill(pid, 0) } != 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    if exited_check() {
        return Ok(format!("进程 PID {pid} 已自行退出"));
    }
    // 优先用内核 libproc 接口毫秒级复查路径（零子进程 fork）；失败时再回退 ps 一次
    let mut path = process_executable_path(pid).unwrap_or_default();
    if path.is_empty() {
        let res = fsutil::run_process("/bin/ps", &["-p", &pid.to_string(), "-o", "comm="], 3);
        path = res.stdout.trim().to_string();
    }
    if path.is_empty() {
        if exited_check() {
            return Ok(format!("进程 PID {pid} 已自行退出"));
        }
        return Err(format!("无法确认进程 PID {pid} 的可执行路径，已保护跳过（未发送结束信号）"));
    }
    let name = Path::new(&path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (prot, reason) = evaluate_protection(pid, &path, &name);
    if prot {
        return Err(format!("已拦截对受保护进程的操作（{reason}）"));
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
        assert!(!process_is_running(999_999));
    }

    #[test]
    fn stat_parsing_excludes_zombie_and_dead() {
        assert!(parse_running_from_stat("Ss\n", true));
        assert!(parse_running_from_stat("R+\n", true));
        assert!(!parse_running_from_stat("Z\n", true), "僵尸进程应视为已退出");
        assert!(!parse_running_from_stat("", true), "空输出表示进程不存在");
        assert!(!parse_running_from_stat("Ss\n", false), "ps 非零退出码表示进程不存在");
    }
}
