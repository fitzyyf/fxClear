use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use fxcore::models::{PlannedItem, RemovalAction, RemovalMode};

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
        let expected_cache_bytes = fxcore::fsutil::total_size(&cache_f.to_string_lossy(), &Arc::new(AtomicBool::new(false)));
        assert!(expected_cache_bytes >= 16);
        let rep = fxcore::removal::execute_removal(&items, RemovalMode::Vault, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        assert_eq!(rep.failed_count, 0, "执行不应有失败: {:?}", rep.failures);
        assert_eq!(rep.vault_stored_count, 1, "不可再生的配置目录才应移入保险箱，实际报告: {:?}", rep);
        assert_eq!(rep.deleted_count, 1, "纯缓存文件应直接物理清理");
        assert_eq!(rep.freed_bytes, expected_cache_bytes, "纯缓存按其真实磁盘占用立即释放");
        assert!(!doc_dir.exists() && !cache_f.exists(), "处理后两类项目原位置都应消失");
        assert!(rep.vault_batch_id.is_some(), "必须产生保险箱批次 ID 供还原");

        let bid = rep.vault_batch_id.unwrap();
        let batches = fxcore::vault::list_vault_batches();
        assert!(batches.iter().any(|b| b.id == bid), "保险箱列表必须能查到刚存入的批次");
        let listed = batches.iter().find(|b| b.id == bid).unwrap();
        assert_eq!(listed.entries.len(), 1, "保险箱批次里只应包含配置目录");

        let rb = fxcore::vault::restore_vault_batch(&bid);
        assert_eq!(rb.failed_count, 0, "还原不应失败: {:?}", rb.failures);
        assert_eq!(fs::read_to_string(&doc_dir.join("config.ini")).unwrap(), "hello-config-12345", "还原后文件内容必须一字不差！");
        assert!(!cache_f.exists(), "已物理释放的纯缓存不应被保险箱还原复活");
        assert!(!sh.dir.join("Library/Application Support/fxClear/Vault").join(&bid).exists(), "还原后保险箱批次目录应已清空");
        println!("✓ [1] 保险箱模式分流（纯缓存直删 + 配置入箱一键还原往返）实测通过");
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

    // ==================== 4. 增量补丁包磁盘原子升级端到端测试（唯一升级渠道） ====================
    {
        let sh = SandboxHome::new("delta-patch-e2e");
        // 模拟真实的 1MB 旧版主程序和旧版 CLI
        let mut old_gui = vec![0u8; 1024 * 1024];
        let mut st: u64 = 77;
        for b in &mut old_gui {
            st = st.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            *b = (st >> 40) as u8;
        }
        let mut old_cli = vec![0xABu8; 200_000];
        for i in (0..200_000).step_by(97) { old_cli[i] = (i % 200) as u8; }

        // 造一个模拟新版本：在多处插入代码块并修改几个区域
        let mut new_gui = old_gui.clone();
        for pos in [20_000usize, 300_000, 700_000] {
            let filler: Vec<u8> = (0..2048).map(|k| ((k * 13 + pos) % 255) as u8).collect();
            new_gui.splice(pos..pos, filler);
        }
        let mut new_cli = old_cli.clone();
        new_cli.splice(50_000..50_000, b"NEW CLI FEATURE ADDED BY DELTA PATCH PACKAGE".iter().copied());

        let pkg = fxcore::delta_patch::create_delta_package(&old_gui, &new_gui, Some(&old_cli), Some(&new_cli), "0.4.3", "0.4.4").unwrap();

        // 建立假安装路径（.app/Contents/MacOS/fxClear 结构，测试 ad-hoc 签名与目录上溯逻辑）
        let app_root = sh.dir.join("Applications/澄净.app");
        let macos_dir = app_root.join("Contents/MacOS");
        fs::create_dir_all(&macos_dir).unwrap();
        fs::create_dir_all(app_root.join("Contents/Resources")).unwrap();
        fs::write(app_root.join("Contents/Info.plist"), r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.fxclear.sandbox-test</string>
  <key>CFBundleExecutable</key><string>fxClear</string>
  <key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>"#).unwrap();
        // 直接编译两个版本的 Rust 代码生成真实 Mach-O 用于 codesign 与执行实测
        // 在 __LINKEDIT 尾部区域外随便改数据段不安全会破坏签名——其实我们 ad-hoc codesign 会重签整个文件，所以把两个版本各自的代码区注释改法改成重新编译一个测试小 C/Rust 程序？
        // 最稳：直接调用系统 rustc 编译两段不同源码产生真实可执行 Mach-O 来测试 codesign 和可执行运行！
        let src_v1 = sh.dir.join("v1.rs");
        let src_v2 = sh.dir.join("v2.rs");
        fs::write(&src_v1, "fn main() { println!(\"HELLO_FROM_VERSION_1\"); }").unwrap();
        fs::write(&src_v2, "fn main() { println!(\"HELLO_FROM_VERSION_2_DELTA_UPGRADED\"); }").unwrap();
        let rustc = PathBuf::from(&sh.orig_home).join(".cargo/bin/rustc");
        assert!(std::process::Command::new(&rustc).arg(&src_v1).arg("-o").arg(&sh.dir.join("old_bin")).output().unwrap().status.success());
        assert!(std::process::Command::new(&rustc).arg(&src_v2).arg("-o").arg(&sh.dir.join("new_bin")).output().unwrap().status.success());

        let bin_v1 = fs::read(sh.dir.join("old_bin")).unwrap();
        let bin_v2 = fs::read(sh.dir.join("new_bin")).unwrap();
        let pkg_real = fxcore::delta_patch::create_delta_package(&bin_v1, &bin_v2, None, Some(&bin_v2), "0.4.3", "0.4.4").unwrap();

        let gui_target = macos_dir.join("fxClear");
        fs::write(&gui_target, &bin_v1).unwrap();
        let cli_target = sh.dir.join(".local/bin/fxclear");
        fs::create_dir_all(cli_target.parent().unwrap()).unwrap();
        fs::write(&cli_target, &bin_v1).unwrap(); // 旧 CLI 与旧 GUI 同源

        let (hdr, _) = fxcore::delta_patch::parse_delta_header(&pkg_real).unwrap();
        assert_eq!(hdr.from_version, "0.4.3");

        // 执行真实磁盘打补丁！
        let applied = fxcore::delta_patch::apply_delta_to_files(&pkg_real, &gui_target, Some(&cli_target)).expect("磁盘增量升级应成功");
        assert_eq!(applied.to_version, "0.4.4");
        // 内存打补丁字节必须严格等于原始编译产物 bin_v2（100% 逐字节一致，未受重签影响）
        let (_, mem_gui, mem_cli) = fxcore::delta_patch::apply_delta_in_memory(&pkg_real, &bin_v1, Some(&bin_v1)).unwrap();
        assert_eq!(mem_gui, bin_v2, "内存增量补丁重建的 GUI 必须与原始 v2 编译产物逐字节 100% 相等！");
        let ext_backup = sh.dir.join("Library/Application Support/fxClear/Backups/fxClear-0.4.3.prev");
        // 磁盘上经 codesign 重签后，文件 SHA 仍须等于打补丁并签名后的状态，且与备份的旧版不同
        assert_ne!(fs::read(&gui_target).unwrap(), fs::read(&ext_backup).unwrap(), "磁盘主程序必须已被替换为新版本");
        let cs_v = std::process::Command::new("/usr/bin/codesign").arg("--verify").arg("--strict").arg(app_root.join("Contents/MacOS/fxClear")).output().unwrap();
        assert!(cs_v.status.success(), "重签后的主程序 codesign 验证必须通过");
        let _ = mem_cli;
assert!(ext_backup.is_file(), "旧版本备份必须保存在 App 包外的 Backups 目录");
        assert_eq!(fs::read(&ext_backup).unwrap(), bin_v1, "备份内容必须等于原始旧二进制");
        assert!(!app_root.join("Contents/MacOS/fxClear.prev").exists(), "App 包内不应残留 .prev 以免污染签名封印");

        // 真正运行升级后的新二进制，验证它能执行且输出 v2 的内容！
        let run_out = std::process::Command::new(&gui_target).output().expect("运行升级后的新二进制");
        assert!(run_out.status.success(), "升级后的二进制必须可正常执行（codesign 签名有效）: {:?}", run_out.stderr);
        assert_eq!(String::from_utf8_lossy(&run_out.stdout).trim(), "HELLO_FROM_VERSION_2_DELTA_UPGRADED");
        let _ = (pkg, old_cli, new_cli, old_gui, new_gui);

        // 负向测试：损坏的增量包绝不能破坏磁盘上现有二进制
        let before_sha = fxcore::delta_patch::sha256_file_hex(&gui_target).unwrap();
        let bad_res = fxcore::delta_patch::apply_delta_to_files(&pkg_real, &gui_target, None);
        assert!(bad_res.is_err(), "已升级到 v0.4.4 后再次打 0.4.3→0.4.4 补丁必须因基线不匹配而失败");
        assert_eq!(fxcore::delta_patch::sha256_file_hex(&gui_target).unwrap(), before_sha, "失败升级绝不能损坏已安装的新二进制！");

        println!("✓ [4] 增量补丁包磁盘原子升级全链路实测通过（真实 rustc 二进制 → 打补丁 → codesign → 运行输出新版本内容 → 失败不破坏原文件）");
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

/// 真机开启→恢复闭环验证（会短暂修改真实 com.apple.liveactivitiesd 偏好并完整还原）。
/// 默认跳过，避免日常并发测试触碰用户真实开关；手动验收用：
/// FXC_LIVE_AX_TOGGLE_TEST=1 cargo test -p fxcore --test sandbox_feature_e2e ax_menu_indicator_live_roundtrip_opt_in -- --nocapture
#[test]
fn ax_menu_indicator_live_roundtrip_opt_in() {
    if std::env::var("FXC_LIVE_AX_TOGGLE_TEST").ok().as_deref() != Some("1") {
        return;
    }
    let _proc_lock = CrossProcHomeLock::acquire();
    let _lock = HOME_GUARD.lock().unwrap_or_else(|e| e.into_inner());

    let before_list = fxcore::launch_tweaks::list_simple_toggles();
    let before_on = before_list.iter().find(|t| t.id == "ax-hide-menu-indicator").expect("开关存在").is_on;
    let before_live_dump = fxcore::fsutil::run_process("/usr/bin/defaults", &["read", "com.apple.liveactivitiesd"], 5).stdout;
    let had_auth_dict = fxcore::fsutil::run_process("/usr/bin/defaults", &["read", "com.apple.liveactivitiesd", "AppAuthorizationRecords"], 5).ok();

    // 1. 开启隐藏：两条 defaults 均生效，is_on 变为 true
    let r_on = fxcore::launch_tweaks::apply_simple_toggle("ax-hide-menu-indicator", true);
    assert!(r_on.is_ok(), "开启隐藏应成功: {:?}", r_on);
    let after_on = fxcore::launch_tweaks::list_simple_toggles();
    assert!(after_on.iter().find(|t| t.id == "ax-hide-menu-indicator").unwrap().is_on, "开启后 is_on 必须为 true");
    let auth_txt = fxcore::fsutil::run_process("/usr/bin/defaults", &["read", "com.apple.liveactivitiesd", "AppAuthorizationRecords"], 5).stdout;
    assert!(auth_txt.contains("com.apple.accessibility.AXVisualSupportAgent") && auth_txt.contains("= 0"), "授权字典应写入 0: {auth_txt}");
    let vis_txt = fxcore::fsutil::run_process("/usr/bin/defaults", &["-currentHost", "read", "com.apple.accessibility.AXVisualSupportAgent", "NSStatusItem VisibleCC Item-0"], 5);
    assert!(vis_txt.ok() && vis_txt.stdout.trim() == "0", "状态栏隐藏键应为 0: {}", vis_txt.stdout);

    // 2. 关闭恢复：两条键全部清除，is_on 回到 false
    let r_off = fxcore::launch_tweaks::apply_simple_toggle("ax-hide-menu-indicator", false);
    assert!(r_off.is_ok(), "恢复默认应成功: {:?}", r_off);
    let after_off = fxcore::launch_tweaks::list_simple_toggles();
    assert!(!after_off.iter().find(|t| t.id == "ax-hide-menu-indicator").unwrap().is_on, "恢复后 is_on 必须为 false");
    let vis_after = fxcore::fsutil::run_process("/usr/bin/defaults", &["-currentHost", "read", "com.apple.accessibility.AXVisualSupportAgent", "NSStatusItem VisibleCC Item-0"], 5);
    assert!(!vis_after.ok(), "恢复后 NSStatusItem VisibleCC Item-0 必须不存在");

    // 3. 若原先干净，验证整个 liveactivitiesd 域逐字节零残留还原
    if !before_on && !had_auth_dict {
        let after_live_dump = fxcore::fsutil::run_process("/usr/bin/defaults", &["read", "com.apple.liveactivitiesd"], 5).stdout;
        assert_eq!(after_live_dump, before_live_dump, "恢复后 liveactivitiesd 域必须与测试前完全一致（零残留）");
    }

    // 若测试前原本就是开，还原测试前的开启状态
    if before_on {
        assert!(fxcore::launch_tweaks::apply_simple_toggle("ax-hide-menu-indicator", true).is_ok());
    }
    println!("✓ 菜单栏「系统与 App 保护覆盖」隐藏开关 开→关→零残留 真机实测通过");
}
