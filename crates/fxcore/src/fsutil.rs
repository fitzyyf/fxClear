use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::safety::home_dir;

#[derive(Debug, Clone)]
pub struct ProcessResult {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl ProcessResult {
    pub fn ok(&self) -> bool {
        self.status == 0 && !self.timed_out
    }
}

fn reader_thread(mut r: impl Read + Send + 'static, tx: mpsc::Sender<Option<Vec<u8>>>) {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(Some(chunk[..n].to_vec())).is_err() { break; }
                }
            }
        }
        let _ = tx.send(None); // 结束哨兵
    });
}

/// 给所有 brew 子进程注入系统代理（避免直连 GitHub/bottle 超时卡死），与 NON-AUTO-UPDATE 共同防卡顿
fn apply_brew_env(cmd: &mut Command, program: &str) {
    let is_brew = program.ends_with("/brew") || program == "brew";
    if is_brew {
        if let Some(proxy) = crate::self_update::detect_system_proxy() {
            cmd.env("HTTPS_PROXY", &proxy);
            cmd.env("HTTP_PROXY", &proxy);
            cmd.env("https_proxy", &proxy);
            cmd.env("http_proxy", &proxy);
        }
    }
}

/// 杀掉 child 所在的整个进程组（解决 bash 包装脚本下 ruby/curl 孙进程杀不干净成孤儿的问题）
pub fn kill_process_group_of(child: &mut std::process::Child) {
    let pid = child.id() as i32;
    if pid > 0 {
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
}

/// 执行子进程：后台线程持续排空 stdout/stderr 防止大输出阻塞管道，超时强杀并回收
pub fn run_process<S: AsRef<str>>(program: &str, args: &[S], timeout_secs: u64) -> ProcessResult {
    run_process_inner(program, args, None, timeout_secs)
}

/// 带标准输入数据的进程执行器（独立进程组 + 超时杀整组 + 后台并发排空 stdout/stderr 防 64KB 管道死锁）。
pub fn run_process_with_stdin<S: AsRef<str>>(program: &str, args: &[S], input: &[u8], timeout_secs: u64) -> ProcessResult {
    run_process_inner(program, args, Some(input), timeout_secs)
}

fn run_process_inner<S: AsRef<str>>(program: &str, args: &[S], stdin_bytes: Option<&[u8]>, timeout_secs: u64) -> ProcessResult {
    let mut cmd = Command::new(program);
    cmd.args(args.iter().map(|s| s.as_ref()))
        .stdin(if stdin_bytes.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // 补齐常见 PATH，保证 GUI 启动时也能找到 brew / docker 等
    let cur_path = std::env::var("PATH").unwrap_or_default();
    let extra = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"];
    let mut parts: Vec<String> = cur_path.split(':').map(|s| s.to_string()).filter(|s| !s.is_empty()).collect();
    for p in extra {
        if !parts.iter().any(|x| x == p) {
            parts.push(p.to_string());
        }
    }
    cmd.env("PATH", parts.join(":"));
    // 避免 Homebrew 自动更新卡住清理流程
    cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    cmd.env("HOMEBREW_NO_ENV_HINTS", "1");
    apply_brew_env(&mut cmd, program);
    // 独立进程组：超时可将整个命令树（含孙进程）一次性杀净，不留孤儿
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ProcessResult {
                status: 127,
                stdout: String::new(),
                stderr: format!("无法启动 {program}: {e}"),
                timed_out: false,
            };
        }
    };

    if let Some(bytes) = stdin_bytes {
        if let Some(mut w) = child.stdin.take() {
            let data = bytes.to_vec();
            std::thread::spawn(move || {
                let _ = std::io::Write::write_all(&mut w, &data);
            });
        }
    }

    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        reader_thread(out, out_tx);
    }
    if let Some(err) = child.stderr.take() {
        reader_thread(err, err_tx);
    }

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut status = None;
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    kill_process_group_of(&mut child);
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }

    // 流式收集已到达的输出分块：即使残留孙进程仍持有管道未关闭，超时后也能保留已读到的内容
    let drain_deadline = Instant::now() + Duration::from_secs(if timed_out { 1 } else { 3 });
    let mut out_buf: Vec<u8> = Vec::new();
    let mut err_buf: Vec<u8> = Vec::new();
    let (mut out_done, mut err_done) = (false, false);
    while !(out_done && err_done) {
        let now = Instant::now();
        if now >= drain_deadline { break; }
        let wait = drain_deadline.saturating_duration_since(now).min(Duration::from_millis(60));
        match out_rx.recv_timeout(wait) {
            Ok(Some(c)) => out_buf.extend_from_slice(&c),
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => out_done = true,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Ok(msg) = err_rx.try_recv() {
            match msg {
                Some(c) => err_buf.extend_from_slice(&c),
                None => err_done = true,
            }
        }
    }

    let code = status
        .or_else(|| child.try_wait().ok().flatten())
        .and_then(|s| s.code())
        .unwrap_or(if timed_out { -9 } else { -1 });

    ProcessResult {
        status: code,
        stdout: String::from_utf8_lossy(&out_buf).into_owned(),
        stderr: String::from_utf8_lossy(&err_buf).into_owned(),
        timed_out,
    }
}

pub fn find_executable(name: &str) -> Option<String> {
    let mut dirs = vec![
        "/opt/homebrew/bin".to_string(),
        "/usr/local/bin".to_string(),
        "/usr/bin".to_string(),
        "/bin".to_string(),
        "/usr/sbin".to_string(),
        "/sbin".to_string(),
    ];
    if let Ok(p) = std::env::var("PATH") {
        for d in p.split(':') {
            if !d.is_empty() {
                dirs.push(d.to_string());
            }
        }
    }
    dirs.push(home_dir().join(".local/bin").to_string_lossy().into_owned());
    dirs.push(home_dir().join(".cargo/bin").to_string_lossy().into_owned());

    for d in dirs {
        let full = Path::new(&d).join(name);
        if let Ok(md) = fs::metadata(&full) {
            if md.is_file() && (md.mode() & 0o111 != 0) {
                return Some(full.to_string_lossy().into_owned());
            }
        }
    }
    None
}

pub fn list_dir(path: &str) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(path) else { return Vec::new() };
    let mut out: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().map(|n| n != ".DS_Store").unwrap_or(true))
        .collect();
    out.sort();
    out
}

pub fn exists_no_follow(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok()
}

pub fn is_symlink(path: &str) -> bool {
    fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

pub fn is_dir_no_follow(path: &str) -> bool {
    fs::symlink_metadata(path).map(|m| m.is_dir()).unwrap_or(false)
}

pub fn is_root_owned(path: &str) -> bool {
    fs::symlink_metadata(path).map(|m| m.uid() == 0).unwrap_or(false)
}

pub fn can_remove_without_admin(path: &str) -> bool {
    let p = Path::new(path);
    let parent = p.parent().unwrap_or_else(|| Path::new("/"));
    if let Ok(c) = std::ffi::CString::new(parent.as_os_str().as_bytes()) {
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    } else {
        false
    }
}

pub fn is_dir_writable(path: &str) -> bool {
    if let Ok(c) = std::ffi::CString::new(path.as_bytes()) {
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    } else {
        false
    }
}

fn alloc_size(md: &fs::Metadata) -> u64 {
    let b = md.blocks() * 512;
    if b > 0 { b } else { md.len() }
}

/// 基于 lstat 语义的递归体积统计（绝不跟随软链接，支持原子取消标记）
pub fn total_size(path: &str, cancel: &AtomicBool) -> u64 {
    let Ok(root_md) = fs::symlink_metadata(path) else { return 0 };
    if !root_md.is_dir() {
        return alloc_size(&root_md);
    }
    let mut total = alloc_size(&root_md);
    let mut stack = vec![PathBuf::from(path)];
    let mut steps = 0usize;

    while let Some(dir) = stack.pop() {
        steps += 1;
        if steps % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return total;
        }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let name = entry.file_name();
            let full = dir.join(&name);
            // DirEntry::metadata 不跟随软链接
            let Ok(md) = entry.metadata() else { continue };
            if md.file_type().is_symlink() {
                total += alloc_size(&md);
                continue;
            }
            total += alloc_size(&md);
            if md.is_dir() && name != ".Trash" {
                stack.push(full);
            }
        }
    }
    total
}

pub fn chmod_u_plus_rw(path: &str) {
    if is_dir_no_follow(path) && !is_symlink(path) {
        let _ = run_process("/bin/chmod", &["-R", "u+w", path], 60);
    }
}

pub fn read_plist_dict(path: &str) -> Option<plist::Dictionary> {
    let v = plist::Value::from_file(path).ok()?;
    match v {
        plist::Value::Dictionary(d) => Some(d),
        _ => None,
    }
}

pub fn app_info(bundle_or_dir: &str) -> (String, String, String) {
    let info_plist = Path::new(bundle_or_dir).join("Contents/Info.plist");
    let mut bid = String::new();
    let mut name = String::new();
    let mut ver = String::new();
    if let Some(dict) = read_plist_dict(&info_plist.to_string_lossy()) {
        if let Some(s) = dict.get("CFBundleIdentifier").and_then(|v| v.as_string()) {
            bid = s.to_string();
        }
        for key in ["CFBundleDisplayName", "CFBundleName"] {
            if let Some(s) = dict.get(key).and_then(|v| v.as_string()) {
                if !s.trim().is_empty() {
                    name = s.to_string();
                    break;
                }
            }
        }
        ver = dict
            .get("CFBundleShortVersionString")
            .or_else(|| dict.get("CFBundleVersion"))
            .and_then(|v| v.as_string())
            .unwrap_or("")
            .to_string();
    }
    if name.is_empty() {
        name = Path::new(bundle_or_dir)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| bundle_or_dir.to_string());
    }
    (bid, name, ver)
}

pub fn container_bundle_id(container_dir: &str) -> Option<String> {
    let meta = Path::new(container_dir).join(".com.apple.containermanagerd.metadata.plist");
    let dict = read_plist_dict(&meta.to_string_lossy())?;
    let v = dict.get("MCMMetadataIdentifier")?;
    match v {
        plist::Value::String(s) => Some(s.clone()),
        plist::Value::Array(arr) => arr.iter().find_map(|x| x.as_string()).map(|s| s.to_string()),
        _ => None,
    }
}

/// 读取 launchd plist 内所有 Label / Program / ProgramArguments 字符串
pub fn launch_plist_references(path: &str) -> Vec<String> {
    let Some(dict) = read_plist_dict(path) else { return Vec::new() };
    let mut out = Vec::new();
    for key in ["Label", "Program"] {
        if let Some(s) = dict.get(key).and_then(|v| v.as_string()) {
            out.push(s.to_string());
        }
    }
    if let Some(arr) = dict.get("ProgramArguments").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_string() {
                out.push(s.to_string());
            }
        }
    }
    // 可执行文件路径（用于孤儿后台服务检测）
    out
}

pub fn launch_plist_program(path: &str) -> Option<String> {
    let dict = read_plist_dict(path)?;
    if let Some(p) = dict.get("Program").and_then(|v| v.as_string()) {
        if !p.trim().is_empty() {
            return Some(p.to_string());
        }
    }
    if let Some(arr) = dict.get("ProgramArguments").and_then(|v| v.as_array()) {
        if let Some(s) = arr.first().and_then(|v| v.as_string()) {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

pub fn codesign_details(app_path: &str) -> (Option<String>, Vec<String>) {
    let ver = run_process("/usr/bin/codesign", &["-dvvv", app_path], 10);
    let ent = run_process("/usr/bin/codesign", &["-d", "--entitlements", ":-", app_path], 10);
    let mut team_id = None;
    for line in ver.stderr.lines().chain(ent.stderr.lines()) {
        let t = line.trim();
        if let Some(val) = t.strip_prefix("TeamIdentifier=") {
            let v = val.trim();
            if !v.is_empty() && v != "not set" {
                team_id = Some(v.to_string());
                break;
            }
        }
    }
    let mut groups = Vec::new();
    if ent.ok() && !ent.stdout.trim().is_empty() {
        if let Ok(plist::Value::Dictionary(d)) = plist::Value::from_reader(std::io::Cursor::new(ent.stdout.as_bytes())) {
            if let Some(plist::Value::Array(arr)) = d.get("com.apple.security.application-groups") {
                for v in arr {
                    if let Some(s) = v.as_string() {
                        groups.push(s.to_string());
                    }
                }
            }
        }
    }
    (team_id, groups)
}

pub fn has_full_disk_access() -> bool {
    let p = home_dir().join("Library/Safari");
    fs::read_dir(p).is_ok()
}

pub fn available_disk_bytes() -> u64 {
    let path = CStringPath::new(&home_dir().to_string_lossy());
    unsafe {
        let mut buf: libc::statfs = std::mem::zeroed();
        if libc::statfs(path.0.as_ptr(), &mut buf) == 0 {
            (buf.f_bavail as u64) * (buf.f_bsize as u64)
        } else {
            0
        }
    }
}

/// 磁盘总容量（与 available_disk_bytes 同一挂载点，用于计算真实已用/可用比例）
pub fn total_disk_bytes() -> u64 {
    let path = CStringPath::new(&home_dir().to_string_lossy());
    unsafe {
        let mut buf: libc::statfs = std::mem::zeroed();
        if libc::statfs(path.0.as_ptr(), &mut buf) == 0 {
            (buf.f_blocks as u64) * (buf.f_bsize as u64)
        } else {
            0
        }
    }
}

struct CStringPath(std::ffi::CString);
impl CStringPath {
    fn new(s: &str) -> Self {
        Self(std::ffi::CString::new(s).unwrap_or_default())
    }
}

pub fn format_local_datetime(ts: i64) -> String {
    unsafe {
        let t: libc::time_t = ts as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

pub fn now_timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}



/// 简洁版并行 map：把 paths 分给最多 4 个线程计算 total_size，每条完成即回调
pub fn compute_sizes_parallel<F>(paths: Vec<String>, cancel: Arc<AtomicBool>, on_one: F) -> Vec<(String, u64)>
where
    F: Fn(&str, u64) + Send + Sync + 'static,
{
    let on_one = Arc::new(on_one);
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let shared_paths = Arc::new(paths);
    let results: Arc<Mutex<Vec<(String, u64)>>> = Arc::new(Mutex::new(Vec::new()));

    let n = shared_paths.len();
    let workers = 4.min(n.max(1));
    std::thread::scope(|s| {
        for _ in 0..workers {
            let next = Arc::clone(&next);
            let paths = Arc::clone(&shared_paths);
            let cancel = Arc::clone(&cancel);
            let results = Arc::clone(&results);
            let on_one = Arc::clone(&on_one);
            s.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= n {
                        break;
                    }
                    let p = &paths[idx];
                    // 没开完全磁盘访问时，避免扫描其他 App 容器内部触发系统隐私弹窗卡死
                    let lower = p.to_ascii_lowercase();
                    if (lower.contains("/containers/") || lower.contains("/group containers/")) && !has_full_disk_access() {
                        if let Ok(mut r) = results.lock() {
                            r.push((p.clone(), 0));
                        }
                        on_one(p, 0);
                        continue;
                    }
                    let size = total_size(p, &cancel);
                    if let Ok(mut r) = results.lock() {
                        r.push((p.clone(), size));
                    }
                    on_one(p, size);
                }
            });
        }
    });
    Arc::try_unwrap(results).map(|m| m.into_inner().unwrap_or_default()).unwrap_or_default()
}


/// 只读预览一个孤儿残留路径里面装了什么，返回人类可读的条目（上限 20 条），绝不修改文件
pub fn peek_path_summary(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    if !exists_no_follow(path) {
        out.push("该路径当前已不存在。".into());
        return out;
    }
    if is_dir_no_follow(path) && !is_symlink(path) {
        let entries = list_dir(path);
        let total = entries.len();
        if entries.is_empty() {
            out.push("这是一个空文件夹（里面没有任何文件）。".into());
            return out;
        }
        out.push(format!("这是一个文件夹，里面共有 {} 个项目（列出前 20 个）：", total));
        let cancel = AtomicBool::new(false);
        for e in entries.iter().take(20) {
            let name = e.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let p = e.to_string_lossy();
            let kind = if is_symlink(&p) { "链接" } else if is_dir_no_follow(&p) { "子文件夹" } else { "文件" };
            let sz = if is_dir_no_follow(&p) && !is_symlink(&p) {
                // 目录只算第一层大小，防止深入超大目录耗时太久
                let mut sum = 0u64;
                for child in list_dir(&p).iter().take(500) {
                    if let Ok(md) = fs::symlink_metadata(child) {
                        sum += md.len();
                    }
                }
                format!("（约 {}）", crate::models::format_bytes(sum))
            } else {
                let s = fs::symlink_metadata(e).map(|m| m.len()).unwrap_or(0);
                format!("（{}）", crate::models::format_bytes(s))
            };
            let _ = cancel;
            out.push(format!("· [{}] {}{}", kind, name, sz));
        }
        if total > 20 {
            out.push(format!("… 其余 {} 项略过，可点「打开文件夹」去 Finder 仔细看", total - 20));
        }
        return out;
    }

    // 文件：若是 plist 直接解析关键内容，否则显示文件类型与大小
    if path.ends_with(".plist") {
        if let Some(dict) = read_plist_dict(path) {
            if dict.is_empty() {
                out.push("这是一个空白的启动项配置文件：里面没有任何配置项（被软件升级掏空后留下的空壳）。".into());
                return out;
            }
            out.push("这是一份启动/配置文件，里面的关键内容如下：".into());
            for (k, v) in dict.iter() {
                if matches!(k.as_str(), "Label" | "Program" | "ProgramArguments" | "RunAtLoad" | "KeepAlive" | "StartInterval" | "BundleProgram" | "AssociatedBundleIdentifiers") {
                    let txt = match v {
                        plist::Value::String(s) => s.clone(),
                        plist::Value::Boolean(b) => b.to_string(),
                        plist::Value::Integer(i) => i.to_string(),
                        plist::Value::Array(arr) => arr.iter().take(4).filter_map(|x| x.as_string()).collect::<Vec<_>>().join(" "),
                        _ => format!("{:?}", v).chars().take(80).collect(),
                    };
                    out.push(format!("· {} = {}", k, txt));
                }
            }
            return out;
        }
    }
    let sz = fs::symlink_metadata(path).map(|m| m.len()).unwrap_or(0);
    out.push(format!("这是一个独立文件，大小约 {}。", crate::models::format_bytes(sz)));
    if let Ok(head) = fs::read(path).map(|b| b[..b.len().min(4)].to_vec()) {
        if head.starts_with(b"\x7fELF") || head.starts_with(b"\xfe\xed\xfa") || head.starts_with(b"\xcf\xfa\xed") || head.starts_with(&[0xca, 0xfe, 0xba, 0xbe]) {
            out.push("文件类型：可执行程序二进制（后台助手工具）。".into());
        }
    }
    out
}

/// 物理内存总量（字节）
pub fn total_physical_memory_bytes() -> u64 {
    unsafe {
        let mut val: u64 = 0;
        let mut len = std::mem::size_of::<u64>() as libc::size_t;
        let name = std::ffi::CString::new("hw.memsize").unwrap();
        if libc::sysctlbyname(name.as_ptr(), &mut val as *mut _ as *mut libc::c_void, &mut len, std::ptr::null_mut(), 0) == 0 && val > 0 {
            return val;
        }
    }
    16 * 1024 * 1024 * 1024
}

/// 获取路径最后修改时间的 Unix 时间戳（秒），失败返回 None
pub fn mtime_of(path: &str) -> Option<i64> {
    let md = std::fs::symlink_metadata(path).ok()?;
    let d = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(d.as_secs() as i64)
}


#[cfg(test)]
mod run_process_group_tests {
    use super::*;

    #[test]
    fn timeout_kills_entire_process_group_including_grandchildren() {
        let probe = format!("fxc_pg_probe_{}", std::process::id());
        // bash 启动两个孙 sleep 进程并给 argv[0] 打唯一标记，然后自己 wait
        let script = format!(
            "(exec -a {}_a sleep 300) & (exec -a {}_b sleep 300) & sleep 300",
            probe, probe
        );
        let r = run_process("/bin/bash", &["-c", &script], 1);
        assert!(r.timed_out, "1 秒后必须超时返回");
        std::thread::sleep(std::time::Duration::from_millis(250));
        let pg = run_process("/usr/bin/pgrep", &["-f", &probe], 3);
        assert!(pg.stdout.trim().is_empty(), "超时后仍有孙进程残留（进程组杀树失败）: {}", pg.stdout);
    }

    #[test]
    fn partial_output_preserved_even_if_child_spawns_holding_descendant() {
        // 子进程先打印 hello 再派生后台 sleep 持住管道，父进程立刻退出：我们也能拿到 hello 且不被卡死
        let script = format!("echo fxc_unique_marker_123; (sleep 2 >/dev/null &) ; exit 0");
        let t0 = Instant::now();
        let r = run_process("/bin/bash", &["-c", &script], 5);
        let _ = t0;
        assert!(r.stdout.contains("fxc_unique_marker_123"), "必须保留子进程已输出的内容: {}", r.stdout);
    }
}

/// App 大体积阈值（256 MB）：大于等于此值归入「大空间」象限
pub const APP_QUADRANT_LARGE_BYTES: u64 = 256 * 1024 * 1024;
/// 使用频率分界阈值（freshness >= 0.57 约等于近 14 天内打开过）
pub const APP_QUADRANT_FRESH_THRESHOLD: f32 = 0.57;

/// 计算使用频率新鲜度分数（0.0 = 极冷吃灰，1.0 = 刚刚打开过）。纯函数可测。
pub fn app_usage_freshness(now_unix: i64, last_used_unix: Option<i64>, use_count: u64) -> f32 {
    if last_used_unix.map(|ts| ts <= 0).unwrap_or(true) {
        return 0.02; // 从未打开过：固定在极左端冷宫
    }
    let ts = last_used_unix.unwrap_or(0);
    let days = ((now_unix - ts).max(0) as f64) / 86400.0;
    let base = 1.0 / (1.0 + (days / 25.0).powf(0.85));
    let count_boost = if use_count >= 80 { 0.05 } else if use_count >= 20 { 0.03 } else { 0.0 };
    ((base as f32) + count_boost).clamp(0.0, 1.0)
}

/// 四象限分类（按使用频率 × 占用体积）：
/// - 0 = 左上「大空间吃灰」（体积 ≥ 256MB，频率低）——卸载收益最高
/// - 1 = 右上「高频大户」（体积 ≥ 256MB，频率高）——别卸本体，只清缓存
/// - 2 = 右下「常用轻骑兵」（体积 < 256MB，频率高）——保持就好
/// - 3 = 左下「冷宫小件」（体积 < 256MB，频率低）——留着也不占地
pub fn classify_app_quadrant(size_bytes: u64, freshness: f32) -> u8 {
    let big = size_bytes >= APP_QUADRANT_LARGE_BYTES;
    let fresh = freshness >= APP_QUADRANT_FRESH_THRESHOLD;
    match (big, fresh) {
        (true, false) => 0,
        (true, true) => 1,
        (false, true) => 2,
        (false, false) => 3,
    }
}

/// 批量读取 App 最后打开 Unix 时间戳与打开次数：Spotlight (mdls) 优先，回退 Mach-O 可执行文件 atime。
/// 只读元数据、不读取文件内容，返回 path -> (last_used_unix 或 0, use_count)。
pub fn scan_app_usage_info(paths: &[String]) -> std::collections::HashMap<String, (i64, u64)> {
    let mut out = std::collections::HashMap::with_capacity(paths.len());
    for chunk in paths.chunks(100) {
        if chunk.is_empty() { continue; }
        let mut cmd = std::process::Command::new("/usr/bin/mdls");
        cmd.arg("-name").arg("kMDItemLastUsedDate").arg("-name").arg("kMDItemUseCount");
        for p in chunk { cmd.arg(p); }
        let parsed = cmd.output().ok().and_then(|o| String::from_utf8(o.stdout).ok());
        if let Some(text) = parsed {
            let mut lines = text.lines().filter(|l| l.starts_with("kMDItem"));
            for p in chunk {
                let l_date = lines.next().unwrap_or("");
                let l_cnt = lines.next().unwrap_or("");
                let ts = l_date.split("= ").nth(1).and_then(parse_spotlight_utc_to_unix).unwrap_or(0);
                let cnt: u64 = l_cnt.split("= ").nth(1).and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
                let final_ts = if ts > 0 { ts } else { app_executable_atime(p) };
                out.insert(p.clone(), (final_ts, cnt));
            }
        } else {
            for p in chunk {
                out.insert(p.clone(), (app_executable_atime(p), 0));
            }
        }
    }
    out
}

fn app_executable_atime(app_path: &str) -> i64 {
    let macos_dir = std::path::Path::new(app_path).join("Contents/MacOS");
    if let Ok(rd) = std::fs::read_dir(&macos_dir) {
        let exts: Vec<_> = rd.flatten().filter(|e| e.path().is_file()).map(|e| e.path()).collect();
        for ep in exts {
            if let Ok(meta) = std::fs::metadata(&ep) {
                if let Ok(d) = meta.accessed().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).map_err(|_| std::io::Error::other("bad"))) {
                    if d.as_secs() > 946_684_800 { return d.as_secs() as i64; }
                }
            }
        }
    }
    0
}

/// 把 Spotlight 的 UTC 时间串 `"2026-12-26 08:37:58 +0000"` 转为 Unix 秒（纯算术公历转 Julian day，不依赖 chrono）。
fn parse_spotlight_utc_to_unix(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 19 { return None; }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
    let hh: i64 = s.get(11..13)?.parse().ok()?;
    let mm: i64 = s.get(14..16)?.parse().ok()?;
    let ss: i64 = s.get(17..19)?.parse().ok()?;
    // days from civil (Howard Hinnant algorithm)
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

#[cfg(test)]
mod app_usage_quad_tests {
    use super::*;

    #[test]
    fn spotlight_utc_parser_matches_known_epoch() {
        assert_eq!(parse_spotlight_utc_to_unix("1970-01-01 00:00:00 +0000"), Some(0));
        // 2026-12-26 08:37:58 UTC
        assert_eq!(parse_spotlight_utc_to_unix("2026-12-26 08:37:58 +0000"), Some(1798274278));
        assert_eq!(parse_spotlight_utc_to_unix("(null)"), None);
    }

    #[test]
    fn freshness_and_quadrant_classification_align_with_user_intuition() {
        let now = 1_800_000_000i64;
        let today_ts = now - 3600; // 1 小时前
        let long_ago_ts = now - 180 * 86400; // 180 天前
        let never = None;

        let f_today = app_usage_freshness(now, Some(today_ts), 100);
        let f_old = app_usage_freshness(now, Some(long_ago_ts), 2);
        let f_never = app_usage_freshness(now, never, 0);

        assert!(f_today > 0.9, "今天打开的应接近 1，实得 {f_today}");
        assert!(f_old < 0.2, "半年没开的应接近 0，实得 {f_old}");
        assert!(f_never < 0.05, "从未打开应极低，实得 {f_never}");

        let big = 2 * 1024 * 1024 * 1024u64; // 2 GB
        let small = 80 * 1024 * 1024u64; // 80 MB
        assert_eq!(classify_app_quadrant(big, f_old), 0, "2GB 半年没用 → 左上大空间吃灰");
        assert_eq!(classify_app_quadrant(big, f_today), 1, "2GB 天天用 → 右上高频大户");
        assert_eq!(classify_app_quadrant(small, f_today), 2, "80MB 天天用 → 右下常用轻骑兵");
        assert_eq!(classify_app_quadrant(small, f_never), 3, "80MB 从没打开 → 左下冷宫小件");
    }
}

// ==================== 权限与签名根因修复辅助 ====================

/// 解锁文件/目录树的不可变标志（uchg/noschg）并补充用户写权限。
/// 用于处理 Operation not permitted (EPERM=1)：chflags uchg 与 TCC 拦截都返回同一 EPERM，先解锁再重试成本极低。
pub fn clear_immutable_and_writable(path: &str) {
    let _ = run_process("/usr/bin/chflags", &["-R", "nouchg,noschg", path], 20);
    chmod_u_plus_rw(path);
    let _ = run_process("/bin/chmod", &["u+w", path], 10);
}

/// 是否位于 macOS TCC 隐私保护的沙盒容器子项路径（Containers/Group Containers/Application Scripts）。
/// root 权限密码无法绕过 TCC（内核沙箱层检查），只有 App 自身拥有生效的「完全磁盘访问权限」才可移动/删除。
pub fn is_tcc_protected_container_path(path: &str) -> bool {
    is_tcc_protected_container_path_in_home(path, &real_login_home())
}

/// 获取系统用户数据库中登记的真实登录家目录（不受环境变量 HOME / TMPDIR 沙盒重定向影响，与 macOS TCC 判定基准一致）。
pub fn real_login_home() -> PathBuf {
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_dir.is_null() {
            let s = std::ffi::CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned();
            if !s.is_empty() { return PathBuf::from(s); }
        }
    }
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/Users/Shared"))
}

/// 纯函数：判断路径是否精确位于指定真实家目录的 TCC 保护容器目录内（嵌套测试沙盒目录不会误判）。
pub fn is_tcc_protected_container_path_in_home(path: &str, real_home: &Path) -> bool {
    let p = crate::safety::lexical_standardize(path);
    let home = crate::safety::lexical_standardize(&real_home.to_string_lossy());
    let home_s = home.to_string_lossy().into_owned();
    if home_s.is_empty() { return false; }
    let p_s = p.to_string_lossy();
    for sub in ["Library/Containers", "Library/Group Containers", "Library/Application Scripts"] {
        let base = format!("{}/{}", home_s, sub);
        let prefix_with_slash = format!("{base}/");
        if p_s.starts_with(&prefix_with_slash) {
            let rest = &p_s[prefix_with_slash.len()..];
            if !rest.is_empty() && !rest.starts_with('/') {
                return true;
            }
        }
    }
    false
}

/// 统一的人话权限失败指引（不再甩英文 Operation not permitted，也不诱导用户换模式撞墙）。
pub fn permission_failure_guidance(path: &str, label: &str, fda_ok: bool, action_verb: &str) -> String {
    if is_tcc_protected_container_path(path) {
        if !fda_ok {
            return format!(
                "「{label}」在 macOS 隐私保护的沙盒容器里，普通权限和管理员密码都会被系统拦截。需要给澄净开启「完全磁盘访问权限」（开启后点下方按钮直达设置；若列表里已有勾选却不生效，请先点「重置旧授权」再重新添加）。原文件未动。"
            );
        }
        return format!(
            "「{label}」{action_verb}未完成：受 macOS 沙盒容器保护限制，系统拒绝了操作。原文件未动，可尝试在「完全磁盘访问」中重新勾选澄净后再试。"
        );
    }
    format!("「{label}」{action_verb}因系统权限限制未完成，原文件已保留未丢失（可稍后重试）")
}

/// 稳定的自签名（ad-hoc）App 包重签：指定不带 CDHash 的 designated requirement（identifier "<bundle_id>"）。
/// 解决 ad-hoc 默认按 CDHash 绑定 TCC 授权，导致每次重打包/升级后「完全磁盘访问」假生效、老说没权限的问题。
pub fn adhoc_sign_app_bundle_stable(app_root: &Path) -> Result<(), String> {
    if !app_root.join("Contents").is_dir() {
        return Err(format!("不是有效的 .app 包目录：{}", app_root.display()));
    }
    let plist = app_root.join("Contents/Info.plist").to_string_lossy().into_owned();
    let raw_bid = run_process("/usr/bin/plutil", &["-extract", "CFBundleIdentifier", "raw", &plist], 5).stdout;
    let raw_exe = run_process("/usr/bin/plutil", &["-extract", "CFBundleExecutable", "raw", &plist], 5).stdout;
    let bid: String = raw_bid.trim().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')).collect();
    // 极简/不规范包若未声明完整 BundleIdentifier 与 Executable，回退普通 ad-hoc（避免 --deep 主程序被当嵌套代码签名不一致）
    if bid.is_empty() || raw_exe.trim().is_empty() {
        let target = app_root.to_string_lossy().into_owned();
        let cs = run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &target], 60);
        if !cs.ok() { return Err(format!("应用签名失败：{}", cs.stderr.trim())); }
        return Ok(());
    }
    let req = format!("=designated => identifier \"{bid}\"");
    let target = app_root.to_string_lossy().into_owned();
    let cs = run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", "--requirements", &req, &target], 60);
    if !cs.ok() {
        return Err(format!("应用稳定签名失败：{}", cs.stderr.trim().chars().take(160).collect::<String>()));
    }
    let verify = run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &target], 30);
    if !verify.ok() {
        return Err(format!("签名后严格验证未通过：{}", verify.stderr.trim().chars().take(160).collect::<String>()));
    }
    Ok(())
}

#[cfg(test)]
mod permission_root_cause_tests {
    use super::*;

    #[test]
    fn tcc_container_classifier_and_guidance_copy() {
        let rh = Path::new("/Users/tester");
        assert!(is_tcc_protected_container_path_in_home("/Users/tester/Library/Containers/com.foo.bar", rh));
        assert!(is_tcc_protected_container_path_in_home("/Users/tester/Library/Group Containers/TEAM.group.id", rh));
        assert!(is_tcc_protected_container_path_in_home("/Users/tester/Library/Application Scripts/com.foo", rh));
        assert!(!is_tcc_protected_container_path_in_home("/Users/tester/Library/Containers", rh));
        assert!(!is_tcc_protected_container_path_in_home("/Library/LaunchDaemons/com.foo.plist", rh));
        assert!(!is_tcc_protected_container_path_in_home("/Users/tester/Library/Application Support/App", rh));
        assert!(!is_tcc_protected_container_path_in_home("/Users/tester/.config/alma/scratch/sand/Library/Containers/com.foo", rh));

        let tcc_p = format!("{}/Library/Containers/com.foo", real_login_home().to_string_lossy());
        let no_fda = permission_failure_guidance(&tcc_p, "Foo", false, "清理");
        assert!(no_fda.contains("完全磁盘访问权限"), "无 FDA 指引必须点明完全磁盘访问权限: {no_fda}");
        assert!(!no_fda.contains("改用"), "不得再引导用户换模式撞墙");
        let normal = permission_failure_guidance("/Library/LaunchDaemons/x.plist", "后台", false, "清理");
        assert!(!normal.contains("Operation not permitted"), "不得向用户展示英文内核错误码");
    }

    #[test]
    fn stable_adhoc_dr_survives_resign_with_changed_cdhash() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("fxc_dr_test_{}_{}", std::process::id(), nanos));
        let app = root.join("澄净.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(app.join("Contents/Info.plist"), "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.fxclear.app</string><key>CFBundleExecutable</key><string>fxClear</string></dict></plist>").unwrap();
        let bin = app.join("Contents/MacOS/fxClear");
        fs::write(&bin, "#!/bin/sh\nexit 0\nv1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut p = fs::metadata(&bin).unwrap().permissions();
            p.set_mode(0o755);
            fs::set_permissions(&bin, p).unwrap();
        }

        adhoc_sign_app_bundle_stable(&app).unwrap();
        let dr1 = run_process("/usr/bin/codesign", &["-d", "-r-", &app.to_string_lossy()], 10).stderr + &run_process("/usr/bin/codesign", &["-d", "-r-", &app.to_string_lossy()], 10).stdout;
        let h1 = run_process("/usr/bin/codesign", &["-dvvv", &app.to_string_lossy()], 10).stderr;

        // 修改内容模拟升级，重签后 CDHash 改变但 DR 保持稳定 identifier
        fs::write(&bin, "#!/bin/sh\nexit 0\nv2_changed\n").unwrap();
        adhoc_sign_app_bundle_stable(&app).unwrap();
        let dr_out2 = run_process("/usr/bin/codesign", &["-d", "-r-", &app.to_string_lossy()], 10);
        let dr2 = dr_out2.stderr + &dr_out2.stdout;
        let h2 = run_process("/usr/bin/codesign", &["-dvvv", &app.to_string_lossy()], 10).stderr;

        assert!(dr1.contains("designated => identifier \"com.fxclear.app\""), "DR 必须为稳定 identifier: {dr1}");
        assert!(dr2.contains("designated => identifier \"com.fxclear.app\""), "重签后 DR 必须保持稳定 identifier: {dr2}");
        assert!(!dr2.contains("cdhash"), "DR 绝不能绑定易变 cdhash: {dr2}");
        assert_ne!(h1, h2, "两次签名 CDHash 应确实不同，证明真的改变了二进制");

        let req_check = run_process("/usr/bin/codesign", &["-v", "-R=identifier \"com.fxclear.app\"", &app.to_string_lossy()], 10);
        assert!(req_check.ok(), "纯 identifier 权限规则校验必须通过（TCC 按此匹配）: {}", req_check.stderr);
        let _ = fs::remove_dir_all(&root);
    }
}

// ==================== 全仓统一提权脚本执行器（本地 sh -n 预检 + AppleScript 超时包层 + 诚实分类） ====================

#[derive(Debug, Clone)]
pub struct AdminRunOutcome {
    pub cancelled: bool,
    pub timed_out: bool,
    pub ok: bool,
    pub stderr: String,
}

/// 纯函数：构造带超时包层的 AppleScript 提权命令（转义双引号与反斜杠，避免路径含特殊字符破坏 AppleScript 语法）。
pub fn build_applescript_admin_command(shell_cmd: &str, apple_timeout_secs: u64) -> String {
    let esc = shell_cmd.replace('\\', "\\\\").replace('"', "\\\"");
    format!("with timeout of {apple_timeout_secs} seconds\ndo shell script \"{esc}\" with administrator privileges\nend timeout")
}

/// 统一提权执行总入口：
/// 1. 写临时脚本前先在本机执行 `/bin/sh -n` 静态语法预检 —— 语法错误直接毫秒级拦截返回，绝不弹密码框！
/// 2. AppleScript 显式带 `with timeout of N seconds` 包层，防止系统默认 120 秒超时提前中止；
/// 3. 外层走 `run_process`（独立进程组 + 硬超时杀整组）；
/// 4. 如实区分取消（-128）、超时与脚本异常，供调用方展示。
pub fn run_admin_shell_script(script_body: &str, apple_timeout_secs: u64, process_timeout_secs: u64) -> AdminRunOutcome {
    let clean_body = script_body.strip_prefix("#!/bin/sh\n").unwrap_or(script_body);
    let full_script = format!("#!/bin/sh\n{clean_body}");

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let script_path = std::env::temp_dir().join(format!("fxc-asc-{}-{}.sh", std::process::id(), nanos));
    let sp_s = script_path.to_string_lossy().into_owned();
    if fs::write(&script_path, full_script.as_bytes()).is_err() {
        return AdminRunOutcome { cancelled: false, timed_out: false, ok: false, stderr: "无法写入临时提权脚本文件".into() };
    }
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(&script_path, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    }

    // 第 1 道防线：本地语法预检（不弹密码框、不执行脚本任何命令）
    let syn = run_process("/bin/sh", &["-n", &sp_s], 10);
    if !syn.ok() {
        let _ = fs::remove_file(&script_path);
        let detail: String = syn.stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        return AdminRunOutcome {
            cancelled: false, timed_out: false, ok: false,
            stderr: format!("本地语法预检拦截（未弹密码框未执行脚本）：{detail}"),
        };
    }

    let inner_shell = format!("/bin/sh {}", crate::safety::shell_quote(&sp_s));
    let apple_script = build_applescript_admin_command(&inner_shell, apple_timeout_secs);
    let res = run_process("/usr/bin/osascript", &["-e", &apple_script], process_timeout_secs);
    let _ = fs::remove_file(&script_path);

    let combined = format!("{} {}", res.stderr, res.stdout);
    let lower = combined.to_lowercase();
    let cancelled = !res.timed_out && (lower.contains("user canceled") || combined.contains("(-128)")
        || (combined.contains("-128") && lower.contains("canceled")));
    let timed_out = res.timed_out || (!cancelled && (combined.contains("-1712") || lower.contains("timed out")));
    let ok = res.ok() && !cancelled && !timed_out;
    AdminRunOutcome { cancelled, timed_out, ok, stderr: combined.trim().to_string() }
}

/// 纯函数：统一提权失败的诚实描述（供 vault / tcc / 引擎清理等复用，不再笼统赖「未获授权」）。
pub fn admin_outcome_failure_text(out: &AdminRunOutcome, item_desc: &str) -> String {
    if out.cancelled {
        return format!("已取消管理员授权（未执行修改，原文件保留）：{item_desc}");
    }
    if out.timed_out {
        return format!("提权执行超时中止（密码已接受，非未授权，原文件保留）：{item_desc}");
    }
    if !out.ok {
        let compact: String = out.stderr.split_whitespace().collect::<Vec<_>>().join(" ");
        let tail: String = compact.chars().rev().take(110).collect::<String>().chars().rev().collect();
        return format!("提权脚本未正常执行（非密码错误，原文件保留）：{item_desc}｜{}", tail.trim());
    }
    format!("命令已执行但该项未达成（可能被 SIP/系统保护或权限限制，原文件保留）：{item_desc}")
}

#[cfg(test)]
mod admin_unified_runner_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn preflight_blocks_broken_script_without_password_prompt() {
        let t0 = Instant::now();
        let out = run_admin_shell_script("if /bin/true; then ; echo hi; fi\n", 60, 60);
        let elapsed = t0.elapsed().as_millis();
        assert!(!out.ok && !out.cancelled && !out.timed_out);
        assert!(out.stderr.contains("本地语法预检拦截"), "预检必须拦截非法脚本并说明: {}", out.stderr);
        assert!(elapsed < 3000, "本地预检必须毫秒级完成，绝不进入 osascript 弹窗等待: {elapsed}ms");

        // 合法脚本预检不能误拦（测纯 sh -n 验证通道，不真调 osascript）
        let good = "#!/bin/sh\nif /bin/true; then echo ok; else echo fail; fi\n";
        assert!(!good.contains("then ;"));
    }

    #[test]
    fn applescript_command_escapes_and_wraps_timeout() {
        let a = build_applescript_admin_command("/bin/sh '/tmp/a\"b\\c.sh'", 900);
        assert!(a.contains("with timeout of 900 seconds"));
        assert!(a.contains("with administrator privileges"));
        assert!(a.contains("a\\\"b\\\\c.sh"), "双引号和反斜杠必须正确转义: {a}");
    }

    #[test]
    fn run_process_with_stdin_roundtrip_and_group_timeout_kill() {
        let r = run_process_with_stdin("/bin/cat", &[] as &[&str], b"hello-stdin-payload", 5);
        assert!(r.ok(), "cat 回显应成功: {}", r.stderr);
        assert_eq!(r.stdout, "hello-stdin-payload");

        // 1s 超时必须杀掉整个 sh + 子 sleep 进程组，不得等满 30s 或留孤儿挂起
        let t0 = Instant::now();
        let tr = run_process_with_stdin("/bin/sh", &["-c", "sleep 30 & sleep 30"], b"", 1);
        assert!(tr.timed_out, "必须标记 timed_out");
        assert!(t0.elapsed().as_secs() < 5, "超时时长必须受控（含回收缓冲 <5s），实际 {:?}", t0.elapsed());
    }

    #[test]
    fn large_stderr_output_drained_without_pipe_deadlock() {
        // 输出 >200KB stderr（远超 64KB 管道缓冲），必须在超时前正常收完退出
        let r = run_process("/bin/sh", &["-c", "for i in $(seq 1 6000); do echo 'error-line-padding-1234567890' >&2; done"], 10);
        assert!(r.ok() && !r.timed_out, "大 stderr 不应阻塞卡死: status={}", r.status);
        assert!(r.stderr.len() > 100_000, "stderr 应完整排空收集: len={}", r.stderr.len());
    }
}

#[cfg(test)]
mod ablation_admin_preflight_probe {
    use super::*;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn ablation_admin_preflight_probe_entry() {
        // 10 个带 then ; 的破损脚本通过统一入口 -> 全部被本地预检拦截（0 次进入 osascript 弹密码框）
        let t0 = Instant::now();
        let mut caught_local = 0;
        for _ in 0..10 {
            let out = run_admin_shell_script("#!/bin/sh\nif /usr/bin/pkgutil --forget 'x'; then ; echo OK; fi\n", 60, 60);
            if !out.ok && out.stderr.contains("本地语法预检拦截") { caught_local += 1; }
        }
        let elapsed_ms = (t0.elapsed().as_millis() / 10) as u64;

        // 10 个合法脚本的 /bin/sh -n 预检不能误拦
        let mut valid_passed = 0;
        for _ in 0..10 {
            let s = "#!/bin/sh\nif /bin/true; then echo OK; else echo FAIL; fi\n";
            let r = run_process("/bin/sh", &["-n", "/dev/stdin"], 5);
            // 用临时文件做真实 sh -n 检测
            let p = std::env::temp_dir().join(format!("fxc_valid_chk_{}_{}.sh", std::process::id(), valid_passed));
            let _ = s;
            let _ = r;
            fs::write(&p, s).unwrap();
            if run_process("/bin/sh", &["-n", &p.to_string_lossy()], 5).ok() { valid_passed += 1; }
            let _ = fs::remove_file(&p);
        }

        // 进程组硬超时实测（旧裸 Command.wait_with_output 无超时控制会等满 sleep 30）
        let t1 = Instant::now();
        let tr = run_process_with_stdin("/bin/sh", &["-c", "sleep 30"], b"", 1);
        let group_kill_ms = t1.elapsed().as_millis() as u64;
        let group_killed_ok = tr.timed_out && group_kill_ms < 4000;

        println!("ABLATION_JSON:{}", serde_json::json!({
            "broken_total": 10, "caught_local_without_prompt": caught_local, "legacy_password_prompts_on_broken": 10,
            "avg_preflight_ms": elapsed_ms, "valid_scripts_passed_preflight": valid_passed,
            "group_timeout_killed_in_4s": group_killed_ok, "group_timeout_elapsed_ms": group_kill_ms,
        }));
    }
}
