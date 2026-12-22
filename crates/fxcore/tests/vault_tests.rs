use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fxcore::models::{RemovalAction, RemovalMode, PlannedItem};
use fxcore::removal::execute_removal;
use fxcore::vault::{list_vault_batches, restore_vault_batch, vault_root};

#[test]
fn vault_roundtrip_stores_and_restores_exact_paths() {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    // 放在 ~/Library/Application Support/fxClear 下保证与保险箱同一文件卷，rename 原子生效
    let home = std::env::home_dir().unwrap();
    let test_parent = home.join(format!("Library/Application Support/fxClear/.vault-test-src-{nanos}"));
    fs::create_dir_all(&test_parent).unwrap();

    let src1 = test_parent.join("cfg-dir");
    fs::create_dir_all(&src1).unwrap();
    fs::write(src1.join("hello.txt"), b"important content 123").unwrap();
    let src2 = test_parent.join("prefs.plist");
    fs::write(&src2, b"<plist>fake</plist>").unwrap();

    let planned = vec![
        PlannedItem {
            label: "测试配置目录".into(),
            action: RemovalAction::Path(src1.to_string_lossy().into_owned()),
            size_bytes: 22,
        },
        PlannedItem {
            label: "测试 plist".into(),
            action: RemovalAction::Path(src2.to_string_lossy().into_owned()),
            size_bytes: 18,
        },
    ];

    let cancel = Arc::new(AtomicBool::new(false));
    let report = execute_removal(&planned, RemovalMode::Vault, None, cancel, |_, _, _| {});
    assert_eq!(report.failed_count, 0, "入箱失败详情: {:?}", report.failures);
    assert_eq!(report.vault_stored_count, 2, "应有 2 项进入保险箱: {:?}", report);
    assert!(!src1.exists(), "原路径 src1 应该已被搬走");
    assert!(!src2.exists(), "原路径 src2 应该已被搬走");

    let batch_id = report.vault_batch_id.clone().expect("应该生成保险箱批次 ID");
    assert!(vault_root().join(&batch_id).join("manifest.json").is_file());
    assert!(list_vault_batches().iter().any(|b| b.id == batch_id), "保险箱批次应能在列表查到");

    // 执行还原
    let restore_rep = restore_vault_batch(&batch_id);
    assert_eq!(restore_rep.failed_count, 0, "还原失败详情: {:?}", restore_rep.failures);
    assert!(src1.join("hello.txt").is_file(), "还原后 src1/hello.txt 必须存在");
    assert_eq!(fs::read(src1.join("hello.txt")).unwrap(), b"important content 123");
    assert_eq!(fs::read(&src2).unwrap(), b"<plist>fake</plist>");
    assert!(!vault_root().join(&batch_id).exists(), "全部还原后保险箱批次目录应被清理");

    // 清理测试源目录
    let _ = fs::remove_dir_all(&test_parent);
}
