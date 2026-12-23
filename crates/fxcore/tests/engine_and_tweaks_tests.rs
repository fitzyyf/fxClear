use fxcore::docker_mgr::{is_safe_context_name, wrap_docker_command_for};
use fxcore::engine_residue::{is_valid_engine_resolver_file, scan_orphaned_engine_residues};
use fxcore::launch_tweaks::gatekeeper_global_switch_supported;

#[test]
fn docker_context_name_validation_blocks_default_and_traversal() {
    assert!(!is_safe_context_name(""));
    assert!(!is_safe_context_name("default")); // 默认 context 绝不删除
    assert!(!is_safe_context_name("../../etc"));
    assert!(!is_safe_context_name("kiri; rm -rf /"));
    assert!(is_safe_context_name("kiri"));
    assert!(is_safe_context_name("orbstack"));
    assert!(is_safe_context_name("colima-2"));
}

#[test]
fn wrap_docker_command_inserts_context_after_binary() {
    let cmd = wrap_docker_command_for(Some("kiri"), vec!["docker".into(), "image".into(), "prune".into(), "-f".into()]);
    assert_eq!(cmd, vec!["docker", "--context", "kiri", "image", "prune", "-f"]);
    // 未指定 context 时保持原命令不变
    let cmd2 = wrap_docker_command_for(None, vec!["docker".into(), "info".into()]);
    assert_eq!(cmd2, vec!["docker", "info"]);
}

#[test]
fn resolver_file_validation_strictly_limits_to_known_dns_files() {
    // 非 resolver 目录一律拒绝
    assert!(!is_valid_engine_resolver_file("/etc/hosts"));
    assert!(!is_valid_engine_resolver_file("/private/etc/resolver/"));
    assert!(!is_valid_engine_resolver_file("/private/etc/resolver/unknown-domain.local"));
    assert!(!is_valid_engine_resolver_file("/Users/test/kiri.local"));
    // 如果当前机器上真实存在 /private/etc/resolver/kiri.local 且是普通文件含 nameserver，应通过
    if std::path::Path::new("/private/etc/resolver/kiri.local").is_file() {
        assert!(is_valid_engine_resolver_file("/private/etc/resolver/kiri.local"));
    }
}

#[test]
fn orphaned_engine_scan_never_lists_installed_engines() {
    // 若 OrbStack.app 当前已安装，扫描结果绝不应包含 OrbStack 的任何目录
    let results = scan_orphaned_engine_residues();
    let orb_installed = std::path::Path::new("/Applications/OrbStack.app").exists();
    if orb_installed {
        for m in &results {
            assert_ne!(m.engine_name, "OrbStack", "OrbStack 仍在安装，绝不能把它的目录列为卸载残留");
        }
    }
    // 所有列出的路径项都不允许碰系统保护路径
    let guard = fxcore::safety::SafetyGuard::system_default();
    for m in &results {
        if !m.leftover.path.is_empty() {
            assert!(!guard.is_path_protected(&m.leftover.path), "引擎残留命中了受保护路径: {}", m.leftover.path);
        }
    }
}

#[test]
fn gatekeeper_support_probe_matches_macos15_plus_policy() {
    let supported = gatekeeper_global_switch_supported();
    // 读取系统大版本号，macOS >= 15 必须判定为不支持全局关闭
    let ver_out = std::process::Command::new("/usr/bin/sw_vers").arg("-productVersion").output().unwrap();
    let ver_str = String::from_utf8_lossy(&ver_out.stdout);
    let major: u32 = ver_str.trim().split('.').next().unwrap_or("14").parse().unwrap_or(14);
    if major >= 15 {
        assert!(!supported, "macOS {} 已不再支持全局关闭 Gatekeeper，探测函数必须返回 false", major);
    }
}

#[test]
fn privacy_quick_links_anchors_are_all_officially_valid() {
    let links = fxcore::macos::privacy_quick_links();
    assert!(links.len() >= 8);
    let official_valid = [
        "Privacy_AllFiles", "Privacy_AppBundles", "Privacy_Accessibility", "Privacy_ScreenCapture",
        "Privacy_Automation", "Privacy_Microphone", "Privacy_Camera", "Privacy_ListenEvent",
        "Privacy_FilesAndFolders", "Privacy_DevTools",
    ];
    for (_, anchor, _) in links {
        assert!(official_valid.contains(&anchor), "未知权限锚点: {anchor}");
    }
}
