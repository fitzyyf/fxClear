use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fxcore::app_inventory::list_installed_apps;
use fxcore::dev_cleaner::list_dev_items;
use fxcore::leftover_scanner::scan_leftovers;
use fxcore::models::{DevGroup, RemovalAction, ScanOptions};
use fxcore::orphan_scanner::scan_orphans;
use fxcore::safety::{home_dir, SafetyGuard};

#[test]
fn dev_items_never_touch_credentials_or_unmarked_runtimes() {
    let home = home_dir();
    let items = list_dev_items();
    let forbidden = [
        home.join(".ssh"),
        home.join(".gnupg"),
        home.join(".gradle/gradle.properties"),
        home.join(".npmrc"),
        home.join(".aws/credentials"),
        home.join(".kube/config"),
    ];
    for it in &items {
        assert!(!it.paths.is_empty() || it.command.is_some() || !it.enabled, "空清理项不应出现: {}", it.id);
        for p in &it.paths {
            let pb = std::path::Path::new(p);
            for f in &forbidden {
                assert!(pb != f && !pb.starts_with(f), "{} 不允许包含受保护凭证路径 {}", it.id, p);
            }
            assert_ne!(pb, home.join(".gradle"), "不能清理整个 .gradle 目录以免伤到 gradle.properties");
            assert_ne!(pb, home, "任何清理项都不得指向主目录根");
            assert_ne!(pb, home.join("Library"), "任何清理项都不得指向 ~/Library 根");
        }
        if it.group == DevGroup::SdkRuntime && it.id.starts_with("nvm-") || it.id.starts_with("pyenv-") || it.id.starts_with("jdk-") {
            assert!(!it.default_selected, "运行时版本 {} 必须默认不勾选", it.id);
        }
    }
}

#[test]
fn real_app_scans_never_cross_safety_boundary_or_duplicate() {
    let apps = list_installed_apps(false);
    let targets: Vec<_> = ["Shottr", "winc", "OrbStack"]
        .iter()
        .filter_map(|name| apps.iter().find(|a| a.name.eq_ignore_ascii_case(name) || a.path.contains(name)).cloned())
        .take(2)
        .collect();
    assert!(!targets.is_empty(), "本机至少应找到 Shottr / winc / OrbStack 之一");

    let guard = SafetyGuard::system_default();
    for t in targets {
        let cancel = Arc::new(AtomicBool::new(false));
        let items = scan_leftovers(&t, ScanOptions { deep: true, use_spotlight: false }, cancel, |_, _, _| {});
        assert!(items.iter().any(|i| i.path.ends_with(".app") || matches!(i.action, RemovalAction::Command(_))), "应找到应用本体");

        let mut paths: Vec<&str> = Vec::new();
        for it in &items {
            assert!(it.confidence > 0.0 && it.confidence <= 1.0);
            assert!(!it.reason.is_empty(), "每一项都必须给出匹配原因");
            match &it.action {
                RemovalAction::Path(p) => {
                    assert!(!guard.is_path_protected(p), "扫描产出了受保护路径: {p}");
                    assert!(!p.ends_with("/.ssh") && !p.ends_with("/.gnupg"));
                    if !t.is_apple_test() {
                        let lower = p.to_ascii_lowercase();
                        if let Some(name) = std::path::Path::new(p).file_name().map(|s| s.to_string_lossy().to_lowercase()) {
                            assert!(!name.starts_with("com.apple"), "非 Apple 应用不能匹配 Apple 文件: {name}");
                        }
                        let _ = lower;
                    }
                    paths.push(p.as_str());
                }
                RemovalAction::PkgutilForget(id) => {
                    assert!(SafetyGuard::is_valid_pkg_identifier(id));
                }
                RemovalAction::Command(cmd) => {
                    assert!(!cmd.is_empty());
                }
                RemovalAction::DockRemove(p) => {
                    assert!(p.ends_with(".app"));
                }
            }
        }
        // 祖先-子孙去重验证
        for p in &paths {
            for other in &paths {
                if p != other {
                    assert!(!other.starts_with(&format!("{p}/")), "出现未折叠的子路径 {other}（父路径 {p} 已包含）");
                }
            }
        }
    }
}

trait AppleTest {
    fn is_apple_test(&self) -> bool;
}
impl AppleTest for fxcore::models::AppTarget {
    fn is_apple_test(&self) -> bool {
        self.bundle_id.starts_with("com.apple")
    }
}

#[test]
fn orphan_scan_produces_only_sane_candidates() {
    let cancel = Arc::new(AtomicBool::new(false));
    let items = scan_orphans(cancel, |_, _| {});
    let guard = SafetyGuard::system_default();
    for it in &items {
        let lower = it.name.to_lowercase();
        assert!(!lower.starts_with("com.apple") && !lower.starts_with("apple."));
        match &it.action {
            fxcore::models::RemovalAction::Path(p) => {
                assert!(!guard.is_path_protected(p), "孤儿文件包含受保护路径: {}", p);
            }
            fxcore::models::RemovalAction::PkgutilForget(id) => {
                assert!(SafetyGuard::is_valid_pkg_identifier(id));
                assert!(it.path.is_empty(), "回执账本项绝不混入文件路径");
            }
            _ => panic!("孤儿残留包含意外动作类型"),
        }
        assert!(it.confidence >= 0.5 && it.confidence <= 1.0);
        assert!(it.verdict <= 2);
        assert!(!it.plain_what.is_empty(), "每一项都必须有人话解释");
        // 铁证推荐项（verdict == 0）必须指向已不存在文件或非空壳以外的安全残留，绝不指向现存可执行程序
        if it.verdict == 0 && it.path.ends_with(".plist") {
            assert!(fxcore::fsutil::exists_no_follow(&it.path), "plist 本身必须还在磁盘上才谈得上清理");
            if let Some(dict) = fxcore::fsutil::read_plist_dict(&it.path) {
                if !dict.is_empty() {
                    if let Some(prog) = dict.get("Program").and_then(|v| v.as_string()) {
                        assert!(!fxcore::fsutil::exists_no_follow(prog), "verdict=0 的启动项指向的程序竟然还在运行路径上: {prog}");
                    }
                }
            }
        }
    }
}
