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
    let mut cmd = Command::new(program);
    cmd.args(args.iter().map(|s| s.as_ref()))
        .stdin(Stdio::null())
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
