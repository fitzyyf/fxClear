use std::sync::atomic::AtomicBool;

/// 手动触发的真实 GitHub 在线增量升级测试（平时 `cargo test` 自动忽略，加 `--ignored` 时才运行）
/// 运行：cargo test -p fxcore --test live_delta_upgrade_test -- --ignored --nocapture
#[test]
#[ignore]
fn live_github_delta_upgrade_from_v043_to_latest() {
    // 先确认当前 /Applications/澄净.app 还是 v0.4.3 旧版本（记录升级前 sha）
    let app_bin = std::path::Path::new("/Applications/澄净.app/Contents/MacOS/fxClear");
    assert!(app_bin.is_file(), "本机 /Applications/澄净.app 不存在");
    let sha_before = fxcore::delta_patch::sha256_file_hex(app_bin).unwrap();
    println!("升级前主程序 SHA: {}", sha_before);

    let rel = fxcore::self_update::fetch_latest_release().expect("拉取 GitHub 最新 Release 失败");
    println!("GitHub 最新 Release: {}，资产数 {}", rel.tag_name, rel.assets.len());

    let cancel = AtomicBool::new(false);
    let logs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let logs2 = logs.clone();
    let msg = fxcore::self_update::run_delta_patch_upgrade(&rel, &cancel, move |m| {
        println!("[升级日志] {}", m);
        logs2.lock().unwrap().push(m.to_string());
    }).expect("在线增量升级必须成功");

    println!("\n最终返回消息: {}", msg);
    assert_eq!(rel.tag_name, "v0.4.4");

    // 验证升级后 App 的签名严格通过！
    let cs = std::process::Command::new("/usr/bin/codesign")
        .arg("--verify").arg("--deep").arg("--strict").arg("/Applications/澄净.app")
        .output().unwrap();
    assert!(cs.status.success(), "升级后 /Applications/澄净.app codesign 验证失败: {}", String::from_utf8_lossy(&cs.stderr));

    // 验证本机 ~/.local/bin/fxclear CLI 也已升级为 v0.4.4 且能正常运行！
    let cli_out = std::process::Command::new(std::env::home_dir().unwrap().join(".local/bin/fxclear")).arg("--version").output().unwrap();
    let cli_txt = String::from_utf8_lossy(&cli_out.stdout).trim().to_string();
    println!("升级后 CLI 输出版本: {}", cli_txt);
    assert!(cli_txt.contains("0.4.4"), "升级后 CLI 版本必须为 0.4.4，实际: {}", cli_txt);
    println!("✓ 真实 GitHub 在线增量升级端到端测试全部通过！");
}
