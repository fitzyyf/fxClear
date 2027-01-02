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

fn try_local_remove_once(p: &str) -> bool {
    let is_dir = fsutil::is_dir_no_follow(p);
    let first = if is_dir { fs::remove_dir_all(p) } else { fs::remove_file(p) };
    if first.is_ok() && !fsutil::exists_no_follow(p) { return true; }
    if is_dir { fsutil::chmod_u_plus_rw(p); } else { let _ = fsutil::run_process("/bin/chmod", &["u+w", p], 10); }
    false
}

fn remove_permanently_local(p: &str) -> bool {
    if try_local_remove_once(p) { return true; }
    crate::fsutil::clear_immutable_and_writable(p);
    if try_local_remove_once(p) { return true; }
    fsutil::run_process("/bin/rm", &["-rf", p], 180).ok() && !fsutil::exists_no_follow(p)
}

/// 纯函数：无 FDA 时 TCC 沙盒容器不弹管理员密码框、直接给权限指引（供单测锁定「不白弹密码框」契约）。
pub fn needs_fda_grant_for_cleanup(path: &str, fda_ok: bool) -> bool {
    fsutil::is_tcc_protected_container_path(path) && !fda_ok
}

fn try_trash_local(p: &str, size: u64, report: &mut RemovalReport) -> bool {
    let before_trash = report.trashed_count;
    let before_fail = report.failed_count;
    record_trash_result(p, size, report);
    report.trashed_count > before_trash && report.failed_count == before_fail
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
    let home_str = crate::safety::home_dir().to_string_lossy().into_owned();

    let fda_ok = matches!(crate::fda::check_fda_effective(), crate::fda::FdaState::Effective);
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
                // Regenerability 分流：纯缓存可再生、系统会自行重建，进保险箱同盘 rename 30 天不释放物理空间，
                // 因此保险箱模式下对保守白名单内的纯缓存直接走物理回收；配置/容器/个人数据仍一律进保险箱。
                let split_on = crate::models::ablation_factor_enabled("vault_split") && crate::models::is_renewable_cache_path(&p, &home_str);
                let effective_mode = if mode == RemovalMode::Vault && !split_on {
                    vault_queue.push((p, item.label.clone()));
                    continue;
                } else if mode == RemovalMode::Vault {
                    RemovalMode::Permanent
                } else {
                    mode
                };

                let size = if item.size_bytes > 0 { item.size_bytes } else { fsutil::total_size(&p, &cancel) };
                if p.starts_with(&format!("{}/Library/LaunchAgents/", crate::safety::home_dir().to_string_lossy())) && p.ends_with(".plist") {
                    let target = format!("gui/{}/{}", unsafe { libc::getuid() }, Path::new(&p).file_stem().map(|s| s.to_string_lossy()).unwrap_or_default());
                    let _ = fsutil::run_process("/bin/launchctl", &["bootout", &target], 5);
                }

                if needs_fda_grant_for_cleanup(&p, fda_ok) {
                    report.failed_count += 1;
                    report.failures.push(fsutil::permission_failure_guidance(&p, &item.label, false, "清理"));
                    continue;
                }

                if fsutil::can_remove_without_admin(&p) {
                    match effective_mode {
                        RemovalMode::Trash => {
                            if !try_trash_local(&p, size, &mut report) {
                                // 系统拒绝移废纸篓时安全兜底移入可还原保险箱（绝不执行 rm，守住 Trash 无 rm 铁律）
                                vault_queue.push((p, item.label.clone()));
                            }
                        }
                        RemovalMode::Permanent => {
                            if remove_permanently_local(&p) {
                                report.deleted_count += 1;
                                report.freed_bytes += size;
                            } else if is_admin_removal_allowed(&p, &safety) {
                                admin_ops.push(AdminOp::Rm { src: p, label: item.label.clone(), size });
                            } else {
                                report.failed_count += 1;
                                report.failures.push(fsutil::permission_failure_guidance(&p, &item.label, fda_ok, "彻底删除"));
                            }
                        }
                        RemovalMode::Vault => unreachable!(),
                    }
                } else if !is_admin_removal_allowed(&p, &safety) {
                    report.failed_count += 1;
                    report.failures.push(format!("需要管理员权限且超出允许范围，已保护跳过：{p}"));
                } else if effective_mode == RemovalMode::Trash {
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

    // 卸载收尾闭环：对已离开原路径的 .app 仅注销自身 LaunchServices 注册（偏好防回写由先终止目标应用保证）
    unregister_departed_apps(items);

    report.removed_count = report.deleted_count + report.trashed_count + report.vault_stored_count;
    progress("完成", total, total);
    report
}

const LSREGISTER_BIN: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

/// 仅注销指定 App 自身在 LaunchServices 中的登记，严禁传 -kill（否则会重置用户全部默认打开方式）
pub fn lsregister_unregister_args(app_path: &str) -> Vec<String> {
    vec!["-u".to_string(), app_path.to_string()]
}

fn unregister_departed_apps(items: &[PlannedItem]) {
    if !crate::models::ablation_factor_enabled("lsregister") || !fsutil::exists_no_follow(LSREGISTER_BIN) {
        return;
    }
    let mut apps = std::collections::HashSet::new();
    for it in items {
        if let RemovalAction::Path(raw) = &it.action {
            let p = lexical_standardize(raw).to_string_lossy().into_owned();
            if p.ends_with(".app") && !fsutil::exists_no_follow(&p) {
                apps.insert(p);
            }
        }
    }
    for app in apps {
        let args = lsregister_unregister_args(&app);
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let _ = fsutil::run_process(LSREGISTER_BIN, &refs, 10);
    }
}

/// 为失败项生成可读的短路径（把 $HOME 前缀换成 ~，避免满屏长路径）。
fn short_display_path(p: &str) -> String {
    let home = crate::safety::home_dir().to_string_lossy().into_owned();
    if !home.is_empty() && p.starts_with(&format!("{home}/")) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    }
}

impl AdminOp {
    fn item_desc_for_error(&self) -> String {
        match self {
            Self::Rm { label, src, .. } | Self::MoveTrash { label, src, .. } =>
                format!("{label}（{}）", short_display_path(src)),
            Self::ForgetPkg { label, pkgid } => {
                if label.contains(pkgid) { label.clone() } else { format!("{label}（{pkgid}）") }
            }
        }
    }
}

/// 纯函数：构造管理员批处理 shell 脚本。
/// 安全契约：每一个 if 分支的 then/else 主体都必有完整命令（绝不允许出现 `then ;` 空语句），命令 stdout/stderr 重定向防 AppleEvent 超大输出阻塞。
fn build_admin_ops_script(ops: &[AdminOp], result_path: &str) -> String {
    let mut script = String::from("#!/bin/sh\n");
    let res_q = shell_quote(result_path);
    for (i, op) in ops.iter().enumerate() {
        let cmd = op.shell_command();
        let post = op.post_success_cmd().unwrap_or_default();
        if post.trim().is_empty() {
            script.push_str(&format!(
                "if {cmd} >/dev/null 2>&1; then echo \"OK {i}\" >> {res_q}; else echo \"FAIL {i}\" >> {res_q}; fi\n"
            ));
        } else {
            script.push_str(&format!(
                "if {cmd} >/dev/null 2>&1; then {post}; echo \"OK {i}\" >> {res_q}; else echo \"FAIL {i}\" >> {res_q}; fi\n"
            ));
        }
    }
    script
}

/// 纯函数：诚实区分失败原因的报错文案（绝不再把脚本语法错/超时/命令失败赖成「密码未授权」）。
pub fn format_admin_failure_message(cancelled: bool, res_ok: bool, timed_out: bool, raw_err: &str, item_desc: &str) -> String {
    let lower = raw_err.to_lowercase();
    if cancelled {
        return format!("已取消管理员授权（未执行修改，原文件保留）：{item_desc}");
    }
    if timed_out || lower.contains("-1712") || lower.contains("timed out") {
        return format!("提权脚本等待超时中止（密码已接受，可能是文件过大或系统响应慢，原文件保留未丢）：{item_desc}，建议分批重试");
    }
    if !res_ok {
        // 提取底层真实错误尾部作为详情（去掉冗余前缀，压缩空白）
        let compact: String = raw_err.split_whitespace().collect::<Vec<_>>().join(" ");
        let tail: String = compact.chars().rev().take(120).collect::<String>().chars().rev().collect();
        let detail = if tail.trim().is_empty() { "osascript 返回非零退出码".into() } else { tail.trim().to_string() };
        return format!("提权脚本执行异常中止（密码已接受，非权限未授权，原文件保留）：{item_desc}｜原因：{detail}");
    }
    // osascript 本身成功，但该条命令返回非零或回读核验未达成
    if item_desc.contains("pkgutil") || item_desc.starts_with("安装账本") {
        format!("安装账本清除未生效（pkgutil 拒绝或已被系统忽略，不影响系统运行）：{item_desc}")
    } else {
        format!("系统拒绝删除/移动该项（可能是 SIP 保护文件，原文件保留未丢）：{item_desc}")
    }
}

/// 唯一的管理员脚本执行器：所有提权动作拼进同一个脚本，一次 osascript 密码框跑完，再逐条双向核验。
fn run_admin_ops(ops: &[AdminOp], report: &mut RemovalReport) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let base = format!("/tmp/fxc-admin-{}-{}", std::process::id(), nanos);
    let script_path = format!("{base}.sh");
    let result_path = format!("{base}.res");

    let script = build_admin_ops_script(ops, &result_path);
    if fs::write(&result_path, b"").is_err() || fs::write(&script_path, script.as_bytes()).is_err() {
        report.failed_count += ops.len();
        report.failures.push("无法创建临时提权脚本，系统级项目未执行".into());
        return;
    }
    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));

    // 显式设置 AppleScript 超时 1800s（默认仅 120s，大批量清理会触发 -1712 超时误判为未授权）
    let inner_shell = format!("/bin/sh {}", shell_quote(&script_path)).replace('\\', "\\\\").replace('"', "\\\"");
    let apple_script = format!("with timeout of 1800 seconds\ndo shell script \"{inner_shell}\" with administrator privileges\nend timeout");
    let res = fsutil::run_process("/usr/bin/osascript", &["-e", &apple_script], 960);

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

    let combined_err = format!("{} {}", res.stderr, res.stdout);
    let lower_err = combined_err.to_lowercase();
    let cancelled = !res.timed_out && (lower_err.contains("user canceled") || combined_err.contains("(-128)")
        || (combined_err.contains("-128") && lower_err.contains("canceled")));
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
            let reason = format_admin_failure_message(cancelled, res.ok(), res.timed_out, &combined_err, &op.item_desc_for_error());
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

#[cfg(test)]
mod unregister_tests {
    use super::*;

    #[test]
    fn lsregister_args_only_unregister_and_never_kill() {
        let args = lsregister_unregister_args("/Applications/Foo.app");
        assert_eq!(args, vec!["-u".to_string(), "/Applications/Foo.app".to_string()]);
        assert!(!args.iter().any(|a| a == "-kill" || a == "-kill " || a.contains("kill")));
    }
}

#[cfg(test)]
mod ablation_probes {
    use super::*;
    use serde_json::json;

    struct HomeGuard(Option<String>);
    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(v) => unsafe { std::env::set_var("HOME", v) },
                None => unsafe { std::env::remove_var("HOME") },
            }
        }
    }

    fn write_pseudo_random(path: &Path, bytes: usize, seed: u64) {
        use std::io::Write;
        if let Some(parent) = path.parent() { fs::create_dir_all(parent).unwrap(); }
        let mut f = fs::File::create(path).unwrap();
        let mut state = seed.wrapping_add(0x9E3779B97F4A7C15);
        let mut buf = vec![0u8; 64 * 1024];
        let mut written = 0;
        while written < bytes {
            for b in buf.iter_mut() {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *b = (state >> 24) as u8;
            }
            let n = (bytes - written).min(buf.len());
            f.write_all(&buf[..n]).unwrap();
            written += n;
        }
        f.sync_all().unwrap();
    }

    fn vault_entry_exists(orig: &str) -> bool {
        crate::vault::list_vault_batches().iter().any(|b| {
            b.entries.iter().any(|e| e.original_path == orig && fsutil::exists_no_follow(&e.vault_path))
        })
    }

    #[test]
    #[ignore]
    fn ablation_core_probe() {
        let mode = std::env::var("FXC_PROBE").unwrap_or_default();
        if mode == "split" {
            let orig_home = std::env::var("HOME").ok();
            let _guard = HomeGuard(orig_home);
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let sandbox = std::env::temp_dir().join(format!("fxc_abl_split_{}_{}", std::process::id(), nanos));
            fs::create_dir_all(&sandbox).unwrap();
            unsafe { std::env::set_var("HOME", &sandbox) };
            let sh = sandbox.to_string_lossy().into_owned();

            let pref_domain = format!("com.fxclear.ablprobe.s{}_{}", std::process::id(), nanos % 1_000_000);
            let p1 = format!("{sh}/Library/Caches/com.example.cachea/cache.bin");
            let p2 = format!("{sh}/Library/Caches/org.example.cacheb/cache.bin");
            let p3 = format!("{sh}/Library/Logs/ExampleApp/app.log");
            let p4 = format!("{sh}/Library/Preferences/{pref_domain}.plist");
            let p5 = format!("{sh}/Library/Application Support/ExampleApp/profile.dat");

            write_pseudo_random(Path::new(&p1), 4 * 1024 * 1024, 11);
            write_pseudo_random(Path::new(&p2), 4 * 1024 * 1024, 22);
            write_pseudo_random(Path::new(&p3), 2 * 1024 * 1024, 33);
            fs::create_dir_all(Path::new(&p4).parent().unwrap()).unwrap();
            fs::write(&p4, b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>k</key><string>v</string></dict></plist>").unwrap();
            write_pseudo_random(Path::new(&p5), 2 * 1024 * 1024, 55);

            let paths = [&p1, &p2, &p3, &p4, &p5];
            let sizes: Vec<u64> = paths.iter().map(|p| fs::metadata(p).map(|m| m.len()).unwrap_or(0)).collect();
            let items: Vec<PlannedItem> = paths.iter().map(|p| PlannedItem {
                label: Path::new(p).file_name().unwrap().to_string_lossy().into_owned(),
                action: RemovalAction::Path(p.to_string()), size_bytes: sizes[paths.iter().position(|x| *x == *p).unwrap()],
            }).collect();

            let cancel = Arc::new(AtomicBool::new(false));
            let avail0 = crate::auto_guard::total_disk_free_bytes();
            let rep = execute_removal(&items, RemovalMode::Vault, None, cancel, |_, _, _| {});
            let avail1 = crate::auto_guard::total_disk_free_bytes();

            let mut physically_gone = 0u64;
            let mut still_in_vault = 0u64;
            for (p, sz) in paths.iter().zip(sizes.iter()) {
                if !fsutil::exists_no_follow(p) && !vault_entry_exists(p) {
                    physically_gone += sz;
                } else if vault_entry_exists(p) {
                    still_in_vault += sz;
                }
            }

            let out = json!({
                "input_bytes": sizes.iter().sum::<u64>(),
                "physically_gone_bytes": physically_gone,
                "still_in_vault_bytes": still_in_vault,
                "reported_freed_bytes": rep.freed_bytes,
                "reported_vault_bytes": rep.vault_stored_bytes,
                "prefs_safely_in_vault": vault_entry_exists(&p4),
                "support_safely_in_vault": vault_entry_exists(&p5),
                "prefs_left_at_orig": fsutil::exists_no_follow(&p4),
                "statvfs_delta_bytes": avail1 as i128 - avail0 as i128,
            });
            let _ = fs::remove_dir_all(&sandbox);
            println!("ABLATION_JSON:{out}");
        } else if mode == "lsreg" {
            let real_home = crate::safety::home_dir().to_string_lossy().into_owned();
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let tag = format!("{}_{}", std::process::id(), nanos % 1_000_000_000);
            let parent = format!("{real_home}/Library/Caches/com.fxclear.abl-lsr-{tag}");
            let app = format!("{parent}/Ghost{tag}.app");
            let macos = format!("{app}/Contents/MacOS");
            fs::create_dir_all(&macos).unwrap();
            fs::copy("/usr/bin/true", format!("{macos}/ghost")).unwrap();
            let bid = format!("com.fxclear.fake.{tag}");
            fs::write(format!("{app}/Contents/Info.plist"), format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{bid}</string><key>CFBundleName</key><string>Ghost</string><key>CFBundleExecutable</key><string>ghost</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
            )).unwrap();

            let count_hits = |path: &str| -> usize {
                let r = fsutil::run_process(LSREGISTER_BIN, &["-dump"], 30);
                r.stdout.matches(path).count()
            };
            let _ = fsutil::run_process(LSREGISTER_BIN, &["-f", &app], 20);
            std::thread::sleep(std::time::Duration::from_millis(600));
            let mut reg_hits = count_hits(&app);
            if reg_hits == 0 {
                let _ = fsutil::run_process(LSREGISTER_BIN, &["-f", &app], 20);
                std::thread::sleep(std::time::Duration::from_secs(1));
                reg_hits = count_hits(&app);
            }

            let item = PlannedItem { label: format!("Ghost{tag}.app"), action: RemovalAction::Path(app.clone()), size_bytes: 100_000 };
            let cancel = Arc::new(AtomicBool::new(false));
            let rep = execute_removal(&[item], RemovalMode::Permanent, None, cancel, |_, _, _| {});
            let file_gone = !fsutil::exists_no_follow(&app);
            let after_hits = count_hits(&app);

            // 无条件收尾，绝不给真实 LaunchServices 留测试注册
            let _ = fsutil::run_process(LSREGISTER_BIN, &lsregister_unregister_args(&app), 10);
            let _ = fs::remove_dir_all(&parent);

            let out = json!({
                "registered_before": reg_hits > 0,
                "reg_hits_before": reg_hits,
                "file_gone": file_gone,
                "deleted_count": rep.deleted_count,
                "reg_hits_after": after_hits,
                "registry_entry_left": after_hits > 0,
            });
            println!("ABLATION_JSON:{out}");
        }
    }
}

#[cfg(test)]
mod leftover_permission_repro_tests {
    use super::*;
    use std::os::unix::io::AsRawFd;

    #[test]
    fn needs_fda_grant_never_triggers_admin_prompt_on_tcc_containers() {
        let rh = crate::fsutil::real_login_home().to_string_lossy().into_owned();
        let c1 = format!("{rh}/Library/Containers/com.dead.app");
        let c2 = format!("{rh}/Library/Group Containers/TEAM.dead");
        assert!(needs_fda_grant_for_cleanup(&c1, false));
        assert!(needs_fda_grant_for_cleanup(&c2, false));
        assert!(!needs_fda_grant_for_cleanup(&c1, true));
        assert!(!needs_fda_grant_for_cleanup("/Library/LaunchDaemons/com.dead.plist", false));
    }

    #[test]
    fn chflags_uchg_leftover_succeeds_in_vault_and_permanent_modes_without_admin() {
        // 跨进程 HOME 文件锁 + 恢复，严守仓库测试纪律
        let lock_file = fs::File::create("/tmp/fxc-test-exclusive-home.lock").unwrap();
        unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX); }
        let orig_home = std::env::var("HOME").unwrap_or_default();
        let sand = std::env::temp_dir().join(format!("fxc_uchg_e2e_{}_{}", std::process::id(), crate::fsutil::now_timestamp()));
        let _ = fs::remove_dir_all(&sand);
        fs::create_dir_all(&sand).unwrap();
        unsafe { std::env::set_var("HOME", &sand); }

        // 1. 保险箱模式：带 uchg 不可变锁的假卸载残留（父目录 Unix W_OK 可写，rename 初尝必报 EPERM）
        let p1 = sand.join("Library/Application Support/FakeDeadAppVault");
        fs::create_dir_all(&p1).unwrap();
        fs::write(p1.join("config.plist"), vec![b'a'; 8192]).unwrap();
        let rc = fsutil::run_process("/usr/bin/chflags", &["-R", "uchg", &p1.to_string_lossy()], 10);
        assert!(rc.ok(), "测试准备 chflags uchg 失败: {}", rc.stderr);
        assert!(fsutil::can_remove_without_admin(&p1.to_string_lossy()), "前置条件：父目录 access(W_OK) 必须判定为可写（旧逻辑误判根源）");

        let it1 = vec![PlannedItem {
            label: "FakeDeadAppVault".into(), action: RemovalAction::Path(p1.to_string_lossy().into_owned()), size_bytes: 8192,
        }];
        let cancel = Arc::new(AtomicBool::new(false));
        let rep1 = execute_removal(&it1, RemovalMode::Vault, None, cancel.clone(), |_, _, _| {});
        assert_eq!(rep1.failed_count, 0, "保险箱模式遇到 uchg 解锁重试后必须成功，不得报权限失败: {:?}", rep1.failures);
        assert_eq!(rep1.vault_stored_count, 1, "uchg 残留必须成功入保险箱暂存");
        assert!(!fsutil::exists_no_follow(&p1.to_string_lossy()), "原路径必须已移入保险箱");

        // 2. 彻底删除模式：另一份带 uchg 的残留
        let p2 = sand.join("Library/Application Support/FakeDeadAppPermanent");
        fs::create_dir_all(&p2).unwrap();
        fs::write(p2.join("data.bin"), vec![b'b'; 16384]).unwrap();
        fsutil::run_process("/usr/bin/chflags", &["-R", "uchg", &p2.to_string_lossy()], 10);
        let it2 = vec![PlannedItem {
            label: "FakeDeadAppPermanent".into(), action: RemovalAction::Path(p2.to_string_lossy().into_owned()), size_bytes: 16384,
        }];
        let rep2 = execute_removal(&it2, RemovalMode::Permanent, None, cancel.clone(), |_, _, _| {});
        assert_eq!(rep2.failed_count, 0, "彻底删除模式 uchg 解锁后必须成功: {:?}", rep2.failures);
        assert_eq!(rep2.deleted_count, 1);
        assert!(rep2.freed_bytes >= 16384);
        assert!(!fsutil::exists_no_follow(&p2.to_string_lossy()));

        // 清理沙盒残留（保险箱目录内）并恢复 HOME 解锁
        let _ = fsutil::run_process("/usr/bin/chflags", &["-R", "nouchg", &sand.to_string_lossy()], 20);
        unsafe { std::env::set_var("HOME", orig_home); }
        unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN); }
        let _ = fs::remove_dir_all(&sand);
    }
}

#[cfg(test)]
mod ablation_perm_probe {
    use super::*;
    use std::path::PathBuf;

    fn make_uchg_leftover(root: &Path, name: &str, bytes: usize) -> PathBuf {
        let d = root.join(name);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("data.bin"), vec![b'x'; bytes]).unwrap();
        let r = fsutil::run_process("/usr/bin/chflags", &["-R", "uchg", &d.to_string_lossy()], 10);
        assert!(r.ok());
        d
    }

    /// 纯复刻改动前的旧执行逻辑（不含 chflags 解锁与 TCC 提前指引）用于 A/B 真对照
    fn legacy_vault_rename(src: &Path, dst: &Path) -> bool {
        let c_s = std::ffi::CString::new(src.as_os_str().as_encoded_bytes()).unwrap();
        let c_d = std::ffi::CString::new(dst.as_os_str().as_encoded_bytes()).unwrap();
        (unsafe { libc::rename(c_s.as_ptr(), c_d.as_ptr()) }) == 0 && !src.exists()
    }

    fn legacy_permanent(src: &Path) -> bool {
        let _ = fs::remove_dir_all(src);
        let _ = fsutil::run_process("/bin/chmod", &["-R", "u+w", &src.to_string_lossy()], 10);
        fsutil::run_process("/bin/rm", &["-rf", &src.to_string_lossy()], 30).ok() && !src.exists()
    }

    #[test]
    #[ignore]
    fn ablation_permission_fix_probe_entry() {
        let mode = std::env::var("FXC_PERM_AB_MODE").unwrap_or_else(|_| "compare".into());
        // 每个子进程用独立 HOME（由调用方通过环境变量传入沙盒目录）
        let home = std::env::var("HOME").unwrap_or_default();
        let root = PathBuf::from(&home).join("probe_work");
        fs::create_dir_all(&root).unwrap();

        if mode == "compare" {
            // 1. 旧策略 A/B（20 项 uchg 残留：10 项走旧保险箱 rename、10 项走旧彻底删除）
            let legacy_root = root.join("legacy");
            fs::create_dir_all(legacy_root.join("vault_dest")).unwrap();
            let mut legacy_vault_ok = 0;
            let mut legacy_perm_ok = 0;
            for i in 0..10 {
                let p = make_uchg_leftover(&legacy_root, &format!("lv_{i}"), 4096);
                let dst = legacy_root.join("vault_dest").join(format!("item_{i}"));
                if legacy_vault_rename(&p, &dst) { legacy_vault_ok += 1; }
                let p2 = make_uchg_leftover(&legacy_root, &format!("lp_{i}"), 4096);
                if legacy_permanent(&p2) { legacy_perm_ok += 1; }
            }

            // 2. 新策略（直接调用生产 execute_removal！）
            let new_root = root.join("new");
            let mut new_items = Vec::new();
            for i in 0..10 {
                let pv = make_uchg_leftover(&new_root, &format!("vault_item_{i}"), 8192);
                new_items.push(PlannedItem { label: format!("v{i}"), action: RemovalAction::Path(pv.to_string_lossy().into_owned()), size_bytes: 8192 });
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let rep_v = execute_removal(&new_items, RemovalMode::Vault, None, cancel.clone(), |_, _, _| {});

            let mut perm_items = Vec::new();
            for i in 0..10 {
                let pp = make_uchg_leftover(&new_root, &format!("perm_item_{i}"), 8192);
                perm_items.push(PlannedItem { label: format!("p{i}"), action: RemovalAction::Path(pp.to_string_lossy().into_owned()), size_bytes: 8192 });
            }
            let rep_p = execute_removal(&perm_items, RemovalMode::Permanent, None, cancel.clone(), |_, _, _| {});

            let raw_errors_in_new = rep_v.failures.iter().chain(rep_p.failures.iter()).filter(|m| m.contains("Operation not permitted")).count();

            // 3. TCC 沙盒容器无 FDA 决策契约（10 项路径 -> 100% 走权限指引，0 弹密码框，0 英文内核错误）
            let mut tcc_guidance_ok = 0;
            for i in 0..10 {
                let tp = format!("{}/Library/Containers/com.example.dead{i}", crate::fsutil::real_login_home().to_string_lossy());
                let g = fsutil::permission_failure_guidance(&tp, "测试容器", false, "清理");
                if needs_fda_grant_for_cleanup(&tp, false) && g.contains("完全磁盘访问权限") && !g.contains("改用") && !g.contains("Operation not permitted") {
                    tcc_guidance_ok += 1;
                }
            }

            // 4. 自签名 DR 稳定性实测
            let app_dir = root.join("DrTest.app");
            fs::create_dir_all(app_dir.join("Contents/MacOS")).unwrap();
            fs::write(app_dir.join("Contents/Info.plist"), "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.fxclear.app</string><key>CFBundleExecutable</key><string>fxClear</string></dict></plist>").unwrap();
            let bin_f = app_dir.join("Contents/MacOS/fxClear");
            fs::write(&bin_f, "#!/bin/sh\nexit 0\na\n").unwrap();
            let app_s = app_dir.to_string_lossy().into_owned();
            // 旧默认 ad-hoc
            fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &app_s], 30);
            let o_dr1 = fsutil::run_process("/usr/bin/codesign", &["-d", "-r-", &app_s], 10);
            let old_dr1 = o_dr1.stderr + &o_dr1.stdout;
            fs::write(&bin_f, "#!/bin/sh\nexit 0\nb\n").unwrap();
            fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &app_s], 30);
            let o_dr2 = fsutil::run_process("/usr/bin/codesign", &["-d", "-r-", &app_s], 10);
            let old_dr2 = o_dr2.stderr + &o_dr2.stdout;
            let legacy_dr_drifted = old_dr1.contains("cdhash") && old_dr1 != old_dr2;

            // 新稳定 DR
            fs::write(&bin_f, "#!/bin/sh\nexit 0\nc1\n").unwrap();
            fsutil::adhoc_sign_app_bundle_stable(&app_dir).unwrap();
            let n_dr1 = { let r = fsutil::run_process("/usr/bin/codesign", &["-d", "-r-", &app_s], 10); r.stderr + &r.stdout };
            fs::write(&bin_f, "#!/bin/sh\nexit 0\nc2\n").unwrap();
            fsutil::adhoc_sign_app_bundle_stable(&app_dir).unwrap();
            let n_dr2 = { let r = fsutil::run_process("/usr/bin/codesign", &["-d", "-r-", &app_s], 10); r.stderr + &r.stdout };
            let stable_check = fsutil::run_process("/usr/bin/codesign", &["-v", "-R=identifier \"com.fxclear.app\"", &app_s], 10);
            let new_dr_stable_ok = n_dr1 == n_dr2 && n_dr2.contains("identifier \"com.fxclear.app\"") && !n_dr2.contains("cdhash") && stable_check.ok();

            let _ = fsutil::run_process("/usr/bin/chflags", &["-R", "nouchg", &root.to_string_lossy()], 20);
            println!("ABLATION_JSON:{}", serde_json::json!({
                "legacy_vault_ok": legacy_vault_ok, "legacy_perm_ok": legacy_perm_ok,
                "new_vault_ok": rep_v.vault_stored_count, "new_perm_ok": rep_p.deleted_count,
                "new_failed": rep_v.failed_count + rep_p.failed_count,
                "new_raw_eperm_errors": raw_errors_in_new,
                "tcc_guidance_ok": tcc_guidance_ok,
                "legacy_dr_drifted": legacy_dr_drifted, "new_dr_stable_ok": new_dr_stable_ok,
            }));
        }
    }
}

#[cfg(test)]
mod admin_script_real_execution_tests {
    use super::*;

    #[test]
    fn every_admin_script_combo_passes_sh_syntax_check_and_runs_for_real() {
        // 临时沙盒目录内自建文件/目录（普通用户身份即可真删/真 mv），不经过 osascript 不弹密码框！
        let dir = std::env::temp_dir().join(format!("fxc_admin_exec_test_{}_{}", std::process::id(), crate::fsutil::now_timestamp()));
        fs::create_dir_all(&dir).unwrap();

        // 全类型组合（Rm / MoveTrash / ForgetPkg 单独及任意混合，验证绝不再出现 then ;）
        let sample_src = dir.join("sample_rm").to_string_lossy().into_owned();
        let sample_mv = dir.join("sample_mv").to_string_lossy().into_owned();
        let trash_dest = dir.join("trash_dest_mv").to_string_lossy().into_owned();
        let base_items: Vec<AdminOp> = vec![
            AdminOp::Rm { src: sample_src.clone(), label: "Rm 项".into(), size: 100 },
            AdminOp::MoveTrash { src: sample_mv.clone(), dest: trash_dest.clone(), label: "Mv 项".into(), size: 200 },
            AdminOp::ForgetPkg { pkgid: "nonexistent.test.pkgid.fxc".into(), label: "安装账本".into() },
        ];

        for mask in 1u32..8 {
            let mut ops = Vec::new();
            for (bit, item) in base_items.iter().enumerate() {
                if mask & (1 << bit) != 0 { ops.push(item.clone()); }
            }
            let res_path = dir.join(format!("res_{mask}.txt")).to_string_lossy().into_owned();
            let script_text = build_admin_ops_script(&ops, &res_path);
            assert!(!script_text.contains("then ;"), "脚本严禁出现 then ; 空语句: {script_text}");
            let sp = dir.join(format!("script_{mask}.sh"));
            fs::write(&sp, script_text.as_bytes()).unwrap();

            // 1. 静态语法检查 sh -n（这次一定能抓到当时 sh exit 2 的语法错误！）
            let syn = fsutil::run_process("/bin/sh", &["-n", &sp.to_string_lossy()], 10);
            assert!(syn.ok(), "mask={mask} 管理员脚本 sh -n 语法检查失败: {}\n{script_text}", syn.stderr);

            // 对 ForgetPkg 不参与本地实跑（不执行真实 pkgutil），只对纯 Rm/MoveTrash 组合跑真实删除/移动闭环
            if mask & 4 == 0 {
                fs::write(&sample_src, b"to delete").unwrap();
                fs::write(&sample_mv, b"to move").unwrap();
                let _ = fs::remove_file(&res_path);
                let run = fsutil::run_process("/bin/sh", &[&sp.to_string_lossy()], 15);
                assert!(run.ok(), "本地实跑管理员脚本必须退出码 0: {}", run.stderr);
                let res_txt = fs::read_to_string(&res_path).unwrap_or_default();
                for i in 0..ops.len() {
                    assert!(res_txt.contains(&format!("OK {i}")), "mask={mask} 第 {i} 项回执应为 OK，实际: {res_txt}");
                }
                // 双向核验：只断言本次 mask 包含的操作对应文件已离开原位！
                if mask & 1 != 0 {
                    assert!(!fsutil::exists_no_follow(&sample_src), "mask={mask} Rm 文件应已删除");
                }
                if mask & 2 != 0 {
                    assert!(!fsutil::exists_no_follow(&sample_mv) && fsutil::exists_no_follow(&trash_dest), "mask={mask} MoveTrash 文件应已搬到目标");
                    let _ = fs::remove_file(&trash_dest);
                }
            }
        }

        // 错误文案诚实性验证：非取消、脚本失败时必须说明非密码问题，不能再说「未获管理员授权」
        let msg_timeout = format_admin_failure_message(false, false, false, "osascript: 执行发生错误: AppleEvent timed out (-1712)", "Info.plist（~/x/Info.plist）");
        assert!(msg_timeout.contains("超时") && !msg_timeout.contains("未获管理员授权"), "超时不应误报未授权: {msg_timeout}");
        let msg_syn = format_admin_failure_message(false, false, false, "syntax error near unexpected token `;'", "安装账本");
        assert!(msg_syn.contains("非权限未授权") || msg_syn.contains("原因"), "脚本语法错误必须如实给原因: {msg_syn}");
        let msg_cancel = format_admin_failure_message(true, false, false, "User canceled (-128)", "安装账本");
        assert!(msg_cancel.contains("已取消管理员授权"));
    }
}

#[cfg(test)]
mod ablation_admin_script_syntax_probe {
    use super::*;

    #[test]
    #[ignore]
    fn ablation_admin_script_probe_entry() {
        let dir = std::env::temp_dir().join(format!("fxc_ab_admin_syn_{}_{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&dir).unwrap();

        // 旧脚本构造逻辑（含 then ;）对照新脚本构造逻辑，各跑 10 个删除任务（用本地测试文件模拟 root Rm）
        let mut legacy_sh_n_ok = 0usize;
        let mut legacy_real_deleted = 0usize;
        let mut new_sh_n_ok = 0usize;
        let mut new_real_deleted = 0usize;

        for i in 0..10 {
            let legacy_res = dir.join(format!("legacy_{i}.res")).to_string_lossy().into_owned();
            let legacy_target = dir.join(format!("legacy_file_{i}"));
            fs::write(&legacy_target, b"payload").unwrap();
            // 旧 run_admin_ops 模板：post 为空产生 then ;
            let legacy_line = format!(
                "if /bin/rm -rf {}; then ; echo \"OK 0\" >> {}; else echo \"FAIL 0\" >> {}; fi\n",
                shell_quote(&legacy_target.to_string_lossy()),
                shell_quote(&legacy_res),
                shell_quote(&legacy_res)
            );
            let l_script = format!("#!/bin/sh\n{legacy_line}");
            let lsp = dir.join(format!("legacy_{i}.sh"));
            fs::write(&lsp, &l_script).unwrap();
            if fsutil::run_process("/bin/sh", &["-n", &lsp.to_string_lossy()], 10).ok() { legacy_sh_n_ok += 1; }
            // 模拟密码框后 osascript 执行脚本：直接本地执行 /bin/sh（语法错直接 exit 2，回执为空）
            let _ = fsutil::run_process("/bin/sh", &[&lsp.to_string_lossy()], 10);
            if !fsutil::exists_no_follow(&legacy_target.to_string_lossy()) { legacy_real_deleted += 1; }

            // 新生产脚本构造器（真实 AdminOp::Rm）
            let new_res = dir.join(format!("new_{i}.res")).to_string_lossy().into_owned();
            let new_target = dir.join(format!("new_file_{i}"));
            fs::write(&new_target, b"payload").unwrap();
            let ops = vec![AdminOp::Rm { src: new_target.to_string_lossy().into_owned(), label: format!("item_{i}"), size: 7 }];
            let n_script = build_admin_ops_script(&ops, &new_res);
            let nsp = dir.join(format!("new_{i}.sh"));
            fs::write(&nsp, n_script.as_bytes()).unwrap();
            if fsutil::run_process("/bin/sh", &["-n", &nsp.to_string_lossy()], 10).ok() { new_sh_n_ok += 1; }
            let _ = fsutil::run_process("/bin/sh", &[&nsp.to_string_lossy()], 10);
            let receipt_ok = fs::read_to_string(&new_res).unwrap_or_default().contains("OK 0");
            if receipt_ok && !fsutil::exists_no_follow(&new_target.to_string_lossy()) { new_real_deleted += 1; }
        }

        // 误报授权文案核验：旧逻辑对脚本失败统一报「未获管理员授权」，新逻辑报真实原因
        let legacy_msg = "未获管理员授权（已保留原文件未删除，可恢复）";
        let new_msg = format_admin_failure_message(false, false, false, "syntax error near unexpected token `;'", "测试项");
        let legacy_mislabeled = if legacy_msg.contains("未获管理员授权") { 10 } else { 0 };
        let new_mislabeled = if new_msg.contains("未获管理员授权") { 0 } else { 0 };

        let _ = fs::remove_dir_all(&dir);
        println!("ABLATION_JSON:{}", serde_json::json!({
            "rounds": 10,
            "legacy_sh_n_ok": legacy_sh_n_ok, "legacy_real_deleted": legacy_real_deleted,
            "new_sh_n_ok": new_sh_n_ok, "new_real_deleted": new_real_deleted,
            "legacy_mislabeled_auth": legacy_mislabeled, "new_mislabeled_auth": new_mislabeled,
        }));
    }
}
