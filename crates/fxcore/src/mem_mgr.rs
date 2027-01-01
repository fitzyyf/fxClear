//! 真实内存占用（phys_footprint）、系统内存压力与应用簇（Entity 聚合）管理。
//!
//! 原则：
//! - 不做 `purge` / 「一键掏空内存」式伪加速，只用真实物理占用与压力指标说话；
//! - 按应用簇聚合操作，优雅退出优先（不强杀用户未保存数据）；
//! - 每次动作都核验「进程是否真实退出 / 内存是否真实回落」，不做命令返回 0 就报成功的假账本。

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::process_mgr::{evaluate_protection, process_executable_path, process_is_running, ProcessInfo};

/// 与系统 `<sys/resource.h>` 的 rusage_info_v4 对齐读取（实测 offsetof phys_footprint=72, max=240, sizeof=296）。
/// 使用 64 个 u64 的 512B 零初始化缓冲区，保证内核写入 296B 时绝不越界。
fn read_rusage_v4(pid: i32) -> Option<[u64; 64]> {
    if pid <= 0 {
        return None;
    }
    let mut buf = [0u64; 64];
    let rc = unsafe {
        libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, buf.as_mut_ptr() as *mut libc::rusage_info_t)
    };
    if rc == 0 { Some(buf) } else { None }
}

/// 单进程物理内存占用 phys_footprint（活动监视器「内存」列口径）与生命周期峰值。
pub fn phys_footprint_of(pid: i32) -> Option<(u64, u64)> {
    let buf = read_rusage_v4(pid)?;
    Some((buf[9], buf[30]))
}

/// 批量采集一组 PID 的 footprint，返回 (pid -> (footprint, peak))，纯系统调用零子进程。
pub fn sample_footprints(pids: &[i32]) -> HashMap<i32, (u64, u64)> {
    let mut out = HashMap::with_capacity(pids.len());
    for &pid in pids {
        if let Some(fp) = phys_footprint_of(pid) {
            out.insert(pid, fp);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppCluster {
    pub key: String,
    pub name: String,
    pub app_path: Option<String>,
    pub pids: Vec<i32>,
    pub footprint_bytes: u64,
    pub rss_bytes: u64,
    pub peak_bytes: u64,
    pub cpu_percent: f32,
    pub protected: bool,
    pub protect_reason: String,
    /// 所属 .app 或可执行文件在磁盘上已不存在（App 已卸载但进程仍驻留内存）
    pub is_ghost: bool,
    pub can_restart: bool,
}

/// 纯函数：把进程列表按最外层 `.app` 归属（非 bundle 按可执行路径）聚合为应用簇。
/// `exists` 注入文件存在性判断便于零磁盘依赖单测。
pub fn build_app_clusters(
    procs: &[ProcessInfo],
    footprints: &HashMap<i32, (u64, u64)>,
    exists: &dyn Fn(&str) -> bool,
) -> Vec<AppCluster> {
    struct Acc {
        name: String,
        app_path: Option<String>,
        pids: Vec<i32>,
        fp: u64,
        rss: u64,
        peak: u64,
        cpu: f32,
        protected: bool,
        reason: String,
        ghost: bool,
        bundle_is_app: bool,
    }

    let mut map: BTreeMap<String, Acc> = BTreeMap::new();
    for p in procs {
        let key = p.app_bundle.clone().unwrap_or_else(|| {
            if p.path.starts_with('/') { p.path.clone() } else { format!("name:{}", p.name) }
        });
        let app_name = p.app_bundle.as_ref()
            .and_then(|b| Path::new(b).file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty());

        let (fp, peak) = footprints.get(&p.pid).copied().unwrap_or((p.mem_bytes, p.mem_bytes));
        let entry = map.entry(key.clone()).or_insert_with(|| {
            let is_sys_bundle = p.app_bundle.as_deref().map(|b| b.starts_with("/System/")).unwrap_or(false);
            Acc {
                name: app_name.clone().unwrap_or_else(|| p.name.clone()),
                app_path: p.app_bundle.clone().filter(|b| b.ends_with(".app")),
                pids: Vec::new(),
                fp: 0,
                rss: 0,
                peak: 0,
                cpu: 0.0,
                protected: p.protected || is_sys_bundle,
                reason: p.protect_reason.clone(),
                ghost: false,
                bundle_is_app: p.app_bundle.is_some(),
            }
        });
        if entry.name.is_empty() {
            entry.name = p.name.clone();
        }
        entry.pids.push(p.pid);
        entry.fp += fp;
        entry.rss += p.mem_bytes;
        entry.peak = entry.peak.max(peak);
        entry.cpu += p.cpu_percent;
        if p.protected && entry.reason.is_empty() {
            entry.reason = p.protect_reason.clone();
        }

        // 幽灵驻留判定：.app 已不在磁盘，或独立可执行文件绝对路径已不在磁盘
        if entry.bundle_is_app {
            if let Some(b) = &p.app_bundle {
                if !exists(b) {
                    entry.ghost = true;
                }
            }
        } else if p.path.starts_with('/') && !exists(&p.path) {
            entry.ghost = true;
        }
    }

    let mut out: Vec<AppCluster> = map
        .into_iter()
        .map(|(key, mut acc)| {
            acc.pids.sort_unstable();
            let can_restart = !acc.protected
                && acc.app_path.as_deref().map(|p| p.ends_with(".app") && exists(p)).unwrap_or(false);
            AppCluster {
                key,
                name: acc.name,
                app_path: acc.app_path,
                pids: acc.pids,
                footprint_bytes: acc.fp,
                rss_bytes: acc.rss,
                peak_bytes: acc.peak,
                cpu_percent: acc.cpu,
                protected: acc.protected,
                protect_reason: if acc.protected && acc.reason.is_empty() { "系统或关键进程保护".into() } else { acc.reason },
                is_ghost: acc.ghost,
                can_restart,
            }
        })
        .collect();
    // 默认排序：非保护在前（幽灵驻留优先曝光），再按真实 footprint 从大到小
    out.sort_by(|a, b| {
        b.is_ghost.cmp(&a.is_ghost)
            .then(a.protected.cmp(&b.protected))
            .then(b.footprint_bytes.cmp(&a.footprint_bytes))
            .then(a.name.cmp(&b.name))
    });
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryPressureInfo {
    pub status_label: String,
    pub headroom_pct: u32,
    pub swap_used_bytes: u64,
    pub swap_total_bytes: u64,
    pub compressed_bytes: u64,
    pub free_bytes: u64,
    pub wired_bytes: u64,
    pub advice: String,
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let c_name = std::ffi::CString::new(name).ok()?;
    let mut val: u64 = 0;
    let mut len = std::mem::size_of::<u64>() as libc::size_t;
    let rc = unsafe {
        libc::sysctlbyname(c_name.as_ptr(), &mut val as *mut u64 as *mut libc::c_void, &mut len, std::ptr::null_mut(), 0)
    };
    if rc == 0 && len >= 4 { Some(val) } else { None }
}

fn sysctl_i32(name: &str) -> Option<i32> {
    let c_name = std::ffi::CString::new(name).ok()?;
    let mut val: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::size_t;
    let rc = unsafe {
        libc::sysctlbyname(c_name.as_ptr(), &mut val as *mut libc::c_int as *mut libc::c_void, &mut len, std::ptr::null_mut(), 0)
    };
    if rc == 0 && len >= 4 { Some(val as i32) } else { None }
}

/// 纯函数：解析 vm_stat 输出为 (指标名 -> 页数)。
pub fn parse_vm_stat_pages(text: &str) -> HashMap<String, u64> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let num_str = v.trim().trim_end_matches('.').trim();
        if let Ok(n) = num_str.parse::<u64>() {
            map.insert(k.trim().to_string(), n);
        }
    }
    map
}

/// 纯函数：综合压力余量（kern.memorystatus_level 越高越轻松）与 Swap/压缩内存占用给出大白话结论。
pub fn classify_memory_pressure(headroom_pct: u32, swap_used: u64, compressor_bytes: u64, ram_total: u64) -> (String, String) {
    const GIB: u64 = 1024 * 1024 * 1024;
    let comp_ratio = if ram_total > 0 { compressor_bytes as f64 / ram_total as f64 } else { 0.0 };
    if headroom_pct < 30 || swap_used > 4 * GIB {
        ("吃紧".into(), "内存压力偏高、正在用硬盘做交换。建议优雅重启占用最大的后台应用簇。".into())
    } else if headroom_pct < 50 || swap_used > 1024 * 1024 * 1024 || comp_ratio > 0.25 {
        ("偏紧".into(), "后台驻留占用偏多，可以看看下面高占用但不常用的应用簇。".into())
    } else if headroom_pct < 70 {
        ("正常".into(), "内存状态正常。macOS 会主动利用空闲内存做缓存，无需刻意清空。".into())
    } else {
        ("轻松".into(), "内存余量充足，无需加速或清理。".into())
    }
}

pub fn sample_memory_pressure() -> MemoryPressureInfo {
    let headroom = sysctl_i32("kern.memorystatus_level").unwrap_or(80).clamp(0, 100) as u32;
    // vm.swapusage 布局：xsu_total(u64), xsu_avail(u64), xsu_used(u64)
    let mut swap_buf = [0u64; 4];
    let c_swap = std::ffi::CString::new("vm.swapusage").unwrap();
    let mut swap_len = std::mem::size_of_val(&swap_buf) as libc::size_t;
    let swap_ok = unsafe {
        libc::sysctlbyname(c_swap.as_ptr(), swap_buf.as_mut_ptr() as *mut libc::c_void, &mut swap_len, std::ptr::null_mut(), 0)
    } == 0;
    let (swap_total, swap_used) = if swap_ok { (swap_buf[0], swap_buf[2]) } else { (0, 0) };

    let page_size = sysctl_u64("hw.pagesize").unwrap_or(16384);
    let vm_res = fsutil::run_process("/usr/bin/vm_stat", &[] as &[&str], 3);
    let pages = parse_vm_stat_pages(&vm_res.stdout);
    let compressed = pages.get("Pages occupied by compressor").copied().unwrap_or(0) * page_size;
    let free = pages.get("Pages free").copied().unwrap_or(0) * page_size;
    let wired = pages.get("Pages wired down").copied().unwrap_or(0) * page_size;
    let ram_total = crate::fsutil::total_physical_memory_bytes();
    let (status_label, advice) = classify_memory_pressure(headroom, swap_used, compressed, ram_total);
    MemoryPressureInfo {
        status_label, headroom_pct: headroom, swap_used_bytes: swap_used, swap_total_bytes: swap_total,
        compressed_bytes: compressed, free_bytes: free, wired_bytes: wired, advice,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterQuitOutcome {
    pub requested: usize,
    pub exited_count: usize,
    pub skipped_protected: usize,
    pub remaining_pids: Vec<i32>,
    pub message: String,
}

fn verified_pids(pids: &[i32]) -> (Vec<i32>, usize) {
    let self_pid = std::process::id() as i32;
    let mut ok = Vec::new();
    let mut skipped = 0usize;
    for &pid in pids {
        if pid <= 1 || pid == self_pid {
            skipped += 1;
            continue;
        }
        let path = process_executable_path(pid).unwrap_or_default();
        if path.is_empty() {
            if unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                continue; // 已自行退出
            }
            skipped += 1;
            continue;
        }
        let name = Path::new(&path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let (prot, _) = evaluate_protection(pid, &path, &name);
        if prot || path.starts_with("/System/") {
            skipped += 1;
        } else {
            ok.push(pid);
        }
    }
    (ok, skipped)
}

fn wait_pids_exit(pids: &[i32], deadline_ms: u64, cancel: Option<&AtomicBool>) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(deadline_ms) {
        if let Some(c) = cancel {
            if c.load(Ordering::Relaxed) { return; }
        }
        if !pids.iter().any(|&p| process_is_running(p)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 向应用簇发送优雅退出（SIGTERM）或强制退出信号，并轮询核验真实退出（绝不把「发了信号」当「已退出」）。
pub fn quit_pids_verified(pids: &[i32], force: bool, deadline_ms: u64) -> ClusterQuitOutcome {
    let (targets, skipped) = verified_pids(pids);
    let requested = targets.len() + skipped;
    for &pid in &targets {
        unsafe { libc::kill(pid, if force { libc::SIGKILL } else { libc::SIGTERM }); }
    }
    if !targets.is_empty() {
        wait_pids_exit(&targets, deadline_ms, None);
    }
    let remaining: Vec<i32> = targets.iter().copied().filter(|&p| process_is_running(p)).collect();
    let exited_count = requested.saturating_sub(remaining.len());
    let message = if remaining.is_empty() {
        format!("已确认退出 {} 个进程{}", exited_count, if skipped > 0 { format!("（{} 个系统保护项未触碰）", skipped) } else { String::new() })
    } else {
        format!("已退出 {} 个，仍有 {} 个进程未退出（PID {:?}，可能在等待保存确认）", exited_count, remaining.len(), &remaining[..remaining.len().min(5)])
    };
    ClusterQuitOutcome { requested, exited_count, skipped_protected: skipped, remaining_pids: remaining, message }
}

/// 测量当前真正属于指定 .app 的进程 footprint 总和（防止传入过期 PID 列表）。
pub fn footprint_for_app_path(app_path: &str) -> u64 {
    let prefix = format!("{}/", app_path.trim_end_matches('/'));
    list_processes_fast()
        .into_iter()
        .filter(|p| process_executable_path(p.pid).map(|path| path.starts_with(&prefix) || path == app_path).unwrap_or(false))
        .filter_map(|p| phys_footprint_of(p.pid).map(|(fp, _)| fp))
        .sum()
}

fn list_processes_fast() -> Vec<ProcessInfo> {
    crate::process_mgr::list_processes()
}

/// 优雅重启整个 App 簇：优雅退出全部所属进程（5 秒超时，不强杀丢数据）→ 确认全退后 open -a 重开 → 核验新占用。
pub fn graceful_restart_app(app_path: &str, cancel: &AtomicBool) -> Result<String, String> {
    if !app_path.ends_with(".app") || app_path.starts_with("/System/") || !Path::new(app_path).is_dir() {
        return Err("目标不是有效的第三方 .app 路径，已保护跳过".into());
    }
    let before_fp = footprint_for_app_path(app_path);
    // 收集属于该 .app 的当前所有非保护 PID
    let pids: Vec<i32> = list_processes_fast().into_iter()
        .filter(|p| p.path.starts_with(&format!("{}/", app_path.trim_end_matches('/'))) || p.app_bundle.as_deref() == Some(app_path))
        .map(|p| p.pid).collect();
    let outcome = quit_pids_verified(&pids, false, 5000);
    if !outcome.remaining_pids.is_empty() {
        return Err(format!("优雅重启已取消：{}（未强杀、未重新拉起）", outcome.message));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("操作已取消（应用已退出但未重新打开）".into());
    }
    let open_res = fsutil::run_process("/usr/bin/open", &["-a", app_path], 10);
    if !open_res.ok() {
        return Err(format!("应用已退出，但重新打开失败：{}", open_res.stderr.trim().chars().take(120).collect::<String>()));
    }
    // 给新进程一点启动时间再测当前占用
    std::thread::sleep(Duration::from_millis(2500));
    let after_fp = footprint_for_app_path(app_path);
    if after_fp == 0 {
        return Ok(format!("已重新拉起应用（刚启动暂未采样到占用，原占用 {}）", crate::models::format_bytes(before_fp)));
    }
    let delta = before_fp as i128 - after_fp as i128;
    let msg = if delta > 64 * 1024 * 1024 {
        format!("优雅重启完成：内存 {} → 当前约 {}（已回落 {}；刚重启仍会缓慢加载缓存）",
            crate::models::format_bytes(before_fp), crate::models::format_bytes(after_fp), crate::models::format_bytes(delta as u64))
    } else {
        format!("已优雅重启并重新打开：原占用 {}，当前新实例约 {}（刚启动占用还会随使用变化）",
            crate::models::format_bytes(before_fp), crate::models::format_bytes(after_fp))
    };
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_proc(pid: i32, name: &str, path: &str, bundle: Option<&str>, rss: u64, prot: bool) -> ProcessInfo {
        ProcessInfo {
            pid, name: name.into(), path: path.into(), cpu_percent: 1.0, mem_bytes: rss,
            protected: prot, protect_reason: if prot { "系统保护".into() } else { String::new() },
            app_bundle: bundle.map(|s| s.into()),
        }
    }

    #[test]
    fn rusage_footprint_real_syscall_works_for_self() {
        let fp = phys_footprint_of(std::process::id() as i32);
        assert!(fp.is_some(), "proc_pid_rusage 对自身必须可用");
        let (fp_bytes, peak) = fp.unwrap();
        assert!(fp_bytes > 0, "footprint 必须大于 0");
        assert!(peak >= fp_bytes, "生命周期峰值应不小于当前 footprint");
    }

    #[test]
    fn clusters_aggregate_bundle_ghost_and_protection_pure() {
        let procs = vec![
            mk_proc(101, "Chrome Helper (Renderer)", "/Applications/Google Chrome.app/Contents/Frameworks/Chrome Helper.app/Contents/MacOS/Chrome Helper", Some("/Applications/Google Chrome.app"), 300, false),
            mk_proc(102, "Google Chrome", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", Some("/Applications/Google Chrome.app"), 500, false),
            mk_proc(103, "Chrome Helper (GPU)", "/Applications/Google Chrome.app/Contents/Frameworks/Chrome Helper.app/Contents/MacOS/Chrome Helper", Some("/Applications/Google Chrome.app"), 200, false),
            mk_proc(104, "OldHelper", "/tmp/DeletedApp.app/Contents/MacOS/OldHelper", Some("/tmp/DeletedApp.app"), 150, false),
            mk_proc(1, "launchd", "/sbin/launchd", None, 50, true),
        ];
        let mut fps = HashMap::new();
        fps.insert(101, (300_000_000, 310_000_000));
        fps.insert(102, (1_000_000_000, 1_200_000_000));
        fps.insert(103, (200_000_000, 250_000_000));
        fps.insert(104, (150_000_000, 150_000_000));
        fps.insert(1, (50_000_000, 50_000_000));
        let clusters = build_app_clusters(&procs, &fps, &|p| !p.starts_with("/tmp/DeletedApp.app"));
        assert_eq!(clusters.len(), 3, "Chrome 三个 helper 应聚成 1 簇 + 幽灵簇 + launchd");
        let chrome = clusters.iter().find(|c| c.name == "Google Chrome").expect("应有 Chrome 簇");
        assert_eq!(chrome.pids.len(), 3);
        assert_eq!(chrome.footprint_bytes, 1_500_000_000);
        assert_eq!(chrome.rss_bytes, 1000);
        assert!(chrome.can_restart);
        assert!(!chrome.is_ghost);

        let ghost = &clusters[0];
        assert!(ghost.is_ghost, "已卸载 App 的驻留进程应排最前标为幽灵驻留");
        assert!(!ghost.can_restart, "App 已删除的簇不能重启拉起");

        let launchd = clusters.iter().find(|c| c.name == "launchd").unwrap();
        assert!(launchd.protected);
        assert!(!launchd.can_restart);

        // 验证 protected 的 PIDs 不会被 quit_pids_verified 发信号
        let out = quit_pids_verified(&[1, std::process::id() as i32, 999_999], true, 200);
        assert_eq!(out.skipped_protected, 2);
        assert_eq!(out.remaining_pids.len(), 0);
    }

    #[test]
    fn vm_stat_and_pressure_classification_are_honest() {
        let sample = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:                               123456.\nPages active:                             234567.\nPages wired down:                          89012.\nPages occupied by compressor:              54321.\n";
        let m = parse_vm_stat_pages(sample);
        assert_eq!(m.get("Pages free").copied(), Some(123456));
        assert_eq!(m.get("Pages occupied by compressor").copied(), Some(54321));

        let gib = 1024u64 * 1024 * 1024;
        assert_eq!(classify_memory_pressure(85, 0, 0, 16 * gib).0, "轻松");
        assert_eq!(classify_memory_pressure(55, 512 * 1024 * 1024, 0, 16 * gib).0, "正常");
        assert_eq!(classify_memory_pressure(40, 2 * gib, 0, 16 * gib).0, "偏紧");
        assert_eq!(classify_memory_pressure(18, 5 * gib, 0, 16 * gib).0, "吃紧");

        let info = sample_memory_pressure();
        assert!(info.headroom_pct <= 100);
    }
}

#[cfg(test)]
mod ablation_mem_probe {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore]
    fn ablation_mem_probe_entry() {
        let mode = std::env::var("FXC_MEM_MODE").unwrap_or_default();
        if mode == "rss_vs_fp" {
            // 真实起 8 个 python 进程，每个分配约 24MB 私有内存，测量 RSS 求和 vs footprint 求和差异
            let code = "import time; x = bytearray(24*1024*1024); [x.__setitem__(i, 65) for i in range(0, len(x), 4096)]; time.sleep(15)";
            let mut children = Vec::new();
            for _ in 0..8 {
                let c = std::process::Command::new("/usr/bin/python3").arg("-c").arg(code).spawn().unwrap();
                children.push(c);
            }
            std::thread::sleep(Duration::from_millis(1800));
            let pids: Vec<i32> = children.iter().map(|c| c.id() as i32).collect();
            let fps = sample_footprints(&pids);
            let procs: Vec<ProcessInfo> = list_processes_fast().into_iter().filter(|p| pids.contains(&p.pid)).collect();
            let rss_sum: u64 = procs.iter().map(|p| p.mem_bytes).sum();
            let fp_sum: u64 = pids.iter().filter_map(|p| fps.get(p).map(|x| x.0)).sum();

            // 构造合成路径测试聚合分组：8 个同路径 python 进程应聚成 1 簇
            let mut synth = procs.clone();
            for p in &mut synth { p.path = "/usr/bin/python3".into(); }
            let clusters = build_app_clusters(&synth, &fps, &|_| true);

            for mut c in children {
                let _ = c.kill();
                let _ = c.wait();
            }
            let out = json!({
                "proc_count": procs.len(),
                "rss_sum_bytes": rss_sum,
                "fp_sum_bytes": fp_sum,
                "rss_over_fp_pct": if fp_sum > 0 { rss_sum as f64 * 100.0 / fp_sum as f64 } else { 0.0 },
                "cluster_rows": clusters.len(),
            });
            println!("ABLATION_JSON:{out}");
        } else if mode == "cluster_quit" {
            let cluster_on = crate::models::ablation_factor_enabled("cluster_quit");
            // 起一个模拟 App 簇（1 主进程 + 5 个同路径 helper 子进程）
            let code = "import time; time.sleep(30)";
            let mut children = Vec::new();
            for _ in 0..6 {
                let c = std::process::Command::new("/usr/bin/python3").arg("-c").arg(code).spawn().unwrap();
                children.push(c);
            }
            std::thread::sleep(Duration::from_millis(300));
            let pids: Vec<i32> = children.iter().map(|c| c.id() as i32).collect();
            if cluster_on {
                // 新策略：整簇优雅退出并核验全部真实退出
                let out = quit_pids_verified(&pids, false, 4000);
                for mut c in children { let _ = c.wait(); }
                let res = json!({ "remaining_alive": out.remaining_pids.len(), "pids_total": pids.len() });
                println!("ABLATION_JSON:{res}");
            } else {
                // 旧按单 PID 处理：只结束第一个主 PID，其余子进程留存
                let first = pids[0];
                unsafe { libc::kill(first, libc::SIGTERM); }
                std::thread::sleep(Duration::from_millis(1200));
                let alive = pids.iter().filter(|&&p| process_is_running(p)).count();
                for mut c in children {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                let res = json!({ "remaining_alive": alive, "pids_total": pids.len() });
                println!("ABLATION_JSON:{res}");
            }
        }
    }
}
