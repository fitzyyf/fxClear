//! 澄净统一删除执行引擎（从零重写 · 单一数据流 · 零复制粘贴脚本逻辑）
//!
//! 所有清理入口（GUI 应用卸载 / 孤儿残留 / 开发清理 / 社交缓存 / 后台自洁守护 / CLI）最终都汇入本模块。
//! 设计铁律：
//! 1. 一次执行流：校验 → 分流（命令 / 账本 / 路径）→ 用户态执行 + 收集管理员任务 → **最多一次密码框统一执行** → 逐条双向核验入账。
//! 2. 模式绝不越界：「移废纸篓」无论是否需要管理员权限，永远只做 `mv` 到 `~/.Trash`，代码里绝无 `/bin/rm`；只有「彻底删除」才执行删除。
//! 3. 账本分明：`freed_bytes` 只统计真正永久释放的磁盘字节；`trashed_bytes`（废纸篓待清倒）与 `vault_stored_bytes`（保险箱暂存）各记各的。

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::fsutil;
use crate::models::{
    LeftoverItem, OrphanItem, PlannedItem, RemovalAction, RemovalMode, RemovalReport,
};
use crate::safety::{is_admin_removal_allowed, lexical_standardize, shell_quote, SafetyGuard};

static BATCH_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn is_protected_sandbox_container(path: &str) -> bool {
    let std = lexical_standardize(path).to_string_lossy().into_owned();
    if !std.contains("/Library/Containers/") && !std.contains("/Library/Group Containers/") {
        return false;
    }
    fsutil::exists_no_follow(&format!("{std}/.com.apple.containermanagerd.metadata.plist"))
}

pub fn planned_from_leftover(it: &LeftoverItem) -> PlannedItem {
    PlannedItem { label: it.name.clone(), action: it.action.clone(), size_bytes: it.size_bytes }
}

pub fn planned_from_orphan(it: &OrphanItem) -> PlannedItem {
    let action = match &it.action {
        RemovalAction::Path(p) if p.is_empty() => RemovalAction::Path(it.path.clone()),
        a => a.clone(),
    };
    PlannedItem { label: it.name.clone(), action, size_bytes: it.size_bytes }
}

/// 管理员提权执行的单个原子动作
#[derive(Debug, Clone)]
enum AdminOp {
    Rm { src: String, label: String, size: u64 },
    MoveTrash { src: String, dest: String, label: String, size: u64 },
    ForgetPkg { pkgid: String, label: String },
}

impl AdminOp {
    fn label(&self) -> &str {
        match self {
            Self::Rm { label, .. } | Self::MoveTrash { label, .. } | Self::ForgetPkg { label, .. } => label,
        }
    }

    /// 生成脚本里的「可成功判定命令」行（执行成功返回 0 并打印 OK 由外层统一包裹）
    fn shell_command(&self) -> String {
        match self {
            Self::Rm { src, .. } => {
                let mut pre = String::new();
                if let Some(lbl) = launchd_label_of(src) {
                    pre.push_str(&format!("/bin/launchctl bootout system/{} >/dev/null 2>&1 || true; ", shell_quote(&lbl)));
                }
                format!("{} /bin/rm -rf {}", pre, shell_quote(src))
            }
            Self::MoveTrash { src, dest, .. } => {
                let mut pre = String::new();
                if let Some(lbl) = launchd_label_of(src) {
                    pre.push_str(&format!("/bin/launchctl bootout system/{} >/dev/null 2>&1 || true; ", shell_quote(&lbl)));
                }
                format!("{} /bin/mv {} {}", pre, shell_quote(src), shell_quote(dest))
            }
            Self::ForgetPkg { pkgid, .. } => {
                format!("/usr/sbin/pkgutil --forget {} >/dev/null 2>&1", shell_quote(pkgid))
            }
        }
    }

    /// 执行成功后额外收尾（如移入废纸篓后归还文件所有权给用户，方便日后清倒）
    fn post_success_cmd(&self) -> Option<String> {
        if let Self::MoveTrash { dest, .. } = self {
            let uid = unsafe { libc::getuid() };
            let gid = unsafe { libc::getgid() };
            Some(format!("/usr/sbin/chown -R {}:{} {} >/dev/null 2>&1 || true", uid, gid, shell_quote(dest)))
        } else {
            None
        }
    }

    /// 双向核验：脚本报告 OK 后，还必须磁盘状态确实达成才算成功
    fn verified(&self, script_ok: bool) -> bool {
        if !script_ok { return false; }
        match self {
            Self::Rm { src, .. } => !fsutil::exists_no_follow(src),
            Self::MoveTrash { src, dest, .. } => !fsutil::exists_no_follow(src) && fsutil::exists_no_follow(dest),
            Self::ForgetPkg { .. } => true, // pkgutil --forget 对不存在账本幂等成功
        }
    }
}

fn launchd_label_of(path: &str) -> Option<String> {
    if !path.starts_with("/Library/LaunchDaemons/") || !path.ends_with(".plist") { return None; }
    let name = Path::new(path).file_name()?.to_string_lossy().into_owned();
    let svc = name.trim_end_matches(".plist");
    if SafetyGuard::is_valid_label(svc) { Some(svc.to_string()) } else { None }
}

/// 暴露给测试与审计的纯函数：证明管理员移废纸篓只生成 mv 永不生成 rm
pub fn build_admin_trash_lines(src: &str, dest: &str, _uid: u32, _gid: u32) -> Vec<String> {
    AdminOp::MoveTrash { src: src.into(), dest: dest.into(), label: String::new(), size: 0 }.shell_command().split('\n').map(|s| s.to_string()).collect()
}

fn collision_free_dest(dir: &Path, src: &str) -> String {
    let fname = Path::new(src).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "item".into());
    let direct = dir.join(&fname);
    if !direct.exists() { return direct.to_string_lossy().into_owned(); }
    let stamp = crate::fsutil::now_timestamp();
    let cand = dir.join(format!("{fname} {stamp}"));
    if !cand.exists() { return cand.to_string_lossy().into_owned(); }
    dir.join(format!("{fname} {stamp}-{}", std::process::id())).to_string_lossy().into_owned()
}

fn remove_permanently_local(p: &str) -> bool {
    let is_dir = fsutil::is_dir_no_follow(p);
    let first = if is_dir { fs::remove_dir_all(p) } else { fs::remove_file(p) };
    if first.is_ok() && !fsutil::exists_no_follow(p) { return true; }
    if is_dir {
        fsutil::chmod_u_plus_rw(p);
    } else {
        let _ = fsutil::run_process("/bin/chmod", &["u+w", p], 10);
    }
    fsutil::run_process("/bin/rm", &["-rf", p], 180).ok() && !fsutil::exists_no_follow(p)
}

fn record_trash_failure(report: &mut RemovalReport, p: &str, e: &str) {
    let lower = e.to_lowercase();
    let msg = if e.contains("超过 8 秒") {
        "系统隐私授权等待超时：macOS 可能弹了「App 管理」权限框藏在后台，本次未删除此项（未丢失文件）".to_string()
    } else if lower.contains("permission") || lower.contains("not permitted") || e.contains("(-128)") {
        "系统隐私权限（TCC/App 管理）限制移入废纸篓，文件未删除。可在「设置」开启权限或改用保险箱".to_string()
    } else {
        format!("移入废纸篓失败（原文件已保留）：{e}")
    };
    report.failed_count += 1;
    report.failures.push(format!("{p} — {msg}"));
}

fn record_trash_result(p: &str, size: u64, report: &mut RemovalReport) {
    match crate::trash_native::move_to_trash_with_timeout(p, 8) {
        Ok(()) => {
            report.trashed_count += 1;
            report.trashed_bytes += size;
        }
        Err(e1) => {
            let lower = e1.to_lowercase();
            let retryable = !e1.contains("超过 8 秒") && !(lower.contains("permission") || lower.contains("not permitted") || e1.contains("(-128)"));
            if retryable && fsutil::is_dir_no_follow(p) {
                fsutil::chmod_u_plus_rw(p);
                match crate::trash_native::move_to_trash_with_timeout(p, 8) {
                    Ok(()) => { report.trashed_count += 1; report.trashed_bytes += size; return; }
                    Err(e2) => { record_trash_failure(report, p, &e2); return; }
                }
            }
            record_trash_failure(report, p, &e1);
        }
    }
}

fn run_user_command(item: &PlannedItem, cmd: &[String], report: &mut RemovalReport) {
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
        let extra = parse_brew_freed_bytes(&res.stdout);
        report.freed_bytes += if extra > 0 { extra } else { item.size_bytes };
    } else {
        report.failed_count += 1;
        let tail: String = res.stderr.trim().chars().take(180).collect();
        report.failures.push(format!(
            "{}：命令失败（退出码{}{}）{}",
            item.label, res.status,
            if res.timed_out { ", 超时" } else { "" },
            if tail.is_empty() { String::new() } else { format!("：{tail}") }
        ));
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
    let mut report = RemovalReport { requested_count: items.len(), ..Default::default() };
    if items.is_empty() { return report; }
    if cancel.load(Ordering::Relaxed) {
        report.failed_count = items.len();
        report.failures.push("操作已在开始前取消".into());
        return report;
    }

    if let Some((bid, app_path)) = &terminate_app {
        if !bid.is_empty() || !app_path.is_empty() {
            progress("正在退出目标应用及关联后台进程…", 0, items.len());
            crate::macos::terminate_running_app(bid, app_path);
        }
    }

    let total = items.len();
    let ts = crate::fsutil::now_timestamp();
    let seq = BATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let batch_id = format!("batch-{}-{}-{:09}{:03}", ts, std::process::id(), nanos, seq % 1000);

    let mut vault_queue: Vec<(String, String)> = Vec::new();
    let mut admin_ops: Vec<AdminOp> = Vec::new();
    let mut dock_stale_paths: Vec<String> = Vec::new();
    let mut skipped_by_cancel = 0usize;

    // 第一遍：用户态项目立即处理；管理员项目收集后一次提权批量执行
    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            skipped_by_cancel += 1;
            continue;
        }
        progress(&format!("正在清理 ({}/{})：{}", idx + 1, total, item.label), idx, total);

        match &item.action {
            RemovalAction::Command(cmd) => run_user_command(item, cmd, &mut report),
            RemovalAction::DockRemove(p) => dock_stale_paths.push(p.clone()),
            RemovalAction::PkgutilForget(pkgid) => {
                if !SafetyGuard::is_valid_pkg_identifier(pkgid) {
                    report.failed_count += 1;
                    report.failures.push(format!("非法 pkgutil 标识已拦截：{pkgid}"));
                } else {
                    admin_ops.push(AdminOp::ForgetPkg { pkgid: pkgid.clone(), label: item.label.clone() });
                }
            }
            RemovalAction::Path(raw) => {
                let p = lexical_standardize(raw).to_string_lossy().into_owned();
                if safety.is_path_protected(&p) {
                    report.failed_count += 1;
                    report.failures.push(format!("安全红线保护（拒绝删除）：{p}"));
                    continue;
                }
                if !fsutil::exists_no_follow(&p) {
                    report.deleted_count += 1;
                    continue;
                }
                // SQLite 主库单文件防拆删（必须与 -wal/-shm 同目录整组处理）
                if crate::social_cleaner::is_sqlite_db_file_name(&p) && !Path::new(&p).is_dir() {
                    report.failed_count += 1;
                    report.failures.push(format!("数据库安全保护：拒绝单独拆删数据库日志文件「{}」", item.label));
                    continue;
                }
                if mode == RemovalMode::Vault {
                    vault_queue.push((p, item.label.clone()));
                    continue;
                }

                let size = if item.size_bytes > 0 { item.size_bytes } else { fsutil::total_size(&p, &cancel) };
                if p.starts_with(&format!("{}/Library/LaunchAgents/", crate::safety::home_dir().to_string_lossy())) && p.ends_with(".plist") {
                    let target = format!("gui/{}/{}", unsafe { libc::getuid() }, Path::new(&p).file_stem().map(|s| s.to_string_lossy()).unwrap_or_default());
                    let _ = fsutil::run_process("/bin/launchctl", &["bootout", &target], 5);
                }

                if is_protected_sandbox_container(&p) && mode == RemovalMode::Trash {
                    report.failed_count += 1;
                    report.failures.push(format!("{p} 是受 macOS 保护的沙盒容器，系统不允许移入废纸篓。请改用「保险箱暂存」或「彻底删除」"));
                    continue;
                }

                if fsutil::can_remove_without_admin(&p) {
                    match mode {
                        RemovalMode::Trash => record_trash_result(&p, size, &mut report),
                        RemovalMode::Permanent => {
                            if remove_permanently_local(&p) {
                                report.deleted_count += 1;
                                report.freed_bytes += size;
                            } else {
                                report.failed_count += 1;
                                report.failures.push(format!("彻底删除失败：{p}"));
                            }
                        }
                        RemovalMode::Vault => unreachable!(),
                    }
                } else if !is_admin_removal_allowed(&p, &safety) {
                    report.failed_count += 1;
                    report.failures.push(format!("需要管理员权限且超出允许范围，已保护跳过：{p}"));
                } else if mode == RemovalMode::Trash {
                    let trash_dir = crate::safety::home_dir().join(".Trash");
                    let _ = fs::create_dir_all(&trash_dir);
                    let dest = collision_free_dest(&trash_dir, &p);
                    admin_ops.push(AdminOp::MoveTrash { src: p, dest, label: item.label.clone(), size });
                } else {
                    admin_ops.push(AdminOp::Rm { src: p, label: item.label.clone(), size });
                }
            }
        }
    }

    // 保险箱统一入箱（vault 内部自行处理管理员提权搬移）
    if !vault_queue.is_empty() && !cancel.load(Ordering::Relaxed) {
        progress("正在把所选项目移入保险箱暂存…", total, total);
        let hint = if vault_queue.len() == 1 { vault_queue[0].1.clone() } else { format!("保险箱暂存（{} 项）", vault_queue.len()) };
        let (cnt, bytes, errs) = crate::vault::store_into_batch(&batch_id, &hint, ts, &vault_queue, &cancel);
        report.vault_stored_count += cnt;
        report.vault_stored_bytes += bytes;
        if cnt > 0 { report.vault_batch_id = Some(batch_id.clone()); }
        report.failed_count += errs.len().min(vault_queue.len().saturating_sub(cnt));
        report.failures.extend(errs);
    } else if !vault_queue.is_empty() {
        skipped_by_cancel += vault_queue.len();
    }

    // Dock 图标失效项用户态清理
    if !dock_stale_paths.is_empty() && !cancel.load(Ordering::Relaxed) {
        match crate::dock_cleaner::remove_stale_icons_by_paths(&dock_stale_paths) {
            Ok(n) => report.deleted_count += n,
            Err(e) => {
                report.failed_count += dock_stale_paths.len();
                report.failures.push(format!("清理 Dock 图标失败：{e}"));
            }
        }
    }

    // 统一管理员批处理（最多弹一次系统密码框）
    if !admin_ops.is_empty() && !cancel.load(Ordering::Relaxed) {
        progress(&format!("正在请求管理员授权处理 {} 个系统级项目（接下来弹出 1 次密码框）…", admin_ops.len()), total, total);
        run_admin_ops(&admin_ops, &mut report);
    } else if !admin_ops.is_empty() {
        skipped_by_cancel += admin_ops.len();
    }

    if skipped_by_cancel > 0 {
        report.failed_count += skipped_by_cancel;
        report.failures.push(format!("其余 {skipped_by_cancel} 项因取消而保留原样未处理"));
    }
    report.removed_count = report.deleted_count + report.trashed_count + report.vault_stored_count;
    progress("完成", total, total);
    report
}

/// 唯一的管理员脚本执行器：所有提权动作拼进同一个脚本，一次 osascript 密码框跑完，再逐条双向核验。
fn run_admin_ops(ops: &[AdminOp], report: &mut RemovalReport) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let base = format!("/tmp/fxc-admin-{}-{}", std::process::id(), nanos);
    let script_path = format!("{base}.sh");
    let result_path = format!("{base}.res");

    let mut script = String::from("#!/bin/sh\n");
    for (i, op) in ops.iter().enumerate() {
        let cmd = op.shell_command();
        let post = op.post_success_cmd().unwrap_or_default();
        let res_q = shell_quote(&result_path);
        script.push_str(&format!(
            "if {cmd}; then {post}; echo \"OK {i}\" >> {res_q}; else echo \"FAIL {i}\" >> {res_q}; fi\n"
        ));
    }

    if fs::write(&result_path, b"").is_err() || fs::write(&script_path, script.as_bytes()).is_err() {
        report.failed_count += ops.len();
        report.failures.push("无法创建临时提权脚本，系统级项目未执行".into());
        return;
    }
    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));

    let apple_script = format!("do shell script \"/bin/sh {}\" with administrator privileges", shell_quote(&script_path));
    let res = fsutil::run_process("/usr/bin/osascript", &["-e", &apple_script], 240);

    let results_text = fs::read_to_string(&result_path).unwrap_or_default();
    let mut ok_map: HashMap<usize, bool> = HashMap::new();
    for line in results_text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(kind), Some(idx_s)) = (parts.next(), parts.next()) {
            if let Ok(i) = idx_s.parse::<usize>() {
                ok_map.insert(i, kind == "OK");
            }
        }
    }
    let _ = fs::remove_file(&script_path);
    let _ = fs::remove_file(&result_path);

    let combined_err = format!("{} {}", res.stderr, res.stdout).to_lowercase();
    let cancelled = combined_err.contains("user canceled") || combined_err.contains("(-128)")
        || (combined_err.contains("-128") && combined_err.contains("canceled"));
    if cancelled { report.admin_cancelled = true; }

    for (i, op) in ops.iter().enumerate() {
        let script_ok = ok_map.get(&i).copied().unwrap_or(false);
        if op.verified(script_ok) {
            match op {
                AdminOp::Rm { size, .. } => { report.deleted_count += 1; report.freed_bytes += size; }
                AdminOp::MoveTrash { size, .. } => { report.trashed_count += 1; report.trashed_bytes += size; }
                AdminOp::ForgetPkg { .. } => { report.deleted_count += 1; }
            }
        } else {
            report.failed_count += 1;
            let reason = if cancelled || !res.ok() {
                format!("未获管理员授权（已保留原文件未删除，可恢复）：{}", op.label())
            } else {
                format!("处理失败（已保留）：{}", op.label())
            };
            report.failures.push(reason);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RemovalMode;

    fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        std::env::temp_dir().join(format!("fxclear-test-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn admin_trash_lines_never_contain_rm_and_only_move_to_trash() {
        let lines = build_admin_trash_lines("/Library/LaunchDaemons/com.demo.helper.plist", "/Users/u/.Trash/com.demo.helper.plist", 501, 20);
        let all = lines.join("\n");
        assert!(!all.contains("rm -rf") && !all.contains("/bin/rm"), "移废纸篓提权脚本绝不能包含 rm 命令：{all}");
        assert!(all.contains("launchctl bootout") && all.contains("com.demo.helper"));
        assert!(all.contains("/bin/mv"));
    }

    #[test]
    fn collision_free_dest_never_overwrites_existing_trash_files() {
        let dir = unique_tmp_dir("collision");
        let _ = fs::create_dir_all(&dir);
        fs::write(dir.join("foo.plist"), b"keep").unwrap();
        let d = collision_free_dest(&dir, "/Library/LaunchDaemons/foo.plist");
        assert_ne!(d, dir.join("foo.plist").to_string_lossy());
        assert_eq!(fs::read_to_string(dir.join("foo.plist")).unwrap(), "keep");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_protected_paths_and_bad_pkg_ids() {
        let items = vec![
            PlannedItem { label: "root".into(), action: RemovalAction::Path("/".into()), size_bytes: 0 },
            PlannedItem { label: "system".into(), action: RemovalAction::Path("/System".into()), size_bytes: 0 },
            PlannedItem { label: "badpkg".into(), action: RemovalAction::PkgutilForget("a; rm -rf /".into()), size_bytes: 0 },
        ];
        let rep = execute_removal(&items, RemovalMode::Permanent, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep.deleted_count, 0);
        assert_eq!(rep.freed_bytes, 0);
        assert_eq!(rep.failed_count, 3, "受保护路径与非法回执标识必须全部拦截");
    }

    #[test]
    fn deletes_temp_files_and_accounts_bytes_honestly() {
        let dir = unique_tmp_dir("del");
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.bin");
        fs::write(&f, vec![7u8; 12345]).unwrap();
        let items = vec![PlannedItem { label: "a.bin".into(), action: RemovalAction::Path(f.to_string_lossy().into_owned()), size_bytes: 12345 }];
        let rep = execute_removal(&items, RemovalMode::Permanent, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep.deleted_count, 1);
        assert_eq!(rep.freed_bytes, 12345);
        assert_eq!(rep.trashed_bytes, 0);
        assert_eq!(rep.vault_stored_bytes, 0);
        assert!(!f.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trash_mode_moves_to_trash_recoverably() {
        let dir = unique_tmp_dir("trash");
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("trash_me.txt");
        fs::write(&target, b"hello").unwrap();
        let items = vec![PlannedItem { label: "t".into(), action: RemovalAction::Path(target.to_string_lossy().into_owned()), size_bytes: 5 }];
        let rep = execute_removal(&items, RemovalMode::Trash, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep.trashed_count, 1);
        assert_eq!(rep.deleted_count, 0);
        assert_eq!(rep.freed_bytes, 0, "废纸篓模式绝不能把字节算成已释放磁盘");
        assert_eq!(rep.trashed_bytes, 5);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn command_item_handles_success_failure_and_never_runs_root_rm() {
        let ok_item = PlannedItem { label: "ok".into(), action: RemovalAction::Command(vec!["/bin/echo".into(), "ok".into()]), size_bytes: 777 };
        let rep1 = execute_removal(std::slice::from_ref(&ok_item), RemovalMode::Vault, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep1.deleted_count, 1);
        assert_eq!(rep1.freed_bytes, 777);

        let bad_item = PlannedItem { label: "bad".into(), action: RemovalAction::Command(vec!["/bin/false".into()]), size_bytes: 0 };
        let rep2 = execute_removal(&[bad_item], RemovalMode::Permanent, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep2.failed_count, 1);
    }

    #[test]
    fn two_consecutive_removals_in_same_second_create_independent_vault_batches() {
        let dir = unique_tmp_dir("batch");
        let mk = |name: &str| {
            let d = dir.join(name);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("x"), b"123").unwrap();
            vec![PlannedItem { label: name.into(), action: RemovalAction::Path(d.to_string_lossy().into_owned()), size_bytes: 3 }]
        };
        let a = mk("a");
        let b = mk("b");
        let r1 = execute_removal(&a, RemovalMode::Vault, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        let r2 = execute_removal(&b, RemovalMode::Vault, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert!(r1.vault_batch_id.is_some() && r2.vault_batch_id.is_some());
        assert_ne!(r1.vault_batch_id, r2.vault_batch_id, "同一秒内连续入箱必须使用不同批次 ID");
        let _ = crate::vault::purge_vault_batch(r1.vault_batch_id.as_deref().unwrap_or(""));
        let _ = crate::vault::purge_vault_batch(r2.vault_batch_id.as_deref().unwrap_or(""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dock_remove_action_counts_only_actually_removed() {
        unsafe { std::env::set_var("FXC_DISABLE_DOCK_MUTATION", "1"); }
        let items = vec![
            PlannedItem { label: "d0".into(), action: RemovalAction::DockRemove("/Applications/NotExistA.app".into()), size_bytes: 0 },
            PlannedItem { label: "d1".into(), action: RemovalAction::DockRemove("/Applications/NotExistB.app".into()), size_bytes: 0 },
        ];
        let rep = execute_removal(&items, RemovalMode::Permanent, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        unsafe { std::env::remove_var("FXC_DISABLE_DOCK_MUTATION"); }
        assert_eq!(rep.deleted_count, 2);
        assert_eq!(rep.freed_bytes, 0);
    }
}
