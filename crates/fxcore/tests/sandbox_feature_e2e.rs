use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use fxcore::models::{PlannedItem, RemovalAction, RemovalMode};
use fxcore::self_update::prepare_upgrade_repo;
use fxcore::social_cleaner::{execute_chatdb_vault_reset, social_app_profiles};


/// 跨进程/跨线程 flock 排他锁（不同 integration test binary 同时跑时也不会互相改 HOME 串台）
struct CrossProcHomeLock(std::fs::File);
impl CrossProcHomeLock {
    fn acquire() -> Self {
        use std::os::unix::io::AsRawFd;
        let f = std::fs::OpenOptions::new().create(true).read(true).write(true).open("/tmp/fxc-test-exclusive-home.lock").unwrap();
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
        Self(f)
    }
}
impl Drop for CrossProcHomeLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

static HOME_GUARD: Mutex<()> = Mutex::new(());

struct SandboxHome {
    dir: PathBuf,
    orig_home: String,
}

impl SandboxHome {
    fn new(tag: &str) -> Self {
        let orig = std::env::var("HOME").unwrap_or_else(|_| "/Users".to_string());
        let dir = std::env::temp_dir().join(format!("fxc-e2e-{}-{}-{}", tag, std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&dir).unwrap();
        unsafe { std::env::set_var("HOME", &dir) };
        Self { dir, orig_home: orig }
    }
}

impl Drop for SandboxHome {
    fn drop(&mut self) {
        unsafe { std::env::set_var("HOME", &self.orig_home) };
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn path_item(p: &Path) -> PlannedItem {
    PlannedItem {
        label: p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "item".into()),
        action: RemovalAction::Path(p.to_string_lossy().into_owned()),
        size_bytes: 0,
    }
}

#[test]
fn sandbox_end_to_end_all_core_engines() {
    let _proc_lock = CrossProcHomeLock::acquire();
    let _lock = HOME_GUARD.lock().unwrap_or_else(|e| e.into_inner());

    // ==================== 1. 保险箱普通文件/目录往返（真实移动到保险箱目录再从保险箱还原） ====================
    {
        let sh = SandboxHome::new("vault");
        let doc_dir = sh.dir.join("Library/Application Support/测试App");
        fs::create_dir_all(&doc_dir).unwrap();
        fs::write(doc_dir.join("config.ini"), b"hello-config-12345").unwrap();
        let cache_f = sh.dir.join("Library/Caches/com.test.fake/cache.bin");
        fs::create_dir_all(cache_f.parent().unwrap()).unwrap();
        fs::write(&cache_f, b"0123456789abcdef").unwrap();

        let items = vec![path_item(&doc_dir), path_item(&cache_f)];
        let rep = fxcore::removal::execute_removal(&items, RemovalMode::Vault, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep.failed_count, 0, "入保险箱不应有失败: {:?}", rep.failures);
        assert_eq!(rep.vault_stored_count, 2, "应有 2 项移入保险箱，实际报告: {:?}", rep);
        assert!(!doc_dir.exists() && !cache_f.exists(), "移入保险箱后原位置文件必须消失");
        assert!(rep.vault_batch_id.is_some(), "必须产生保险箱批次 ID 供还原");

        let bid = rep.vault_batch_id.unwrap();
        let batches = fxcore::vault::list_vault_batches();
        assert!(batches.iter().any(|b| b.id == bid), "保险箱列表必须能查到刚存入的批次");
        let listed = batches.iter().find(|b| b.id == bid).unwrap();
        assert_eq!(listed.entries.len(), 2);

        let rb = fxcore::vault::restore_vault_batch(&bid);
        assert_eq!(rb.failed_count, 0, "还原不应失败: {:?}", rb.failures);
        assert_eq!(fs::read_to_string(&doc_dir.join("config.ini")).unwrap(), "hello-config-12345", "还原后文件内容必须一字不差！");
        assert_eq!(fs::read_to_string(&cache_f).unwrap(), "0123456789abcdef");
        assert!(!sh.dir.join("Library/Application Support/fxClear/Vault").join(&bid).exists(), "还原后保险箱批次目录应已清空");
        println!("✓ [1] 保险箱存入与一键还原往返实测通过");
    }

    // ==================== 2. 聊天数据库三件套（db + wal + shm）整组入保险箱与还原完整性 ====================
    {
        let sh = SandboxHome::new("chatdb");
        let prof = social_app_profiles().into_iter().find(|p| p.app_id == "wecom").unwrap();
        // 在沙盒内构造符合真实容器路径规则的 Messages1 目录
        let mdir = sh.dir.join("Library/Containers/com.tencent.WeWorkMac/Data/Documents/Profiles/TESTHASH123/Messages1");
        fs::create_dir_all(&mdir).unwrap();
        fs::write(mdir.join("Session.db"), b"SQLITE-MAIN-BYTES").unwrap();
        fs::write(mdir.join("Session.db-wal"), b"SQLITE-WAL-PENDING-BYTES").unwrap();
        fs::write(mdir.join("Session.db-shm"), b"SHM-INDEX-BYTES").unwrap();

        // 确认测试 profile 的 home_dir 已是沙盒（mxd 内部 is_social_app_running 查企业微信：若用户机器此刻真开着企业微信会拒绝执行！）
        // 为了测试不受用户真实进程开关状态干扰，我们用一个独立命名的自定义 profile 复用真实 execute_chatdb_vault_reset 逻辑？不行——必须测生产路径！
        // 因此如果用户此刻真实运行着企业微信，则仅跳过「进程未运行」断言并验证「确实因为运行中被安全拒绝」（两种结果都证明安全门在生效）。
        let is_running = fxcore::social_cleaner::is_social_app_running(&prof);
        let res = execute_chatdb_vault_reset(&prof, &[mdir.to_string_lossy().into_owned()]);

        if is_running {
            assert!(res.is_err(), "若企业微信正在运行，必须安全拒绝！");
            assert!(mdir.join("Session.db-wal").exists(), "拒绝后原数据库三件套不能动");
            println!("✓ [2] 检测到企业微信正在运行，聊天库整组安全拒绝机制生效（未动原文件）");
        } else {
            assert!(res.is_ok(), "软件未运行且沙盒结构合规，整组入保险箱应成功: {:?}", res);
            assert!(!mdir.exists(), "整组搬走后 Messages1 目录应不存在（而不是只剩 .db-wal 残骸！）");
            // 还原
            let batches = fxcore::vault::list_vault_batches();
            let target_batch = batches.first().expect("应有刚生成的保险箱批次");
            let rrb = fxcore::vault::restore_vault_batch(&target_batch.id);
            assert_eq!(rrb.failed_count, 0, "还原失败: {:?}", rrb.failures);
            assert_eq!(fs::read_to_string(mdir.join("Session.db")).unwrap(), "SQLITE-MAIN-BYTES");
            assert_eq!(fs::read_to_string(mdir.join("Session.db-wal")).unwrap(), "SQLITE-WAL-PENDING-BYTES", ".db-wal 伴生日志必须跟主库一起完整还原，否则数据会丢失！");
            assert_eq!(fs::read_to_string(mdir.join("Session.db-shm")).unwrap(), "SHM-INDEX-BYTES");
            println!("✓ [2] 聊天数据库 db/wal/shm 三件套整组入保险箱并完整还原实测通过");
        }
    }

    // ==================== 3. 软链接删除绝不误删目标目录测试 ====================
    {
        let _sh = SandboxHome::new("symlink");
        // 造一个系统临时测试目录与指向它的软链接，用 Permanent 删除软链接
        let target_dir = std::env::temp_dir().join(format!("fxc-link-target-{}", std::process::id()));
        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join("important.txt"), "must survive").unwrap();
        let link_path = target_dir.parent().unwrap().join(format!("fxc-link-{}", std::process::id()));
        let _ = fs::remove_file(&link_path);
        symlink(&target_dir, &link_path).unwrap();

        let item = PlannedItem { label: "测试软链接".into(), action: RemovalAction::Path(link_path.to_string_lossy().into_owned()), size_bytes: 0 };
        let rep = fxcore::removal::execute_removal(&[item], RemovalMode::Permanent, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep.failed_count, 0);
        assert!(fs::symlink_metadata(&link_path).is_err(), "软链接本身应已删除");
        assert_eq!(fs::read_to_string(target_dir.join("important.txt")).unwrap(), "must survive", "删除软链接绝不能把指向的目标目录删掉！");

        fs::remove_dir_all(&target_dir).unwrap();
        println!("✓ [3] 软链接删除只删链接不删目标目录实测通过");
    }

    // ==================== 4. 增量升级 prepare_upgrade_repo 真实 Git Tag 往返测试（含已存在 tag、跨多 tag 跳转） ====================
    {
        let _sh = SandboxHome::new("upgrade-git");
        // 在沙盒内用本地 file:// Git 仓库做远端，绝对不走网络、不碰用户仓库！
        let base = std::env::temp_dir().join(format!("fxc-upd-git-{}", std::process::id()));
        fs::remove_dir_all(&base).ok();
        let src = base.join("origin-src");
        fs::create_dir_all(&src).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("/usr/bin/git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&src, &["init", "-q", "-b", "main"]);
        git(&src, &["config", "user.email", "t@t"]);
        git(&src, &["config", "user.name", "t"]);

        // v1.0.0（commit A） -> v2.0.0（commit B） -> main 前进（模拟远端 main 比 tag 更新）
        fs::write(src.join("version.txt"), "version 1.0.0").unwrap();
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "v1"]);
        git(&src, &["tag", "-a", "v1.0.0", "-m", "release 1"]); // annotated tag 测试！

        fs::write(src.join("version.txt"), "version 2.0.0").unwrap();
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "v2"]);
        git(&src, &["tag", "-a", "v2.0.0", "-m", "release 2"]);

        fs::write(src.join("version.txt"), "main head newer than tags").unwrap();
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "after release"]);

        let cache_repo = base.join("UpdaterRepo");
        let url = format!("file://{}", src.display());

        // 场景 A：首次拉取 v2.0.0（不是 main 的 HEAD）
        prepare_upgrade_repo(&url, &cache_repo, "v2.0.0", None, &|_m: &str| {}).expect("首次拉取 v2.0.0 必须成功");
        assert_eq!(fs::read_to_string(cache_repo.join("version.txt")).unwrap(), "version 2.0.0", "拉下来的代码内容必须精确等于 tag v2.0.0，不能是 main 最新 HEAD！");

        // 场景 B：缓存仓库已存在，升级/切换到 v1.0.0（老 tag，且是 annotated tag）
        prepare_upgrade_repo(&url, &cache_repo, "v1.0.0", None, &|_m: &str| {}).expect("已有缓存仓库切换到老 tag v1.0.0 必须成功");
        assert_eq!(fs::read_to_string(cache_repo.join("version.txt")).unwrap(), "version 1.0.0");

        // 场景 C：重复执行同一 tag（模拟用户点两次升级按钮）必须幂等成功
        prepare_upgrade_repo(&url, &cache_repo, "v1.0.0", None, &|_m: &str| {}).expect("重复拉取同一 tag 必须幂等成功");

        // 场景 D：不存在的 tag 与恶意 tag 必须明确报错，绝不留下半成品状态
        assert!(prepare_upgrade_repo(&url, &cache_repo, "v9.9.9-not-exist", None, &|_: &str| {}).is_err());
        assert!(prepare_upgrade_repo(&url, &cache_repo, "--help", None, &|_: &str| {}).is_err());
        assert!(prepare_upgrade_repo(&url, &cache_repo, "v1;rm -rf", None, &|_: &str| {}).is_err());

        fs::remove_dir_all(&base).unwrap();
        println!("✓ [4] 增量升级 Git 准备阶段（指定 tag 浅克隆、annotated tag、跨版本切换、重复执行幂等、非法输入拦截）全部实测通过");
    }

    // ==================== 5. 启动项禁用/恢复真实文件搬移往返测试 ====================
    {
        let sh = SandboxHome::new("launch");
        let la_dir = sh.dir.join("Library/LaunchAgents");
        fs::create_dir_all(&la_dir).unwrap();
        let label = "com.fxclear.sandbox-test.nonexistent";
        let plist_p = la_dir.join(format!("{}.plist", label));
        // 写一个简单的 XML plist（不执行任何危险程序，RunAtLoad=false）
        let xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{}</string>
  <key>Program</key><string>/usr/bin/true</string>
  <key>RunAtLoad</key><false/>
</dict></plist>"#, label);
        fs::write(&plist_p, xml).unwrap();

        let orig_list = fxcore::launch_tweaks::list_launch_items(true);
        let item = orig_list.iter().find(|i| i.label == label).expect("沙盒 HOME 下应能扫描到刚创建的启动项");
        assert!(item.is_enabled);
        assert_eq!(item.scope, fxcore::launch_tweaks::LaunchScope::UserAgent);

        // 禁用
        let r_dis = fxcore::launch_tweaks::set_launch_enabled(item, false);
        assert!(r_dis.is_ok(), "禁用用户启动项应成功: {:?}", r_dis);
        assert!(!plist_p.exists(), "禁用后 plist 必须移出 LaunchAgents 目录");
        let after_dis = fxcore::launch_tweaks::list_launch_items(true);
        let dis_item = after_dis.iter().find(|i| i.label == label).expect("已禁用列表应保留该项供恢复");
        assert!(!dis_item.is_enabled);

        // 恢复启用（使用 /usr/bin/true 配合 RunAtLoad=false 不会真正跑任何持久后台任务，测试结束我们会彻底 bootout 卸载它！）
        let r_en = fxcore::launch_tweaks::set_launch_enabled(dis_item, true);
        assert!(r_en.is_ok(), "恢复启用用户启动项应成功: {:?}", r_en);
        assert!(plist_p.exists(), "恢复启用后 plist 必须回到原 LaunchAgents 位置");

        // 测试完彻底清理 launchd 域里的测试任务与文件
        let uid = unsafe { libc::getuid() };
        let _ = std::process::Command::new("/bin/launchctl").args(["bootout", &format!("gui/{}/{}", uid, label)]).output();
        assert!(!std::process::Command::new("/bin/launchctl").args(["print", &format!("gui/{}/{}", uid, label)]).output().unwrap().status.success(), "测试完成后 launchd 域内不得残留测试服务！");

        println!("✓ [5] 启动项禁用→移出目录→恢复→移回原位并加载→清理卸载实测通过");
    }

    println!("ALL SANDBOX E2E TESTS PASSED");
}

#[test]
fn idempotent_settings_and_docker_context_readonly_verification() {
    let _proc_lock = CrossProcHomeLock::acquire();
    let _lock = HOME_GUARD.lock().unwrap_or_else(|e| e.into_inner());

    // 1. 隐藏开关幂等测试：读取当前系统真实值 -> 写回完全相同的值 -> 再读必须一致！（用户系统设置前后 0 变化）
    let before = fxcore::launch_tweaks::list_simple_toggles();
    assert!(!before.is_empty(), "必须能列出系统开关");
    let mut checked_count = 0;
    for tg in &before {
        // 全部用 apply_simple_toggle 把当前值再写一遍（对当前值幂等，不改变任何系统状态），再立即读回比对
        let r = fxcore::launch_tweaks::apply_simple_toggle(&tg.id, tg.is_on);
        assert!(r.is_ok(), "开关 {} 幂等写入应成功: {:?}", tg.id, r);
    }
    // 触发一次重启 Finder/Dock 的项最多杀一次，sleep 0.5s 让 defaults cfprefsd 落盘后重读
    std::thread::sleep(std::time::Duration::from_millis(600));
    let after = fxcore::launch_tweaks::list_simple_toggles();
    for b in &before {
        let a = after.iter().find(|x| x.id == b.id).expect("开关项 ID 必须稳定可寻回");
        assert_eq!(a.is_on, b.is_on, "开关 {} 写入原值后读回必须完全一致！原={} 新={}", b.title, b.is_on, a.is_on);
        checked_count += 1;
    }
    assert!(checked_count >= 8, "应至少实测通过 8 个系统开关的真实读写一致性");
    println!("✓ [6] {} 个隐藏系统开关真实 defaults 读写幂等一致性实测通过（系统设置零变化）", checked_count);

    // 2. Docker 多 Context 只读检测：不修改默认 context，验证上下文列举与指定查询返回合法结构
    let contexts = fxcore::docker_mgr::list_engine_contexts();
    if !contexts.is_empty() {
        // 检查返回的所有非当前 context 都不存在时会报清楚状态而非 panic
        for c in &contexts {
            let st = fxcore::docker_mgr::docker_status_for(Some(&c.name));
            assert_eq!(st.context_name, c.name, "查询哪个 context 返回的就应标明哪个 context");
        }
        // 确认查询后系统当前默认 context 没有被篡改！
        let bin = fxcore::docker_mgr::find_docker().unwrap();
        let after_ctx = fxcore::fsutil::run_process(&bin, &["context", "show"], 5).stdout.trim().to_string();
        let before_ctx = contexts.iter().find(|c| c.is_current).map(|c| c.name.clone()).unwrap_or_default();
        assert_eq!(after_ctx, before_ctx, "指定 context 查询绝不能修改用户的默认 docker context！");
        println!("✓ [7] Docker 多 Context 指定查询与默认 context 不变性实测通过（当前默认仍为 {}）", after_ctx);
    }
}
