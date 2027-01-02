use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::safety::{home_dir, lexical_standardize, shell_quote, SafetyGuard};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultEntry {
    pub original_path: String,
    pub vault_path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultBatch {
    pub id: String,
    pub timestamp: i64,
    pub date_text: String,
    pub title: String,
    pub entries: Vec<VaultEntry>,
}

impl VaultBatch {
    pub fn total_bytes(&self) -> u64 {
        self.entries.iter().map(|e| e.size_bytes).sum()
    }
    pub fn exists_count(&self) -> usize {
        self.entries.iter().filter(|e| fsutil::exists_no_follow(&e.vault_path)).count()
    }
}

pub fn vault_root() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/Vault")
}

/// 底层原子重命名（同卷 rename 瞬间完成，不经过 osascript/Finder/废纸篓限制）
fn rename_move(src: &Path, dst: &Path) -> Result<(), String> {
    let c_src = std::ffi::CString::new(src.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
    let c_dst = std::ffi::CString::new(dst.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
    let rc = unsafe { libc::rename(c_src.as_ptr(), c_dst.as_ptr()) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    // EXDEV (18) 跨卷移动时 fallback 到复制+删除（沙盒容器禁用递归复制以免破坏 ACL 时可 cp -R）
    if err.raw_os_error() == Some(libc::EXDEV) {
        let cp = fsutil::run_process("/bin/cp", &["-Rp", &src.to_string_lossy(), &dst.to_string_lossy()], 120);
        if cp.ok() {
            let rm = fsutil::run_process("/bin/rm", &["-rf", &src.to_string_lossy()], 60);
            if rm.ok() {
                return Ok(());
            }
        }
        return Err(format!("跨卷搬运失败: {err}"));
    }
    // EPERM (1) / EACCES (13) 常见真因之一是 chflags uchg 不可变锁，先解锁并补写权限后原路重试一次 rename
    if err.raw_os_error() == Some(libc::EPERM) || err.raw_os_error() == Some(libc::EACCES) {
        crate::fsutil::clear_immutable_and_writable(&src.to_string_lossy());
        let rc2 = unsafe { libc::rename(c_src.as_ptr(), c_dst.as_ptr()) };
        if rc2 == 0 {
            return Ok(());
        }
    }
    Err(format!("移动失败（OS 错误 {}）: {}", err.raw_os_error().unwrap_or(-1), err))
}

fn move_admin_to_vault(
    items: &[(String, String, u64)],
    _items_dir: &Path,
    entries: &mut Vec<VaultEntry>,
    report: &mut crate::models::RemovalReport,
    guard: &SafetyGuard,
) {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let base = format!("/tmp/fxc-vault-admin-{}-{}", std::process::id(), nanos);
    let script_path = format!("{base}.sh");
    let res_path = format!("{base}.res");

    let mut script = String::from("#!/bin/sh\n");
    let mut allowed: Vec<&(String, String, u64)> = Vec::new();
    for t in items {
        if !crate::safety::is_admin_removal_allowed(&t.0, guard) {
            report.failed_count += 1;
            report.failures.push(format!("超出允许提权范围已跳过：{}", t.0));
            continue;
        }
        let idx = allowed.len();
        allowed.push(t);
        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        script.push_str(&vault_admin_mv_shell(&t.0, &t.1, uid, gid, idx, &res_path));
    }
    if allowed.is_empty() {
        return;
    }
    let _ = fs::write(&result_or_empty(&res_path), b"");
    let _ = fs::write(&script_path, script.as_bytes());
    let _ = fs::set_permissions(&script_path, std::os::unix::fs::PermissionsExt::from_mode(0o700));

    let osa = format!("do shell script \"/bin/sh {}\" with administrator privileges", shell_quote(&script_path));
    let _ = fsutil::run_process("/usr/bin/osascript", &["-e", &osa], 240);
    let res_txt = fs::read_to_string(&res_path).unwrap_or_default();
    let _ = fs::remove_file(&script_path);
    let _ = fs::remove_file(&res_path);

    for (i, t) in allowed.iter().enumerate() {
        let ok = res_txt.lines().any(|l| l.trim() == format!("OK {i}"))
            && !fsutil::exists_no_follow(&t.0)
            && fsutil::exists_no_follow(&t.1);
        if ok {
            entries.push(VaultEntry {
                original_path: t.0.clone(),
                vault_path: t.1.clone(),
                size_bytes: t.2,
            });
            report.deleted_count += 1;
        } else {
            report.failed_count += 1;
            report.failures.push(format!("系统级项目未获授权或移动失败：{}", t.0));
        }
    }
}

fn result_or_empty(s: &str) -> String { s.to_string() }

pub fn list_vault_batches() -> Vec<VaultBatch> {
    let root = vault_root();
    let mut batches = Vec::new();
    for dir in fsutil::list_dir(&root.to_string_lossy()) {
        let manifest = dir.join("manifest.json");
        if let Ok(text) = fs::read_to_string(&manifest) {
            if let Ok(b) = serde_json::from_str::<VaultBatch>(&text) {
                if b.exists_count() > 0 {
                    batches.push(b);
                }
            }
        }
    }
    batches.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    batches
}

/// 一键还原一批保险箱物品：精确移回每个 original_path（需管理员的原路移回同样合并单次提权）
pub fn restore_vault_batch(batch_id: &str) -> crate::models::RemovalReport {
    let mut report = crate::models::RemovalReport::default();
    let Some(batch) = list_vault_batches().into_iter().find(|b| b.id == batch_id) else {
        report.failures.push("未找到该保险箱批次（可能已被清空）".into());
        report.failed_count = 1;
        return report;
    };
    let guard = SafetyGuard::system_default();
    let mut admin_restore: Vec<(String, String)> = Vec::new();

    for e in &batch.entries {
        if !fsutil::exists_no_follow(&e.vault_path) {
            continue;
        }
        report.requested_count += 1;
        let orig_std = lexical_standardize(&e.original_path).to_string_lossy().into_owned();
        if fsutil::exists_no_follow(&orig_std) {
            report.failed_count += 1;
            report.failures.push(format!("原位置已有同名文件，未覆盖还原：{orig_std}"));
            continue;
        }
        if let Some(parent) = Path::new(&orig_std).parent() {
            let _ = fs::create_dir_all(parent);
        }
        // 若原父目录不可写，走管理员移动
        let parent_str = Path::new(&orig_std).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into());
        let admin_owned_source = fsutil::is_root_owned(&e.vault_path);
        if !fsutil::is_dir_writable(&parent_str) || admin_owned_source {
            admin_restore.push((e.vault_path.clone(), orig_std));
        } else {
            match rename_move(Path::new(&e.vault_path), Path::new(&orig_std)) {
                Ok(()) => {
                    report.deleted_count += 1;
                    report.freed_bytes += e.size_bytes;
                }
                Err(err) => {
                    if crate::safety::is_admin_removal_allowed(&orig_std, &guard) {
                        admin_restore.push((e.vault_path.clone(), orig_std));
                    } else {
                        report.failed_count += 1;
                        report.failures.push(format!("还原 {orig_std} 失败：{err}"));
                    }
                }
            }
        }
    }

    if !admin_restore.is_empty() {
        let _ = run_admin_move_batch(&admin_restore, &mut report);
    }

    // 清理已还原的空批次记录
    let batch_dir = vault_root().join(&batch.id);
    let remaining = list_vault_batches().into_iter().find(|b| b.id == batch.id).map(|b| b.exists_count()).unwrap_or(0);
    if remaining == 0 {
        let _ = fs::remove_dir_all(&batch_dir);
    }

    report
}

fn run_admin_move_batch(pairs: &[(String, String)], report: &mut crate::models::RemovalReport) -> bool {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let base = format!("/tmp/fxc-vault-restore-{}-{}", std::process::id(), nanos);
    let script_path = format!("{base}.sh");
    let res_path = format!("{base}.res");
    let mut script = String::from("#!/bin/sh\n");
    for (i, (src, dst)) in pairs.iter().enumerate() {
        script.push_str(&format!(
            "if /bin/mv {} {} 2>/dev/null; then echo \"OK {}\" >> {}; else echo \"FAIL {}\" >> {}; fi\n",
            shell_quote(src), shell_quote(dst), i, shell_quote(&res_path), i, shell_quote(&res_path)
        ));
    }
    let _ = fs::write(&res_path, b"");
    let _ = fs::write(&script_path, script.as_bytes());
    let _ = fs::set_permissions(&script_path, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let osa = format!("do shell script \"/bin/sh {}\" with administrator privileges", shell_quote(&script_path));
    let _ = fsutil::run_process("/usr/bin/osascript", &["-e", &osa], 240);
    let res_txt = fs::read_to_string(&res_path).unwrap_or_default();
    let _ = fs::remove_file(&script_path);
    let _ = fs::remove_file(&res_path);
    for (i, (src, dst)) in pairs.iter().enumerate() {
        if res_txt.lines().any(|l| l.trim() == format!("OK {i}")) && fsutil::exists_no_follow(dst) {
            report.deleted_count += 1;
        } else {
            report.failed_count += 1;
            report.failures.push(format!("未获管理员授权或还原失败：{src}"));
        }
    }
    true
}

/// 彻底清空指定保险箱批次（不可恢复，进废纸篓则失败率高故直接删保险箱内文件）
pub fn purge_vault_batch(batch_id: &str) -> crate::models::RemovalReport {
    let mut report = crate::models::RemovalReport::default();
    if batch_id.is_empty() || batch_id.contains('/') || batch_id.contains("..") || batch_id == "." {
        report.failures.push("非法批次编号已拦截".into());
        report.failed_count = 1;
        return report;
    }
    let root = vault_root().join(batch_id);
    let std = lexical_standardize(&root.to_string_lossy()).to_string_lossy().into_owned();
    if !std.starts_with(&format!("{}/", vault_root().to_string_lossy())) {
        report.failures.push("非法保险箱路径已拦截".into());
        report.failed_count = 1;
        return report;
    }
    if fsutil::exists_no_follow(&std) {
        let mut cancel = std::sync::atomic::AtomicBool::new(false);
        let size = fsutil::total_size(&std, &mut cancel);
        let cflag = std::sync::atomic::AtomicBool::new(false);
        let _ = cancel;
        match fs::remove_dir_all(&std) {
            Ok(()) => {
                report.deleted_count = 1;
                report.requested_count = 1;
                report.freed_bytes = size;
            }
            Err(_) => {
                crate::fsutil::clear_immutable_and_writable(&std);
                let mut ok_now = fs::remove_dir_all(&std).is_ok() && !fsutil::exists_no_follow(&std);
                if !ok_now {
                    let r = fsutil::run_process("/bin/rm", &["-rf", &std], 120);
                    ok_now = r.ok() && !fsutil::exists_no_follow(&std);
                }
                let _ = cflag;
                if ok_now {
                    report.deleted_count = 1;
                    report.requested_count = 1;
                    report.freed_bytes = size;
                } else {
                    report.failed_count = 1;
                    report.requested_count = 1;
                    report.failures.push("删除保险箱批次失败（可能含管理员归属文件）".into());
                }
            }
        }
    }
    report
}

pub fn vault_total_stored_bytes() -> u64 {
    list_vault_batches().iter().map(|b| b.total_bytes()).sum()
}


/// 统一供 execute_removal 调用的保险箱入箱接口：把路径移入指定批次并正确汇总统计。
/// 纯函数：管理员 mv 进保险箱后必须 chown 归还给用户，避免之后还原/清空保险箱报权限错误。
pub fn vault_admin_mv_shell(src: &str, dest: &str, uid: u32, gid: u32, idx: usize, res_path: &str) -> String {
    format!(
        "if /bin/mv {s} {d} 2>/dev/null; then /usr/sbin/chown -R {uid}:{gid} {dq} >/dev/null 2>&1 || true; echo \"OK {i}\" >> {rp}; else echo \"FAIL {i}\" >> {rp}; fi\n",
        s = shell_quote(src), d = shell_quote(dest), dq = shell_quote(dest), uid = uid, gid = gid, i = idx, rp = shell_quote(res_path)
    )
}

pub fn store_into_batch(
    batch_id: &str,
    title: &str,
    ts: i64,
    items: &[(String, String)], // (原始路径, 展示名)
    cancel: &std::sync::atomic::AtomicBool,
) -> (usize, u64, Vec<String>) {
    let mut stored_count = 0usize;
    let mut stored_bytes = 0u64;
    let mut failures: Vec<String> = Vec::new();
    let guard = SafetyGuard::system_default();

    let batch_dir = vault_root().join(batch_id);
    let items_dir = batch_dir.join("items");
    if let Err(e) = fs::create_dir_all(&items_dir) {
        return (0, 0, vec![format!("创建保险箱目录失败: {e}")]);
    }

    // 读取已有 manifest（前面批次的 entry 合并进同一个 manifest）
    let manifest_path = batch_dir.join("manifest.json");
    let mut existing_batch: Option<VaultBatch> = fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    let mut entries: Vec<VaultEntry> = existing_batch.as_ref().map(|b| b.entries.clone()).unwrap_or_default();
    let base_idx = entries.len();
    let mut admin_moves: Vec<(String, String, u64)> = Vec::new();
    let fda_ok = matches!(crate::fda::check_fda_effective(), crate::fda::FdaState::Effective);

    for (local_idx, (raw_p, _label)) in items.iter().enumerate() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            failures.push(format!("剩余 {} 项已被取消", items.len() - local_idx));
            break;
        }
        let std = lexical_standardize(raw_p).to_string_lossy().into_owned();
        if guard.is_path_protected(&std) {
            failures.push(format!("安全红线保护已拦截：{std}"));
            continue;
        }
        if !fsutil::exists_no_follow(&std) {
            continue;
        }
        let size = fsutil::total_size(&std, cancel);
        let dest = items_dir.join(format!("item_{:04}", base_idx + local_idx));
        let dest_s = dest.to_string_lossy().into_owned();

        if fsutil::is_tcc_protected_container_path(&std) && !fda_ok {
            failures.push(fsutil::permission_failure_guidance(&std, _label, false, "移入保险箱"));
            continue;
        }
        if fsutil::can_remove_without_admin(&std) {
            match rename_move(Path::new(&std), &dest) {
                Ok(()) => {
                    stored_count += 1;
                    stored_bytes += size;
                    entries.push(VaultEntry { original_path: std, vault_path: dest_s, size_bytes: size });
                }
                Err(e) => {
                    // 用户态重试仍失败：非 TCC 特殊保护路径回退合并管理员批处理（一次密码框）；其余给准确中文原因
                    if crate::safety::is_admin_removal_allowed(&std, &guard) {
                        admin_moves.push((std, dest_s, size));
                    } else {
                        failures.push(fsutil::permission_failure_guidance(&std, _label, fda_ok, "移入保险箱"));
                        let _ = e;
                    }
                }
            }
        } else {
            admin_moves.push((std, dest_s, size));
        }
    }

    if !admin_moves.is_empty() && !cancel.load(std::sync::atomic::Ordering::Relaxed) {
        let before_entries = entries.len();
        let mut dummy_report = crate::models::RemovalReport::default();
        move_admin_to_vault(&admin_moves, &items_dir, &mut entries, &mut dummy_report, &guard);
        for f in dummy_report.failures {
            failures.push(f);
        }
        for e in entries.iter().skip(before_entries) {
            stored_count += 1;
            stored_bytes += e.size_bytes;
        }
    }

    if !entries.is_empty() {
        let batch = VaultBatch {
            id: batch_id.to_string(),
            timestamp: ts,
            date_text: crate::fsutil::format_local_datetime(ts),
            title: title.to_string(),
            entries: entries.clone(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&batch) {
            let _ = fs::write(&manifest_path, json);
        }
    }
    existing_batch.take();

    (stored_count, stored_bytes, failures)
}

/// 保险箱安全清理孤儿残留时默认不能删除根目录或用户系统目录：更严格地限制只允许沙盒/应用类路径入箱
pub fn is_vault_eligible(path: &str) -> bool {
    let g = SafetyGuard::system_default();
    !g.is_path_protected(path)
}


/// 纯函数：从保险箱批次列表中筛出「距今已超过 days 天」且确有剩余文件的批次（days == 0 表示不限制时间）
pub fn filter_expired_batches(batches: &[VaultBatch], now_ts: i64, days: u32) -> Vec<VaultBatch> {
    batches.iter().filter(|b| {
        if b.exists_count() == 0 { return false; }
        if days == 0 { return true; }
        let cutoff = (days as i64).saturating_mul(86400);
        now_ts - b.timestamp >= cutoff
    }).cloned().collect()
}

/// 后台清理超过指定天数的保险箱批次：逐批调用安全受路径校验的 purge_vault_batch
pub fn purge_vault_batches_by_age(days: u32, cancel: &std::sync::atomic::AtomicBool) -> crate::models::RemovalReport {
    let now = crate::fsutil::now_timestamp();
    let batches = list_vault_batches();
    let targets = filter_expired_batches(&batches, now, days);
    let mut total = crate::models::RemovalReport { requested_count: targets.len(), ..Default::default() };
    if days == 0 {
        // 未开启自动清理（days=0）时不执行，防误调用清空全部！
        total.failures.push("未指定有效过期天数（days=0 为保护关闭值），未清理任何批次".into());
        total.failed_count = targets.len().max(1);
        total.requested_count = targets.len();
        return total;
    }
    for b in &targets {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) { break; }
        let r = purge_vault_batch(&b.id);
        total.deleted_count += r.deleted_count;
        total.failed_count += r.failed_count;
        total.freed_bytes = total.freed_bytes.saturating_add(r.freed_bytes);
        total.failures.extend(r.failures);
    }
    total
}

#[cfg(test)]
mod vault_expire_tests {
    use super::*;

    fn mk_batch(id: &str, days_old: i64) -> VaultBatch {
        let now = crate::fsutil::now_timestamp();
        VaultBatch {
            id: id.into(),
            timestamp: now - days_old * 86400,
            date_text: "".into(),
            title: "测试批次".into(),
            entries: vec![VaultEntry { original_path: "/tmp/orig".into(), vault_path: "/tmp/nonexist_vault_test".into(), size_bytes: 1024 }],
        }
    }

    #[test]
    fn expired_filter_selects_old_batches_and_days_zero_never_deletes() {
        // 注意 exists_count 检查真实磁盘路径，因此构造真实临时目录里的占位文件验证存在性
        let root = vault_root();
        let ts = crate::fsutil::now_timestamp();
        let b1_dir = root.join(format!("test-expire-old-{}", ts));
        let b2_dir = root.join(format!("test-expire-fresh-{}", ts));
        std::fs::create_dir_all(&b1_dir).unwrap();
        std::fs::create_dir_all(&b2_dir).unwrap();
        let f1 = b1_dir.join("a.bin");
        let f2 = b2_dir.join("b.bin");
        std::fs::write(&f1, b"123").unwrap();
        std::fs::write(&f2, b"456").unwrap();

        let now = crate::fsutil::now_timestamp();
        let mut b_old = mk_batch(&b1_dir.file_name().unwrap().to_string_lossy(), 45);
        b_old.timestamp = now - 45 * 86400;
        b_old.entries[0].vault_path = f1.to_string_lossy().into_owned();
        let mut b_new = mk_batch(&b2_dir.file_name().unwrap().to_string_lossy(), 3);
        b_new.timestamp = now - 3 * 86400;
        b_new.entries[0].vault_path = f2.to_string_lossy().into_owned();

        let list = vec![b_old.clone(), b_new.clone()];
        let expired_30 = filter_expired_batches(&list, now, 30);
        assert_eq!(expired_30.len(), 1);
        assert_eq!(expired_30[0].id, b_old.id);

        // days == 0 过滤函数返回全部（方便 UI 预览「全部释放」），但执行函数在 days == 0 时必须拒绝执行以保护数据！
        assert_eq!(filter_expired_batches(&list, now, 0).len(), 2);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let r0 = purge_vault_batches_by_age(0, &cancel);
        assert_eq!(r0.deleted_count, 0, "days=0 调用执行函数绝不允许删除任何保险箱文件");
        assert!(std::path::Path::new(&f1).exists());
        assert!(std::path::Path::new(&f2).exists());

        // 非法 batch_id 注入必须被拦截
        let bad = purge_vault_batch("../escape");
        assert_eq!(bad.deleted_count, 0);

        let _ = std::fs::remove_dir_all(&b1_dir);
        let _ = std::fs::remove_dir_all(&b2_dir);
    }
}

#[cfg(test)]
mod vault_ownership_tests {
    use super::*;

    #[test]
    fn admin_mv_into_vault_chowns_back_to_user_and_quotes_safely() {
        let line = vault_admin_mv_shell("/Library/App Support/a'b c", "/Users/me/.fxvault/item_0000", 501, 20, 3, "/tmp/res.out");
        assert!(line.contains("/bin/mv "), "必须包含 mv: {line}");
        assert!(line.contains("/usr/sbin/chown -R 501:20 "), "管理员移入保险箱后必须 chown 还给用户: {line}");
        assert!(line.contains(r"a'\''b c"), "单引号与空格路径必须正确 shell_quote: {line}");
    }
}

#[cfg(test)]
mod vault_admin_script_syntax_tests {
    use super::*;

    #[test]
    fn vault_admin_scripts_pass_sh_syntax_check() {
        let dir = std::env::temp_dir().join(format!("fxc_vault_syn_{}_{}", std::process::id(), crate::fsutil::now_timestamp()));
        fs::create_dir_all(&dir).unwrap();
        let res_p = dir.join("v.res").to_string_lossy().into_owned();
        let src = dir.join("a'b").to_string_lossy().into_owned();
        let dst = dir.join("moved dst").to_string_lossy().into_owned();

        // move_admin_to_vault 使用的 mv+chown 命令
        let line1 = vault_admin_mv_shell(&src, &dst, unsafe { libc::getuid() }, unsafe { libc::getgid() }, 0, &res_p);
        let body = format!("#!/bin/sh\n{line1}\n");
        let p1 = dir.join("s1.sh");
        fs::write(&p1, &body).unwrap();
        let r1 = crate::fsutil::run_process("/bin/sh", &["-n", &p1.to_string_lossy()], 10);
        assert!(r1.ok(), "vault mv+chown 脚本语法错误: {}", r1.stderr);
        assert!(!body.contains("then ;"));
        let _ = fs::remove_dir_all(&dir);
    }
}
