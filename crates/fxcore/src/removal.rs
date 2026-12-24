use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::fsutil;
use crate::models::{
    LeftoverItem, OrphanItem, PlannedItem, RemovalAction, RemovalMode, RemovalReport,
};
use crate::safety::{is_admin_removal_allowed, lexical_standardize, shell_quote, SafetyGuard};

struct AdminTask {
    label: String,
    size: u64,
    lines: Vec<String>,
    path_to_verify: Option<String>,
}

/// 判断路径是否是 macOS 系统管理的沙盒容器目录（含 containermanagerd 元数据）。
/// 这类容器受系统专属保护，trashItemAtURL 必定报错 513，必须走管理员提权清除。
pub fn is_protected_sandbox_container(path: &str) -> bool {
    let std = lexical_standardize(path).to_string_lossy().into_owned();
    if !std.contains("/Library/Containers/") && !std.contains("/Library/Group Containers/") {
        return false;
    }
    let meta = format!("{std}/.com.apple.containermanagerd.metadata.plist");
    fsutil::exists_no_follow(&meta)
}

pub fn planned_from_leftover(it: &LeftoverItem) -> PlannedItem {
    PlannedItem { label: it.name.clone(), action: it.action.clone(), size_bytes: it.size_bytes }
}

pub fn planned_from_orphan(it: &OrphanItem) -> PlannedItem {
    PlannedItem {
        label: it.name.clone(),
        action: RemovalAction::Path(it.path.clone()),
        size_bytes: it.size_bytes,
    }
}

pub fn execute_removal<F>(
    items: &[PlannedItem],
    mode: RemovalMode,
    terminate_app: Option<(String, String)>,
    cancel: Arc<AtomicBool>,
    progress: F,
) -> RemovalReport
where
    F: Fn(&str, usize, usize) + Send + Sync,
{
    let safety = SafetyGuard::system_default();
    let mut report = RemovalReport {
        requested_count: items.len(),
        ..Default::default()
    };

    if items.is_empty() {
        return report;
    }
    if cancel.load(Ordering::Relaxed) {
        report.failed_count = items.len();
        report.failures.push("操作已在开始前取消".into());
        return report;
    }

    // 1. 退出目标 App 及 Helper
    if let Some((bid, app_path)) = terminate_app {
        if !bid.is_empty() || !app_path.is_empty() {
            progress("正在退出目标应用及关联后台进程…", 0, items.len());
            crate::macos::terminate_running_app(&bid, &app_path);
        }
    }

    let mut admin_tasks: Vec<AdminTask> = Vec::new();
    let mut vault_queue: Vec<(String, String)> = Vec::new();
    let vault_ts = crate::fsutil::now_timestamp();
    static BATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = BATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    // 加入纳秒与进程内单调序号：确保同一秒内连续执行多次清理也各自生成独立批次，不互相覆盖 title/时间戳
    let vault_batch_id = format!("batch-{}-{}-{:09}{:03}", vault_ts, std::process::id(), nanos, seq % 1000);
    let total = items.len();

    // 2. 逐项处理（用户态先执行）
    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            report.failures.push("后续项目因用户取消而跳过".into());
            report.failed_count += 1;
            continue;
        }
        progress(&format!("正在清理 ({}/{})：{}", idx + 1, total, item.label), idx, total);

        match &item.action {
            RemovalAction::Command(cmd) => {
                execute_command_item(item, cmd, &mut report);
            }
            RemovalAction::PkgutilForget(pkgid) => {
                if !SafetyGuard::is_valid_pkg_identifier(pkgid) {
                    report.failed_count += 1;
                    report.failures.push(format!("非法 pkgutil 标识已拦截：{pkgid}"));
                    continue;
                }
                let q = shell_quote(pkgid);
                admin_tasks.push(AdminTask {
                    label: format!("注销安装回执 {pkgid}"),
                    size: 0,
                    lines: vec![format!("/usr/sbin/pkgutil --forget {q} >/dev/null 2>&1")],
                    path_to_verify: None,
                });
            }
            RemovalAction::Path(raw_path) => {
                let std_path = lexical_standardize(raw_path);
                let p = std_path.to_string_lossy().into_owned();

                // 安全红线最高优先级
                if safety.is_path_protected(&p) {
                    report.failed_count += 1;
                    report.failures.push(format!("安全红线保护（拒绝删除）：{p}"));
                    continue;
                }
                if !fsutil::exists_no_follow(&p) {
                    report.deleted_count += 1;
                    continue;
                }

                // 数据库原子性硬红线：单个 .db/.sqlite 及其 -wal/-shm 日志文件绝不作为独立项处理（必须与父目录整组一起搬）
                if crate::social_cleaner::is_sqlite_db_file_name(&p) && !std_path.is_dir() {
                    report.failed_count += 1;
                    report.failures.push(format!("数据库安全保护：拒绝单独拆删数据库/日志文件「{}」。如需清理聊天记录，请使用整目录保险箱或软件官方清理入口。", std_path.file_name().map(|s| s.to_string_lossy()).unwrap_or_default()));
                    continue;
                }

                if matches!(mode, RemovalMode::Vault) {
                    vault_queue.push((p.clone(), item.label.clone()));
                    continue;
                }

                let size = if item.size_bytes > 0 { item.size_bytes } else { fsutil::total_size(&p, &cancel) };

                // 用户 LaunchAgent 先 bootout 停掉后台服务
                bootout_user_agent_if_needed(&p);

                let sandbox_container = is_protected_sandbox_container(&p);
                if sandbox_container && matches!(mode, RemovalMode::Trash) {
                    report.failed_count += 1;
                    report.failures.push(format!("{p} 是受 macOS 保护的沙盒容器，系统不允许移入废纸篓。请改用「保险箱暂存」（可一键还原）或「彻底删除」"));
                    continue;
                }
                let needs_admin = !fsutil::can_remove_without_admin(&p);
                if needs_admin {
                    if is_admin_removal_allowed(&p, &safety) {
                        admin_tasks.push(make_admin_rm_task(&p, &item.label, size));
                    } else {
                        report.failed_count += 1;
                        report.failures.push(format!("需要管理员权限且路径超出允许提权范围，已保护跳过：{p}"));
                    }
                    continue;
                }

                match mode {
                    RemovalMode::Vault => unreachable!("vault mode already handled"),
                    RemovalMode::Trash => {
                        match crate::trash_native::move_to_trash_with_timeout(&p, 8) {
                            Ok(()) => {
                                report.trashed_count += 1;
                                report.trashed_bytes += size;
                            }
                            Err(e1) => {
                                // 只读目录（Go mod cache 等）先解除只读重试一次；若是权限/超时类错误不重试
                                let lower_e = e1.to_lowercase();
                                let is_timeout_or_tcc = e1.contains("超过 8 秒") || lower_e.contains("permission") || lower_e.contains("not permitted") || e1.contains("(-128)") || e1.contains("user canceled");
                                let e2_opt = if !is_timeout_or_tcc && fsutil::is_dir_no_follow(&p) {
                                    fsutil::chmod_u_plus_rw(&p);
                                    crate::trash_native::move_to_trash_with_timeout(&p, 8).err()
                                } else {
                                    Some(e1.clone())
                                };
                                if let Some(e2) = e2_opt {
                                    report.failed_count += 1;
                                    let friendly = if e2.contains("超过 8 秒") {
                                        "系统隐私授权等待超时：macOS 可能弹了「App 管理」权限框藏在后台，或该目录受保护。本次未强删此项；可在「设置」开启 App 管理权限，或改用「彻底删除」重试".to_string()
                                    } else if is_timeout_or_tcc {
                                        format!("系统隐私权限（TCC/App 管理）限制移入废纸篓：{e2}。可在「设置」开启权限，或改用「彻底删除」重试")
                                    } else {
                                        format!("移入废纸篓失败（未删除，可改用「彻底删除」重试）：{e2}")
                                    };
                                    report.failures.push(format!("{p} — {friendly}"));
                                } else {
                                    report.trashed_count += 1;
                                    report.trashed_bytes += size;
                                }
                            }
                        }
                    }
                    RemovalMode::Permanent => {
                        if remove_permanently(&p) {
                            report.deleted_count += 1;
                            report.freed_bytes += size;
                        } else if is_admin_removal_allowed(&p, &safety) {
                            admin_tasks.push(make_admin_rm_task(&p, &item.label, size));
                        } else {
                            report.failed_count += 1;
                            report.failures.push(format!("彻底删除失败：{p}（如属隐私权限拦截，请开启完全磁盘访问或 App 管理权限）"));
                        }
                    }
                }
            }
        }
    }

    // 3. 合并所有系统级任务，弹一次 macOS 原生管理员授权窗口执行
    if !admin_tasks.is_empty() && !cancel.load(Ordering::Relaxed) {
        progress(
            &format!("需要管理员授权处理 {} 个系统级项目（接下来弹出 1 次系统密码框）…", admin_tasks.len()),
            total,
            total,
        );
        run_admin_batch(&admin_tasks, &mut report);
    }

    if !vault_queue.is_empty() {
        progress("正在把所选项目移入保险箱暂存…", total, total);
        let batch_hint = if items.len() == 1 { items[0].label.clone() } else { format!("保险箱暂存（{} 项）", vault_queue.len()) };
        let (cnt, bytes, errs) = crate::vault::store_into_batch(&vault_batch_id, &batch_hint, vault_ts, &vault_queue, &cancel);
        report.vault_stored_count += cnt;
        report.vault_stored_bytes += bytes;
        if cnt > 0 {
            report.vault_batch_id = Some(vault_batch_id.clone());
        }
        report.failed_count += errs.len().min(items.len().saturating_sub(report.deleted_count + report.trashed_count + report.vault_stored_count));
        report.failures.extend(errs);
    }

    report
}

fn bootout_user_agent_if_needed(path: &str) {
    if !path.contains("/Library/LaunchAgents/") || !path.ends_with(".plist") {
        return;
    }
    let Some(name) = Path::new(path).file_name().map(|s| s.to_string_lossy().into_owned()) else { return };
    let label = name.trim_end_matches(".plist");
    if !SafetyGuard::is_valid_label(label) {
        return;
    }
    let uid = unsafe { libc::getuid() };
    let target = format!("gui/{uid}/{label}");
    let _ = fsutil::run_process("/bin/launchctl", &["bootout", &target], 5);
}

fn make_admin_rm_task(path: &str, label: &str, size: u64) -> AdminTask {
    let mut lines = Vec::new();
    if path.starts_with("/Library/LaunchDaemons/") && path.ends_with(".plist") {
        let name = Path::new(path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let svc = name.trim_end_matches(".plist");
        if SafetyGuard::is_valid_label(svc) {
            lines.push(format!("/bin/launchctl bootout system/{} >/dev/null 2>&1 || true", shell_quote(svc)));
        }
    }
    lines.push(format!("/bin/rm -rf {}", shell_quote(path)));
    AdminTask {
        label: label.to_string(),
        size,
        lines,
        path_to_verify: Some(path.to_string()),
    }
}

fn remove_permanently(p: &str) -> bool {
    let is_dir = fsutil::is_dir_no_follow(p);
    let first = if is_dir { fs::remove_dir_all(p) } else { fs::remove_file(p) };
    if first.is_ok() && !fsutil::exists_no_follow(p) {
        return true;
    }
    // 只读缓存（Go mod、npm 等）解除只读后重试
    if is_dir {
        fsutil::chmod_u_plus_rw(p);
    } else {
        let _ = fsutil::run_process("/bin/chmod", &["u+w", p], 10);
    }
    let res = fsutil::run_process("/bin/rm", &["-rf", p], 180);
    res.ok() && !fsutil::exists_no_follow(p)
}

fn execute_command_item(item: &PlannedItem, cmd: &[String], report: &mut RemovalReport) {
    if cmd.is_empty() {
        report.failed_count += 1;
        report.failures.push(format!("{}：空命令已跳过", item.label));
        return;
    }
    let exe = if Path::new(&cmd[0]).is_absolute() {
        if fsutil::exists_no_follow(&cmd[0]) { Some(cmd[0].clone()) } else { None }
    } else {
        fsutil::find_executable(&cmd[0])
    };
    let Some(exe) = exe else {
        report.failed_count += 1;
        report.failures.push(format!("{}：找不到可执行程序 {}", item.label, cmd[0]));
        return;
    };

    // 绝不以 root 运行 brew / npm / docker 等工具
    let timeout = if cmd[0].contains("brew") || exe.contains("brew") { 300 } else { 120 };
    let res = fsutil::run_process(&exe, &cmd[1..], timeout);
    let already_gone = {
        let s = format!("{} {}", res.stderr.to_lowercase(), res.stdout.to_lowercase());
        s.contains("no such keg") || s.contains("is not installed") || s.contains("not installed")
    };

    if res.ok() || already_gone {
        report.deleted_count += 1;
        // brew cleanup 输出包含实际释放大小："freed approximately 123.4MB"
        let extra_freed = parse_brew_freed_bytes(&res.stdout);
        if extra_freed > 0 {
            report.freed_bytes += extra_freed;
        } else if item.size_bytes > 0 {
            report.freed_bytes += item.size_bytes;
        }
    } else {
        report.failed_count += 1;
        let tail: String = res.stderr.trim().chars().take(180).collect();
        report.failures.push(format!(
            "{}：命令失败（退出码 {}{}）{}",
            item.label,
            res.status,
            if res.timed_out { ", 超时" } else { "" },
            if tail.is_empty() { String::new() } else { format!("：{tail}") }
        ));
    }
}

fn parse_brew_freed_bytes(out: &str) -> u64 {
    let key = "freed approximately ";
    let Some(pos) = out.find(key) else { return 0 };
    let rest = &out[pos + key.len()..];
    let num_str: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let Ok(val) = num_str.parse::<f64>() else { return 0 };
    let after = rest[num_str.len()..].trim_start();
    let mult: f64 = if after.starts_with("TB") || after.starts_with("T") {
        1024f64 * 1024.0 * 1024.0 * 1024.0
    } else if after.starts_with("GB") || after.starts_with("G") {
        1024f64 * 1024.0 * 1024.0
    } else if after.starts_with("MB") || after.starts_with("M") {
        1024f64 * 1024.0
    } else if after.starts_with("KB") || after.starts_with("K") {
        1024f64
    } else {
        1.0
    };
    (val * mult) as u64
}

fn run_admin_batch(tasks: &[AdminTask], report: &mut RemovalReport) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // 路径全部位于 /tmp 且无空格，仅字母数字与连接符
    let base = format!("/tmp/fxclear-admin-{}-{}", std::process::id(), nanos);
    let script_path = format!("{base}.sh");
    let result_path = format!("{base}.res");

    let mut script = String::from("#!/bin/sh\n");
    for (i, task) in tasks.iter().enumerate() {
        script.push_str(&format!("\n# task {i}\n"));
        let n = task.lines.len();
        for (j, line) in task.lines.iter().enumerate() {
            if j + 1 < n {
                // 中间步骤尽力执行（如 launchctl bootout），最后一行判定成败
                script.push_str(&format!("{line}\n"));
            } else {
                script.push_str(&format!(
                    "if {line}; then echo \"OK {i}\" >> {res}; else echo \"FAIL {i}\" >> {res}; fi\n",
                    res = shell_quote(&result_path)
                ));
            }
        }
    }

    if fs::write(&result_path, b"").is_err() || fs::write(&script_path, script.as_bytes()).is_err() {
        report.failed_count += tasks.len();
        report.failures.push("无法创建临时提权脚本，系统级项目未执行".into());
        return;
    }
    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));

    let apple_script = format!(
        "do shell script \"/bin/sh {script_path}\" with administrator privileges"
    );
    let res = fsutil::run_process("/usr/bin/osascript", &["-e", &apple_script], 240);

    let results_text = fs::read_to_string(&result_path).unwrap_or_default();
    let mut ok_map: HashMap<usize, bool> = HashMap::new();
    for line in results_text.lines() {
        let mut parts = line.trim().split_whitespace();
        if let (Some(kind), Some(idx_s)) = (parts.next(), parts.next()) {
            if let Ok(i) = idx_s.parse::<usize>() {
                ok_map.insert(i, kind == "OK");
            }
        }
    }

    let _ = fs::remove_file(&script_path);
    let _ = fs::remove_file(&result_path);

    let combined_err = format!("{} {}", res.stderr, res.stdout).to_lowercase();
    let cancelled = combined_err.contains("user canceled") || combined_err.contains("(-128)") || combined_err.contains("-128") && combined_err.contains("canceled");
    if cancelled {
        report.admin_cancelled = true;
    }

    for (i, task) in tasks.iter().enumerate() {
        let succeeded = if let Some(path) = &task.path_to_verify {
            ok_map.get(&i).copied().unwrap_or(false) && !fsutil::exists_no_follow(path)
        } else {
            ok_map.get(&i).copied().unwrap_or(false)
        };

        if succeeded {
            report.deleted_count += 1;
            report.freed_bytes += task.size;
        } else {
            report.failed_count += 1;
            if cancelled || (!res.ok() && ok_map.get(&i).is_none()) {
                report.failures.push(format!("未获管理员授权或授权被取消，跳过系统项：{}", task.label));
            } else {
                report.failures.push(format!("管理员脚本删除失败：{}", task.label));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use crate::models::RemovalMode;
    use std::time::Duration;

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("fxclear-test-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn refuses_protected_paths_even_when_explicitly_requested() {
        let items = vec![
            PlannedItem { label: "root".into(), action: RemovalAction::Path("/".into()), size_bytes: 0 },
            PlannedItem { label: "system".into(), action: RemovalAction::Path("/System".into()), size_bytes: 0 },
            PlannedItem { label: "badpkg".into(), action: RemovalAction::PkgutilForget("a; rm -rf /".into()), size_bytes: 0 },
        ];
        let cancel = Arc::new(AtomicBool::new(false));
        let rep = execute_removal(&items, RemovalMode::Permanent, None, cancel, |_, _, _| {});
        assert_eq!(rep.failed_count, 3);
        assert_eq!(rep.deleted_count, 0);
    }

    #[test]
    fn deletes_temp_files_and_accounts_bytes() {
        let dir = unique_tmp_dir("del");
        fs::create_dir_all(&dir).unwrap();
        let payload = vec![b'x'; 8192];
        fs::write(dir.join("a.bin"), &payload).unwrap();

        let items = vec![PlannedItem {
            label: "temp dir".into(),
            action: RemovalAction::Path(dir.to_string_lossy().into_owned()),
            size_bytes: 8192,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let rep = execute_removal(&items, RemovalMode::Permanent, None, cancel, |_, _, _| {});
        assert_eq!(rep.failed_count, 0, "{:?}", rep.failures);
        assert_eq!(rep.deleted_count, 1);
        assert!(!dir.exists());
        assert!(rep.freed_bytes >= 8192);
    }

    #[test]
    fn trash_mode_moves_to_trash_recoverably() {
        let dir = unique_tmp_dir("trash");
        fs::create_dir_all(&dir).unwrap();
        let unique_name = format!("fxclear-test-file-{}.txt", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let target = dir.join(&unique_name);
        fs::write(&target, b"hello").unwrap();

        let items = vec![PlannedItem {
            label: "temp file".into(),
            action: RemovalAction::Path(target.to_string_lossy().into_owned()),
            size_bytes: 5,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let rep = execute_removal(&items, RemovalMode::Trash, None, cancel, |_, _, _| {});
        assert_eq!(rep.failed_count, 0, "{:?}", rep.failures);
        assert_eq!(rep.trashed_count, 1);
        assert!(!target.exists());
        assert_eq!(rep.trashed_bytes, 5);

        // 清理测试垃圾（从废纸篓里删掉我们刚扔进去的测试文件）
        if let Some(home) = std::env::home_dir() {
            if let Ok(rd) = fs::read_dir(home.join(".Trash")) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy() == unique_name {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
        let _ = fs::remove_dir_all(&dir);
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn command_failure_is_reported_and_never_elevated() {
        let items = vec![PlannedItem {
            label: "failcmd".into(),
            action: RemovalAction::Command(vec!["/bin/false".into()]),
            size_bytes: 0,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let rep = execute_removal(&items, RemovalMode::Permanent, None, cancel, |_, _, _| {});
        assert_eq!(rep.failed_count, 1);
        assert_eq!(rep.deleted_count, 0);
    }

    #[test]
    fn brew_freed_parser_works() {
        assert_eq!(parse_brew_freed_bytes("==> This operation has freed approximately 12.5MB of disk space."), 13_107_200);
        assert_eq!(parse_brew_freed_bytes("no message"), 0);
    }
}

#[cfg(test)]
mod batch_uniqueness_tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn two_consecutive_removals_in_same_second_create_independent_vault_batches() {
        // 使用文件锁保护 HOME 修改（与其他改 HOME 测试一致）
        let lock_file = std::fs::File::create("/tmp/fxc-test-exclusive-home.lock").unwrap();
        unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock_file), libc::LOCK_EX); }
        let orig_home = std::env::var("HOME").unwrap_or_default();
        let sand = std::env::temp_dir().join(format!("fxc_batch_uniq_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sand);
        std::fs::create_dir_all(&sand).unwrap();
        unsafe { std::env::set_var("HOME", &sand); }

        let f1 = sand.join("a_cache_file.txt");
        let f2 = sand.join("b_cache_file.txt");
        std::fs::write(&f1, b"111").unwrap();
        std::fs::write(&f2, b"222").unwrap();

        let mk = |p: &std::path::Path| vec![PlannedItem { label: "t".into(), action: RemovalAction::Path(p.to_string_lossy().into_owned()), size_bytes: 3 }];
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _r1 = execute_removal(&mk(&f1), RemovalMode::Vault, None, cancel.clone(), |_, _, _| {});
        let _r2 = execute_removal(&mk(&f2), RemovalMode::Vault, None, cancel, |_, _, _| {});

        let batches = crate::vault::list_vault_batches();
        assert_eq!(batches.len(), 2, "同秒连续两次清理必须产生 2 个独立保险箱批次，实际 {}: {:?}", batches.len(), batches.iter().map(|b| &b.id).collect::<Vec<_>>());
        assert_ne!(batches[0].id, batches[1].id);
        // 每个批次各自只有自己的 1 个 entry，不会混账
        assert!(batches.iter().all(|b| b.entries.len() == 1));
        let mut all_orig: Vec<&String> = batches.iter().flat_map(|b| b.entries.iter().map(|e| &e.original_path)).collect();
        all_orig.sort();
        assert_eq!(all_orig, vec![&f1.to_string_lossy().into_owned(), &f2.to_string_lossy().into_owned()]);

        unsafe { std::env::set_var("HOME", orig_home); }
        unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock_file), libc::LOCK_UN); }
        let _ = std::fs::remove_dir_all(&sand);
        let _ = std::io::stdout().write_all(b"");
    }
}
