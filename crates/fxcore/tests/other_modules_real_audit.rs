//! 其他核心功能横向真实沙盒实测（不碰真实用户文件、不弹密码框、不改真实 Dock/TCC）
//! 覆盖：开发缓存清理、重复文件去重、应用卸载清理主干、保险箱全周期（含 uchg 权限项）、真实进程结束信号。

use std::fs;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fxcore::models::{RemovalAction, RemovalMode};

struct HomeGuard {
    orig: String,
    dir: PathBuf,
    lock_file: fs::File,
}

impl HomeGuard {
    fn new(tag: &str) -> Self {
        let lock_file = fs::File::create("/tmp/fxc-test-exclusive-home.lock").unwrap();
        unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX); }
        let orig = std::env::var("HOME").unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("fxc_other_audit_{}_{}_{}", tag, std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&dir).unwrap();
        unsafe { std::env::set_var("HOME", &dir); }
        Self { orig, dir, lock_file }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        unsafe { std::env::set_var("HOME", &self.orig); }
        let _ = fsutil_chflags_clean(&self.dir);
        let _ = fs::remove_dir_all(&self.dir);
        unsafe { libc::flock(self.lock_file.as_raw_fd(), libc::LOCK_UN); }
    }
}

fn fsutil_chflags_clean(p: &Path) -> std::io::Result<()> {
    let _ = std::process::Command::new("/usr/bin/chflags").arg("-R").arg("nouchg").arg(p).output();
    Ok(())
}

#[test]
fn audit_other_core_features_end_to_end_in_sandbox() {
    let hg = HomeGuard::new("all");
    let home = hg.dir.clone();
    let cancel = Arc::new(AtomicBool::new(false));

    // 1. 开发清理：npm 缓存被清理，但 .npmrc 用户配置与工程源码绝不误删
    {
        let cacache = home.join(".npm/_cacache");
        fs::create_dir_all(cacache.join("content")).unwrap();
        fs::write(cacache.join("content/blob"), vec![b'c'; 4096]).unwrap();
        let npmrc = home.join(".npmrc");
        fs::write(&npmrc, b"registry=https://example.invalid/\n").unwrap();
        // 项目源码目录保护验证
        let src_dir = home.join("Projects/MyApp/src");
        fs::create_dir_all(&src_dir).unwrap();
        fs::write(home.join("Projects/MyApp/package.json"), b"{\"name\":\"keep\"}").unwrap();
        fs::write(src_dir.join("main.js"), b"console.log('keep')").unwrap();

        let items = fxcore::dev_cleaner::list_dev_items();
        let npm_item = items.iter().find(|i| i.id == "npm-cache" || i.paths.iter().any(|p| p.ends_with(".npm/_cacache"))).expect("应找到 npm 缓存项");
        let planned = fxcore::dev_cleaner::dev_item_to_planned(npm_item);
        assert!(!planned.is_empty());
        assert!(planned.iter().all(|p| match &p.action { RemovalAction::Path(p) => !p.ends_with(".npmrc"), _ => false }), "npm 清理计划绝不能包含 .npmrc 配置文件: {:?}", planned);
        let rep = fxcore::removal::execute_removal(&planned, RemovalMode::Permanent, None, cancel.clone(), |_, _, _| {});
        assert_eq!(rep.failed_count, 0, "开发缓存清理失败: {:?}", rep.failures);
        assert!(rep.freed_bytes > 0);
        assert!(!cacache.exists(), "缓存目录应被删除");
        assert_eq!(fs::read_to_string(&npmrc).unwrap(), "registry=https://example.invalid/\n", ".npmrc 必须原封不动");
        assert!(src_dir.join("main.js").exists(), "工程源码绝不能被删");
        println!("[AUDIT] 开发清理缓存与配置/源码隔离 OK (释放 {} B)", rep.freed_bytes);
    }

    // 2. 重复文件扫描与副本清理：只删多余副本，保留原件与不同内容文件
    {
        let ddir = home.join("Duplicates");
        fs::create_dir_all(&ddir).unwrap();
        let payload = vec![b'Z'; 8192];
        fs::write(ddir.join("photo.jpg"), &payload).unwrap();
        fs::write(ddir.join("photo (1).jpg"), &payload).unwrap();
        fs::write(ddir.join("photo copy.jpg"), &payload).unwrap();
        let uniq = vec![b'Q'; 8192];
        fs::write(ddir.join("different.jpg"), &uniq).unwrap();

        let groups = fxcore::dedup_cleaner::scan_duplicates(&[ddir.clone()], 1024, fxcore::dedup_cleaner::KeepPolicy::OriginalNameFirst, cancel.clone(), |_| {});
        assert_eq!(groups.len(), 1, "3 个相同内容文件应归为 1 组，不同内容不混入: {:?}", groups.len());
        let g = &groups[0];
        assert_eq!(g.files.len(), 3);
        let keep_path = PathBuf::from(&g.files[g.keep_index].path);
        assert_eq!(keep_path.file_name().unwrap().to_str(), Some("photo.jpg"), "OriginalNameFirst 应优先保留无副本后缀的原名文件");

        let to_del: Vec<fxcore::models::PlannedItem> = g.files.iter().enumerate().filter(|(i, _)| *i != g.keep_index).map(|(_, f)| fxcore::models::PlannedItem {
            label: Path::new(&f.path).file_name().unwrap().to_string_lossy().into_owned(),
            action: RemovalAction::Path(f.path.clone()),
            size_bytes: 0,
        }).collect();
        let rep = fxcore::removal::execute_removal(&to_del, RemovalMode::Permanent, None, cancel.clone(), |_, _, _| {});
        assert_eq!(rep.deleted_count, 2, "只删 2 个多余副本: {:?}", rep.failures);
        assert!(keep_path.exists() && ddir.join("different.jpg").exists(), "保留原件与不同文件必须都在");
        assert_eq!(fs::read(keep_path).unwrap(), payload);
        assert_eq!(fs::read(ddir.join("different.jpg")).unwrap(), uniq);
        println!("[AUDIT] 重复文件去重保留原件与异内容 OK");
    }

    // 3. 应用卸载清理主干：沙盒 .app + 偏好/支持残留 -> 保险箱模式入箱不虚增真实释放 -> 还原字节一致
    {
        let app_root = home.join("Applications/FakeCleanTarget.app");
        fs::create_dir_all(app_root.join("Contents/MacOS")).unwrap();
        fs::write(app_root.join("Contents/MacOS/fxDummy"), b"#!/bin/sh\n").unwrap();
        let cfg = home.join("Library/Application Support/FakeCleanTarget");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("config.json"), b"{\"setting\":42}").unwrap();

        let items = vec![
            fxcore::models::PlannedItem { label: "FakeCleanTarget.app".into(), action: RemovalAction::Path(app_root.to_string_lossy().into_owned()), size_bytes: 0 },
            fxcore::models::PlannedItem { label: "FakeCleanTarget 配置".into(), action: RemovalAction::Path(cfg.to_string_lossy().into_owned()), size_bytes: 0 },
        ];
        let rep = fxcore::removal::execute_removal(&items, RemovalMode::Vault, None, cancel.clone(), |_, _, _| {});
        assert_eq!(rep.failed_count, 0, "应用卸载入箱失败: {:?}", rep.failures);
        assert_eq!(rep.vault_stored_count, 2);
        assert_eq!(rep.freed_bytes, 0, "保险箱暂存绝不计入真实物理释放字节");
        assert!(rep.vault_stored_bytes > 0);
        assert!(!app_root.exists() && !cfg.exists());

        let bid = rep.vault_batch_id.expect("产生保险箱批次");
        let rb = fxcore::vault::restore_vault_batch(&bid);
        assert_eq!(rb.failed_count, 0, "还原失败: {:?}", rb.failures);
        assert_eq!(fs::read_to_string(cfg.join("config.json")).unwrap(), "{\"setting\":42}", "还原配置必须字节一致");
        assert!(app_root.exists());
        println!("[AUDIT] 应用卸载入箱账本分离 + 字节级还原 OK");
    }

    // 4. 保险箱全周期含 uchg 权限项：入箱 -> 还原 -> 再入箱 -> 彻底清空释放真实磁盘
    {
        let vd = home.join("Library/Application Support/VaultToughItem");
        fs::create_dir_all(&vd).unwrap();
        fs::write(vd.join("payload.bin"), vec![b'P'; 32768]).unwrap();
        assert!(fxcore::fsutil::run_process("/usr/bin/chflags", &["-R", "uchg", &vd.to_string_lossy()], 10).ok());

        let items = vec![fxcore::models::PlannedItem { label: "VaultToughItem".into(), action: RemovalAction::Path(vd.to_string_lossy().into_owned()), size_bytes: 0 }];
        let r1 = fxcore::removal::execute_removal(&items, RemovalMode::Vault, None, cancel.clone(), |_, _, _| {});
        assert_eq!(r1.failed_count, 0, "uchg 项入箱失败: {:?}", r1.failures);
        let bid1 = r1.vault_batch_id.clone().unwrap();
        let rb1 = fxcore::vault::restore_vault_batch(&bid1);
        assert_eq!(rb1.failed_count, 0, "uchg 项还原失败: {:?}", rb1.failures);
        assert_eq!(fs::metadata(vd.join("payload.bin")).unwrap().len(), 32768);

        // 再入箱并直接彻底清空保险箱释放物理空间
        fxcore::fsutil::clear_immutable_and_writable(&vd.to_string_lossy());
        fsutil_chflags_clean(&vd).ok();
        let r2 = fxcore::removal::execute_removal(&items, RemovalMode::Vault, None, cancel.clone(), |_, _, _| {});
        assert_eq!(r2.failed_count, 0, "二次入箱失败: {:?}", r2.failures);
        let bid2 = r2.vault_batch_id.unwrap();
        let purged = fxcore::vault::purge_vault_batch(&bid2);
        assert_eq!(purged.failed_count, 0, "清空保险箱批次失败: {:?}", purged.failures);
        assert_eq!(purged.deleted_count, 1);
        assert!(purged.freed_bytes >= 32768, "清空保险箱必须按真实释放统计字节: {}", purged.freed_bytes);
        println!("[AUDIT] 保险箱含 uchg 全周期与清空真实释放 OK");
    }

    // 5. 进程信号主干：真实子进程发 SIGKILL 确实退出，reap 干净无僵尸残留
    {
        use std::os::unix::process::CommandExt;
        let mut cmd = std::process::Command::new("/bin/sleep");
        cmd.arg("30");
        cmd.process_group(0);
        let mut child = cmd.spawn().expect("spawn sleep 30");
        let pid = child.id() as i32;
        let res = fxcore::process_mgr::signal_process(pid, true);
        assert!(res.is_ok(), "signal_process 应成功发信号: {:?}", res);
        // 主进程负责回收子进程（waitpid 清掉僵尸），等待真实退出
        let mut status = None;
        for _ in 0..40 {
            if let Ok(Some(st)) = child.try_wait() { status = Some(st); break; }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let st = status.expect("进程被 SIGKILL 后必须在 2 秒内真实退出（无假成功）");
        assert!(!st.success(), "被 SIGKILL 的进程退出码非成功");
        println!("[AUDIT] 进程信号主干真实退出与回收 OK");
    }

    println!("ALL OTHER CORE MODULES AUDIT PASSED!");
}
