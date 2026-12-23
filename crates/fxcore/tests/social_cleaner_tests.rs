use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fxcore::models::{PlannedItem, RemovalAction, RemovalMode};
use fxcore::social_cleaner::{
    execute_chatdb_vault_reset, is_login_or_db_sensitive, is_sqlite_db_file_name, plan_non_db_items,
    scan_social_items, social_app_profiles, SocialItem, SocialTier,
};

#[test]
fn sqlite_and_login_paths_are_recognized_as_sensitive() {
    assert!(is_sqlite_db_file_name("/a/b/Session.db"));
    assert!(is_sqlite_db_file_name("/a/b/Session.db-wal"));
    assert!(is_sqlite_db_file_name("/a/b/Session.db-shm"));
    assert!(is_sqlite_db_file_name("/a/b/info.SQLITE"));
    assert!(!is_sqlite_db_file_name("/a/b/video.mp4"));
    assert!(!is_sqlite_db_file_name("/a/b/image.png"));

    assert!(is_login_or_db_sensitive("/x/cefcache/Default/Cookies"));
    assert!(is_login_or_db_sensitive("/x/cefcache/wew_1/Local Storage/leveldb"));
    assert!(is_login_or_db_sensitive("/x/cefcache/wew_1/Service Worker/Database/000001.log"));
    assert!(is_login_or_db_sensitive("/x/cefcache/wew_1/IndexedDB/https_work"));
    assert!(!is_login_or_db_sensitive("/x/cefcache/wew_1/Cache"));
    assert!(!is_login_or_db_sensitive("/x/cefcache/wew_1/Service Worker/CacheStorage"));
}

#[test]
fn social_plan_never_contains_chatdb_items_or_single_db_files() {
    // 构造模拟列表验证 plan_non_db_items 过滤掉所有 ChatTextDatabase 项
    let items = vec![
        SocialItem {
            id: "1".into(), app_id: "wecom".into(), app_name: "企业微信".into(),
            tier: SocialTier::PureCache, title: "网页缓存".into(), detail: "".into(),
            path: "/tmp/nonexistent-cache-test".into(), size_bytes: 0, size_known: false,
            default_selected: true, group_siblings: vec![],
        },
        SocialItem {
            id: "2".into(), app_id: "wecom".into(), app_name: "企业微信".into(),
            tier: SocialTier::ChatTextDatabase, title: "聊天库".into(), detail: "".into(),
            path: "/tmp/fake/Messages1".into(), size_bytes: 100, size_known: true,
            default_selected: false, group_siblings: vec!["/tmp/fake/Messages1".into()],
        },
    ];
    let planned = plan_non_db_items(&items);
    assert_eq!(planned.len(), 1, "聊天数据库绝不进入普通清理计划");
    assert!(planned[0].label.contains("网页缓存"));
}

#[test]
fn removal_engine_rejects_standalone_db_files_even_in_vault_mode() {
    let dir = std::env::temp_dir().join(format!("fxc-db-atomic-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let dbf = dir.join("test-chat.db");
    fs::write(&dbf, b"fake db").unwrap();

    let item = PlannedItem {
        label: "尝试单独删 db 文件".into(),
        action: RemovalAction::Path(dbf.to_string_lossy().into_owned()),
        size_bytes: 7,
    };
    // 1) 永久删除模式必须拦截
    let r1 = fxcore::removal::execute_removal(std::slice::from_ref(&item), RemovalMode::Permanent, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
    assert_eq!(r1.failed_count, 1, "单独永久删 .db 文件必须被底层拦截");
    assert!(dbf.exists(), "被拦截后 db 文件必须还在原处");

    // 2) 保险箱模式单独拆删单个 .db 也必须拦截（防止脱离 -wal 文件）
    let r2 = fxcore::removal::execute_removal(std::slice::from_ref(&item), RemovalMode::Vault, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
    assert_eq!(r2.failed_count, 1, "保险箱单独拆删 .db 也必须拦截");
    assert!(dbf.exists());

    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn chatdb_vault_reset_rejects_running_app_and_invalid_paths() {
    // 找一个真实的在运行的进程名（比如我们自己当前进程）测「软件运行中拒绝清数据库」
    let cur_exe = std::env::current_exe().unwrap();
    let cur_name = cur_exe.file_name().unwrap().to_string_lossy().into_owned();
    let profile_fake = fxcore::social_cleaner::SocialAppProfile {
        app_id: "test", app_name: "测试软件", bundle_id: "test",
        app_paths: &[], process_names: Box::leak(vec![Box::leak(cur_name.into_boxed_str()) as &str].into_boxed_slice()),
        url_scheme: "", official_guide: "", db_dirs_names: &["Messages1"],
    };

    let err = execute_chatdb_vault_reset(&profile_fake, &["/Users/test/Library/Containers/test/Documents/Profiles/abc/Messages1".into()]).unwrap_err();
    assert!(err.contains("仍在运行"), "软件运行中必须拒绝操作聊天数据库，实际错误: {err}");

    // 测试非容器路径伪造 Messages1 目录会被拦截（先 kill 自身不行，改用另一个短生命周期已退出的进程名）
    let bad_path = std::env::temp_dir().join(format!("fxc-fake-msg-{}", std::process::id())).join("Messages1");
    fs::create_dir_all(&bad_path).unwrap();
    fs::write(bad_path.join("Info.db"), b"123").unwrap();

    let profile_sleep = fxcore::social_cleaner::SocialAppProfile {
        app_id: "test2", app_name: "不存在进程测试", bundle_id: "test2",
        app_paths: &[], process_names: &["fxc-no-such-proc-name-99999"],
        url_scheme: "", official_guide: "", db_dirs_names: &["Messages1"],
    };
    let err2 = execute_chatdb_vault_reset(&profile_sleep, &[bad_path.to_string_lossy().into_owned()]).unwrap_err();
    assert!(err2.contains("不在受信任的软件数据容器路径下"), "非容器路径应被严格拦截: {err2}");
    assert!(bad_path.exists(), "被拦截的目录不应被移动");

    fs::remove_dir_all(bad_path.parent().unwrap()).unwrap();
}

#[test]
fn wecom_cef_collector_only_picks_safe_cache_subdirs_on_real_fixture() {
    // 在本机真实存在企业微信 cefcache 时，验证返回的 L1 PureCache 项绝不包含 Cookie/Local Storage/DB
    let all = scan_social_items();
    for it in &all {
        if it.tier == SocialTier::PureCache {
            assert!(!is_login_or_db_sensitive(&it.path), "PureCache 命中了敏感路径: {}", it.path);
            assert!(it.default_selected);
        }
        if matches!(it.tier, SocialTier::ChatMediaCache | SocialTier::ReceivedFiles | SocialTier::ChatTextDatabase | SocialTier::CloudRestorableMedia) {
            assert!(!it.default_selected, "非纯缓存级别一律不得默认勾选: {} ({:?})", it.title, it.tier);
        }
        if it.tier == SocialTier::ChatTextDatabase {
            assert!(it.path.ends_with("Messages1") || it.path.ends_with("message") || it.path.ends_with("Message"), "L5 只能是整目录: {}", it.path);
        }
    }
    // 如果本机有企业微信，应能扫出它的 SafeCache 与 Messages1 保护说明项
    let wecom_doc = std::env::home_dir().map(|h| h.join("Library/Containers/com.tencent.WeWorkMac/Data/Documents/cefcache").is_dir()).unwrap_or(false);
    if wecom_doc {
        assert!(all.iter().any(|i| i.app_id == "wecom" && i.tier == SocialTier::PureCache), "本机企业微信存在缓存时必须检出 L1 安全缓存");
        assert!(all.iter().any(|i| i.app_id == "wecom" && i.tier == SocialTier::ChatTextDatabase), "企业微信聊天数据库必须以受保护 L5 项展示");
    }
    assert!(!social_app_profiles().is_empty());
}
