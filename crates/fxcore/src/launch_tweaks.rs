use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::os::unix::fs::PermissionsExt;

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::safety::{home_dir, lexical_standardize, shell_quote};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchScope {
    UserAgent,
    GlobalAgent,
    SystemDaemon,
}

impl LaunchScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::UserAgent => "当前用户",
            Self::GlobalAgent => "所有用户后台",
            Self::SystemDaemon => "系统守护",
        }
    }
    pub fn domain_label(self) -> &'static str {
        match self {
            Self::UserAgent => "gui",
            Self::GlobalAgent => "gui",
            Self::SystemDaemon => "system",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchItem {
    pub label: String,
    pub plist_path: String,     // 当前所在路径（禁用时是保险箱中的路径）
    pub original_path: String,  // 启用时应在的路径
    pub program: String,
    pub scope: LaunchScope,
    pub is_enabled: bool,       // plist 位于 LaunchAgents/Daemons 目录即为启用状态
    pub is_loaded: bool,        // 当前 launchd 域是否已加载
    pub pid: Option<i32>,       // 正在运行的进程 PID
    pub run_at_load: bool,
    pub keep_alive: bool,
    pub needs_admin: bool,
    pub display_name: String,
}

fn disabled_root() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/DisabledLaunchItems")
}

pub fn list_launch_items(show_apple: bool) -> Vec<LaunchItem> {
    let h = home_dir();
    let uid = unsafe { libc::getuid() };

    // 一次性拿当前用户域已加载服务 PID 表（1 次子进程调用，毫秒级）
    let mut loaded_user: HashMap<String, Option<i32>> = HashMap::new();
    let ls_res = fsutil::run_process("/bin/launchctl", &["list"], 8);
    for line in ls_res.stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 3 {
            let pid = cols[0].parse::<i32>().ok();
            loaded_user.insert(cols[2].to_string(), pid);
        }
    }

    let dirs = [
        (h.join("Library/LaunchAgents").to_string_lossy().into_owned(), LaunchScope::UserAgent, true),
        ("/Library/LaunchAgents".to_string(), LaunchScope::GlobalAgent, false),
        ("/Library/LaunchDaemons".to_string(), LaunchScope::SystemDaemon, false),
    ];

    let mut out: Vec<LaunchItem> = Vec::new();
    for (dir, scope, _user_owned) in dirs {
        for f in fsutil::list_dir(&dir) {
            let ps = f.to_string_lossy().into_owned();
            if !ps.ends_with(".plist") {
                continue;
            }
            parse_launch_plist_item(&ps, scope, true, &loaded_user, uid, show_apple, &mut out);
        }
    }

    // 已禁用存放区的项目（可以一键恢复启用）
    let dis_root = disabled_root();
    if dis_root.is_dir() {
        for f in fsutil::list_dir(&dis_root.to_string_lossy()) {
            let name = f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if !name.ends_with(".plist") {
                continue;
            }
            // 文件名编码规则：{scope_code}__{label}.plist ；原始路径由 label 与 scope 推导
            let parts: Vec<&str> = name.splitn(2, "__").collect();
            if parts.len() != 2 {
                continue;
            }
            let (scope_code, fname) = (parts[0], parts[1]);
            let (scope, orig_path) = match scope_code {
                "u" => (LaunchScope::UserAgent, h.join(format!("Library/LaunchAgents/{fname}")).to_string_lossy().into_owned()),
                "g" => (LaunchScope::GlobalAgent, format!("/Library/LaunchAgents/{fname}")),
                "s" => (LaunchScope::SystemDaemon, format!("/Library/LaunchDaemons/{fname}")),
                _ => continue,
            };
            let pstr = f.to_string_lossy().into_owned();
            if let Some(mut it) = build_item_from_plist(&pstr, &orig_path, &fname, scope, false, &loaded_user, uid) {
                it.needs_admin = true; // 恢复启用涉及跨用户/系统目录权限，统一走管理员（用户级直接恢复免密）
                if scope == LaunchScope::UserAgent {
                    it.needs_admin = false;
                }
                if !show_apple && (it.label.starts_with("com.apple") || it.label.starts_with("apple.")) {
                    continue;
                }
                out.push(it);
            }
        }
    }

    out.sort_by(|a, b| a.scope.label().cmp(b.scope.label()).then(a.label.to_lowercase().cmp(&b.label.to_lowercase())));
    out
}

fn parse_launch_plist_item(
    plist_path: &str,
    scope: LaunchScope,
    is_enabled: bool,
    loaded_user: &HashMap<String, Option<i32>>,
    uid: u32,
    show_apple: bool,
    out: &mut Vec<LaunchItem>,
) {
    let fname = Path::new(plist_path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(item) = build_item_from_plist(plist_path, plist_path, &fname, scope, is_enabled, loaded_user, uid) {
        if !show_apple && (item.label.starts_with("com.apple") || item.label.starts_with("apple.")) {
            return;
        }
        out.push(item);
    }
}

fn build_item_from_plist(
    plist_path: &str,
    orig_path: &str,
    fname: &str,
    scope: LaunchScope,
    is_enabled: bool,
    loaded_user: &HashMap<String, Option<i32>>,
    _uid: u32,
) -> Option<LaunchItem> {
    let dict = fsutil::read_plist_dict(plist_path);
    let label = dict.as_ref()
        .and_then(|d| d.get("Label"))
        .and_then(|v| v.as_string())
        .map(|s| s.to_string())
        .unwrap_or_else(|| fname.trim_end_matches(".plist").to_string());
    if !SafetyGuardLite::is_safe_label(&label) {
        return None;
    }

    let mut program = String::new();
    if let Some(d) = &dict {
        if let Some(p) = d.get("Program").and_then(|v| v.as_string()) {
            program = p.to_string();
        } else if let Some(arr) = d.get("ProgramArguments").and_then(|v| v.as_array()) {
            program = arr.iter().filter_map(|x| x.as_string()).take(2).collect::<Vec<_>>().join(" ");
        }
    }

    let run_at_load = dict.as_ref().and_then(|d| d.get("RunAtLoad")).and_then(|v| v.as_boolean()).unwrap_or(false);
    let keep_alive = dict.as_ref().and_then(|d| d.get("KeepAlive")).and_then(|v| v.as_boolean()).unwrap_or(false);

    let mut is_loaded = false;
    let mut pid = None;
    if scope == LaunchScope::UserAgent {
        if let Some(p) = loaded_user.get(&label) {
            is_loaded = true;
            pid = *p;
        }
    } else if is_enabled {
        let target = format!("{}/{}", scope.domain_label(), label);
        let r = fsutil::run_process("/bin/launchctl", &["print", &target], 2);
        is_loaded = r.ok();
    }

    let display_name = humanize_label(&label);
    Some(LaunchItem {
        label,
        plist_path: plist_path.to_string(),
        original_path: orig_path.to_string(),
        program,
        scope,
        is_enabled,
        is_loaded,
        pid,
        run_at_load,
        keep_alive,
        needs_admin: scope != LaunchScope::UserAgent,
        display_name,
    })
}

struct SafetyGuardLite;
impl SafetyGuardLite {
    fn is_safe_label(s: &str) -> bool {
        !s.is_empty() && s.len() <= 200 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    }
}

fn humanize_label(label: &str) -> String {
    let parts: Vec<&str> = label.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        parts[1..].join(".")
    } else {
        label.to_string()
    }
}

fn scope_code(s: LaunchScope) -> &'static str {
    match s {
        LaunchScope::UserAgent => "u",
        LaunchScope::GlobalAgent => "g",
        LaunchScope::SystemDaemon => "s",
    }
}

fn run_admin_shell_batch(script_lines: &[String]) -> Result<(), String> {
    if script_lines.is_empty() {
        return Ok(());
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let script_path = format!("/tmp/fxc-sys-{}-{}.sh", std::process::id(), nanos);
    let script = format!("#!/bin/sh\nset -e\n{}\n", script_lines.join("\n"));
    fs::write(&script_path, script).map_err(|e| e.to_string())?;
    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));
    let osa = format!("do shell script \"/bin/sh {}\" with administrator privileges", shell_quote(&script_path));
    let res = fsutil::run_process("/usr/bin/osascript", &["-e", &osa], 240);
    let _ = fs::remove_file(&script_path);
    if res.ok() {
        Ok(())
    } else {
        let err = format!("{} {}", res.stderr, res.stdout);
        if err.contains("-128") || err.to_lowercase().contains("canceled") {
            Err("管理员密码输入已取消，未修改任何系统项目".into())
        } else {
            Err(format!("系统命令执行失败：{}", err.trim().chars().take(220).collect::<String>()))
        }
    }
}

pub fn set_launch_enabled(item: &LaunchItem, enable: bool) -> Result<String, String> {
    let dis_dir = disabled_root();
    fs::create_dir_all(&dis_dir).map_err(|e| e.to_string())?;
    let uid = unsafe { libc::getuid() };

    if enable {
        if item.is_enabled {
            return Ok(format!("{} 已经是启用状态", item.label));
        }
        let target_plist = lexical_standardize(&item.original_path);
        let orig_parent = target_plist.parent().unwrap_or(Path::new("/"));
        if !orig_parent.is_dir() {
            fs::create_dir_all(orig_parent).map_err(|e| format!("创建启动目录失败: {e}"))?;
        }

        let domain_target = if item.scope == LaunchScope::SystemDaemon { "system".to_string() } else { format!("gui/{uid}") };
        if item.needs_admin {
            let mut lines = vec![
                format!("/bin/mv {} {}", shell_quote(&item.plist_path), shell_quote(&target_plist.to_string_lossy())),
                format!("/usr/sbin/chown root:wheel {}", shell_quote(&target_plist.to_string_lossy())),
                format!("/bin/chmod 644 {}", shell_quote(&target_plist.to_string_lossy())),
            ];
            lines.push(format!("/bin/launchctl enable {}/{} >/dev/null 2>&1 || true", domain_target, item.label));
            // 启动加载（若已加载则改用 kickstart 重启，返回非零时不吞错掩盖在 bootout 后重试）
            lines.push(format!("/bin/launchctl bootstrap {} {} >/dev/null 2>&1 || ( /bin/launchctl bootout {}/{} >/dev/null 2>&1 ; /bin/launchctl bootstrap {} {} )",
                domain_target, shell_quote(&target_plist.to_string_lossy()), domain_target, item.label, domain_target, shell_quote(&target_plist.to_string_lossy())));
            run_admin_shell_batch(&lines)?;
        } else {
            fs::rename(&item.plist_path, &target_plist).map_err(|e| format!("移动 plist 恢复原目录失败: {e}"))?;
            run_domain_cmd(&["enable", &format!("gui/{}/{}", uid, item.label)]);
            let bs = run_domain_cmd(&["bootstrap", &format!("gui/{uid}"), &target_plist.to_string_lossy()]);
            if !bs.ok() {
                // 若因为已存在同名 service（比如 system 残留）导致 bootstrap 报 5，先 bootout 再 bootstrap 一次；若仍失败，搬回原备份位置不弄丢文件
                let _ = run_domain_cmd(&["bootout", &format!("gui/{}/{}", uid, item.label)]);
                let bs2 = run_domain_cmd(&["bootstrap", &format!("gui/{uid}"), &target_plist.to_string_lossy()]);
                if !bs2.ok() {
                    // 回滚搬移，避免 plist 移走了但加载失败让用户找不到
                    let _ = fs::rename(&target_plist, &item.plist_path);
                    return Err(format!("加载服务 {} 失败（已自动恢复原禁用位置，未丢失配置）：{}", item.label, bs2.stderr.trim().chars().take(160).collect::<String>()));
                }
            }
        }
        return Ok(format!("已恢复启用 {}（已加载到后台服务）", item.label));
    } else {
        // 禁用：先 bootout 卸载正在运行的服务，再把 plist 移到保险库存放目录（保留原位置可恢复）
        let mut lines = Vec::new();
        let domain = if item.scope == LaunchScope::SystemDaemon { "system".to_string() } else { format!("gui/{uid}") };
        let bootout = format!("/bin/launchctl bootout {}/{} >/dev/null 2>&1 || true", domain, shell_quote(&item.label));

        let fname = Path::new(&item.original_path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| format!("{}.plist", item.label));
        let dest = dis_dir.join(format!("{}__{}", scope_code(item.scope), fname));
        let dest_s = dest.to_string_lossy().into_owned();

        if item.needs_admin {
            lines.push(bootout);
            lines.push(format!("/bin/mv {} {}", shell_quote(&item.plist_path), shell_quote(&dest_s)));
            lines.push(format!("/usr/sbin/chown {}:staff {}", shell_quote(&uid.to_string()), shell_quote(&dest_s)));
            run_admin_shell_batch(&lines)?;
        } else {
            let _ = fsutil::run_process("/bin/launchctl", &["bootout", &format!("gui/{uid}/{}", item.label)], 8);
            fs::rename(&item.plist_path, &dest).map_err(|e| format!("移入禁用目录失败: {e}"))?;
        }
        return Ok(format!("已禁用 {}（已停止运行并移出启动目录，随时可恢复）", item.label));
    }
}

fn run_domain_cmd(args: &[&str]) -> fsutil::ProcessResult {
    fsutil::run_process("/bin/launchctl", args, 8)
}

pub fn restart_launch_now(item: &LaunchItem) -> Result<String, String> {
    let uid = unsafe { libc::getuid() };
    let domain = if item.scope == LaunchScope::SystemDaemon { "system".to_string() } else { format!("gui/{uid}") };
    let bootout = format!("/bin/launchctl bootout {}/{} >/dev/null 2>&1 || true", domain, shell_quote(&item.label));
    let bootstrap = format!("/bin/launchctl bootstrap {} {} >/dev/null 2>&1 || true", domain, shell_quote(&item.original_path));
    if item.needs_admin {
        run_admin_shell_batch(&[bootout, bootstrap])?;
        Ok(format!("已重启后台服务 {}", item.label))
    } else {
        run_domain_cmd(&["kickstart", "-k", &format!("gui/{uid}/{}", item.label)]);
        if !item.is_loaded {
            let _ = fsutil::run_process("/bin/launchctl", &["bootstrap", &format!("gui/{uid}"), &item.original_path], 8);
        }
        Ok(format!("已重启用户后台任务 {}", item.label))
    }
}

// ==================== 隐藏系统开关 ====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleDomain {
    BoolKey { domain: &'static str, key: &'static str, restart_target: Option<&'static str>, default_true: bool },
}

#[derive(Debug, Clone)]
pub struct SimpleToggle {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub is_on: bool,
    pub category: &'static str,
}

fn read_defaults_bool(domain: &str, key: &str, default_when_missing: bool) -> bool {
    let res = fsutil::run_process("/usr/bin/defaults", &["read", domain, key], 5);
    if !res.ok() {
        return default_when_missing;
    }
    matches!(res.stdout.trim(), "1" | "true" | "TRUE" | "yes" | "YES")
}

const AX_TOGGLE_ID: &str = "ax-hide-menu-indicator";
const AX_AGENT_BUNDLE: &str = "com.apple.accessibility.AXVisualSupportAgent";
const AX_STATUS_ITEM_KEY: &str = "NSStatusItem VisibleCC Item-0";
const LIVE_ACTIVITY_DOMAIN: &str = "com.apple.liveactivitiesd";

struct TempFileGuard(PathBuf);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 从 `defaults read ... AppAuthorizationRecords` 的 ASCII plist 输出中取本 Bundle 的整数记录。
fn parse_ax_auth_record_value(out: &str) -> Option<i64> {
    out.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        if k.trim().trim_matches('"') != AX_AGENT_BUNDLE {
            return None;
        }
        v.trim().trim_end_matches(';').trim().parse::<i64>().ok()
    })
}

fn ax_auth_record_value() -> Option<i64> {
    let r = fsutil::run_process("/usr/bin/defaults", &["read", LIVE_ACTIVITY_DOMAIN, "AppAuthorizationRecords"], 5);
    if !r.ok() {
        return None;
    }
    parse_ax_auth_record_value(&r.stdout)
}

fn ax_status_item_hidden() -> bool {
    let r = fsutil::run_process("/usr/bin/defaults", &["-currentHost", "read", AX_AGENT_BUNDLE, AX_STATUS_ITEM_KEY], 5);
    r.ok() && matches!(r.stdout.trim(), "0" | "false" | "FALSE")
}

fn ax_indicator_hidden_now() -> bool {
    ax_auth_record_value() == Some(0) && ax_status_item_hidden()
}

/// 隐藏/恢复 AXVisualSupportAgent「系统与 App 保护覆盖」实时活动与菜单栏图标。
/// 纯用户偏好写入（SIP 保护进程无需也不允许重启，系统自行监听偏好变更）；
/// 恢复时只删本 Bundle 的子键，绝不清空其他 App 的 AppAuthorizationRecords 记录。
fn set_ax_menu_bar_indicator_hidden(hide: bool) -> Result<String, String> {
    if hide {
        let r1 = fsutil::run_process(
            "/usr/bin/defaults",
            &["write", LIVE_ACTIVITY_DOMAIN, "AppAuthorizationRecords", "-dict-add", AX_AGENT_BUNDLE, "-int", "0"],
            8,
        );
        if !r1.ok() {
            return Err(format!("隐藏菜单栏提示失败（实时活动授权写入失败）：{}", r1.stderr.trim()));
        }
        let r2 = fsutil::run_process(
            "/usr/bin/defaults",
            &["-currentHost", "write", AX_AGENT_BUNDLE, AX_STATUS_ITEM_KEY, "-bool", "false"],
            8,
        );
        if !r2.ok() {
            return Err(format!("隐藏菜单栏提示失败（状态栏图标偏好写入失败）：{}", r2.stderr.trim()));
        }
        if ax_indicator_hidden_now() {
            return Ok("已隐藏「系统与 App 保护覆盖」实时活动与菜单栏图标（拨回开关即可恢复默认）".into());
        }
        return Err("隐藏菜单栏提示失败：偏好回读未生效".into());
    }

    if ax_auth_record_value().is_some() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = std::env::temp_dir().join(format!("fxclear-la-{}-{nanos}.plist", std::process::id()));
        let _cleanup = TempFileGuard(tmp_path.clone());
        let tmp_str = tmp_path.to_string_lossy().to_string();

        let exp = fsutil::run_process("/usr/bin/defaults", &["export", LIVE_ACTIVITY_DOMAIN, &tmp_str], 8);
        if !exp.ok() {
            return Err(format!("恢复默认失败（导出实时活动配置失败）：{}", exp.stderr.trim()));
        }
        let del_cmd = format!("Delete :AppAuthorizationRecords:{AX_AGENT_BUNDLE}");
        let _ = fsutil::run_process("/usr/libexec/PlistBuddy", &["-c", &del_cmd, &tmp_str], 5);

        let rest = fsutil::run_process("/usr/libexec/PlistBuddy", &["-c", "Print :AppAuthorizationRecords", &tmp_str], 5);
        let has_other_entries = rest.ok() && rest.stdout.lines().any(|l| l.contains(" = "));
        if has_other_entries {
            let imp = fsutil::run_process("/usr/bin/defaults", &["import", LIVE_ACTIVITY_DOMAIN, &tmp_str], 8);
            if !imp.ok() {
                return Err(format!("恢复默认失败（写回实时活动配置失败）：{}", imp.stderr.trim()));
            }
        } else {
            let _ = fsutil::run_process("/usr/bin/defaults", &["delete", LIVE_ACTIVITY_DOMAIN, "AppAuthorizationRecords"], 5);
        }
    }

    let _ = fsutil::run_process(
        "/usr/bin/defaults",
        &["-currentHost", "delete", AX_AGENT_BUNDLE, AX_STATUS_ITEM_KEY],
        5,
    );

    if ax_auth_record_value().is_none() && !ax_status_item_hidden() {
        Ok("已恢复「系统与 App 保护覆盖」实时活动与菜单栏图标默认显示".into())
    } else {
        Err("恢复默认失败：部分系统偏好未清除".into())
    }
}

pub fn list_simple_toggles() -> Vec<SimpleToggle> {
    let specs: &[(&str, &str, &str, &str, &str, bool, Option<&str>, &str)] = &[
        ("finder-hidden", "Finder 显示隐藏文件", "显示以 . 开头的隐藏文件/文件夹（再按 Command+Shift+. 也可临时切换）", "com.apple.finder", "AppleShowAllFiles", false, Some("Finder"), "Finder 与桌面"),
        ("finder-ext", "Finder 显示文件扩展名", "始终显示 .txt .app .png 等扩展名后缀", "com.apple.finder", "AppleShowAllExtensions", false, Some("Finder"), "Finder 与桌面"),
        ("finder-hdd", "桌面显示内置硬盘图标", "在桌面直接显示 Macintosh HD 内置磁盘图标", "com.apple.finder", "ShowHardDrivesOnDesktop", false, Some("Finder"), "Finder 与桌面"),
        ("finder-ext-disk", "桌面显示外接磁盘与 U 盘", "接入 U 盘/移动硬盘时直接在桌面出现图标", "com.apple.finder", "ShowExternalHardDrivesOnDesktop", true, Some("Finder"), "Finder 与桌面"),
        ("dock-autohide", "Dock 栏自动隐藏", "鼠标移开时自动收起底部 Dock，扩大可用屏幕空间", "com.apple.dock", "autohide", false, Some("Dock"), "Dock 栏"),
        ("dock-recents", "Dock 显示最近使用的应用", "默认开启；关闭后 Dock 右侧不再自动冒出最近打开的软件", "com.apple.dock", "show-recents", true, Some("Dock"), "Dock 栏"),
        ("safari-dev", "Safari 开发菜单", "开启后 Safari 菜单栏出现「开发」菜单，可查看网页源码/调试", "com.apple.Safari", "IncludeDevelopMenu", false, None, "其他应用"),
        ("screenshot-shadow", "截图不带窗口阴影", "开启后 Cmd+Shift+4 窗口截图周围不再带一圈灰色阴影边框", "com.apple.screencapture", "disable-shadow", false, Some("SystemUIServer"), "其他应用"),
        ("ns-recent-docs", "菜单「最近使用的项目」清空", "隐藏系统「  → 最近使用的项目 」列表里的历史文件（关=0）", "NSGlobalDomain", "NSRecentDocumentsLimit", true, None, "其他应用"),
    ];
    let mut out: Vec<SimpleToggle> = specs.iter().map(|(id, title, detail, dom, key, def_true, _restart, cat)| {
        let mut is_on = read_defaults_bool(dom, key, *def_true);
        if *id == "ns-recent-docs" {
            // 特殊：NSRecentDocumentsLimit 非 0 表示显示最近项目
            is_on = fsutil::run_process("/usr/bin/defaults", &["read", dom, key], 5).stdout.trim().parse::<i32>().unwrap_or(10) != 0;
        }
        SimpleToggle {
            id: id.to_string(),
            title: title.to_string(),
            detail: detail.to_string(),
            is_on,
            category: cat,
        }
    }).collect();
    out.push(SimpleToggle {
        id: AX_TOGGLE_ID.to_string(),
        title: "隐藏「系统与 App 保护覆盖」菜单栏提示".into(),
        detail: "同时关闭 AXVisualSupportAgent 实时活动胶囊与菜单栏图标（屏幕共享/辅助功能覆盖时出现）；拨回关闭即恢复默认".into(),
        is_on: ax_indicator_hidden_now(),
        category: "菜单栏与实时活动",
    });
    out
}

pub fn apply_simple_toggle(id: &str, on: bool) -> Result<String, String> {
    let specs: &[(&str, &str, &str, bool, Option<&str>)] = &[
        ("finder-hidden", "com.apple.finder", "AppleShowAllFiles", false, Some("Finder")),
        ("finder-ext", "com.apple.finder", "AppleShowAllExtensions", false, Some("Finder")),
        ("finder-hdd", "com.apple.finder", "ShowHardDrivesOnDesktop", false, Some("Finder")),
        ("finder-ext-disk", "com.apple.finder", "ShowExternalHardDrivesOnDesktop", false, Some("Finder")),
        ("dock-autohide", "com.apple.dock", "autohide", false, Some("Dock")),
        ("dock-recents", "com.apple.dock", "show-recents", false, Some("Dock")),
        ("safari-dev", "com.apple.Safari", "IncludeDevelopMenu", false, None),
        ("screenshot-shadow", "com.apple.screencapture", "disable-shadow", false, Some("SystemUIServer")),
    ];
    for (sid, dom, key, _d, restart) in specs {
        if *sid == id {
            let v = if on { "true" } else { "false" };
            let r = fsutil::run_process("/usr/bin/defaults", &["write", dom, key, "-bool", v], 8);
            if !r.ok() {
                return Err(format!("defaults write 失败: {}", r.stderr.trim()));
            }
            if let Some(t) = restart {
                let _ = fsutil::run_process("/usr/bin/killall", &[t], 5);
            }
            let extra = if *restart == None { "（重新打开对应 App 后生效）" } else { "" };
            return Ok(format!("已{}「{}」{}", if on { "开启" } else { "关闭" }, id, extra));
        }
    }
    if id == AX_TOGGLE_ID {
        return set_ax_menu_bar_indicator_hidden(on);
    }
    if id == "ns-recent-docs" {
        let v = if on { "10" } else { "0" };
        let r = fsutil::run_process("/usr/bin/defaults", &["write", "NSGlobalDomain", "NSRecentDocumentsLimit", "-int", v], 8);
        if r.ok() {
            return Ok("已更新「最近使用的项目」设置（重新打开菜单或注销后生效）".into());
        }
        return Err(r.stderr);
    }
    if id == "tap-to-click" {
        let v = if on { "1" } else { "0" };
        let r = fsutil::run_process("/usr/bin/defaults", &["write", "NSGlobalDomain", "com.apple.mouse.tapBehavior", "-int", v], 8);
        if r.ok() {
            return Ok("触控板轻点点击偏好已写入（注销并重新登录后全局完全生效）".into());
        }
        return Err(r.stderr);
    }
    Err(format!("未知开关: {id}"))
}

pub fn gatekeeper_allow_anywhere() -> bool {
    let r = fsutil::run_process("/usr/sbin/spctl", &["--master-status"], 5);
    r.stdout.to_lowercase().contains("disabled")
}

/// 检测当前 macOS 是否仍支持全局关闭 Gatekeeper（「允许任何来源」）。
/// macOS 15 Sequoia 起 Apple 已废弃 spctl --master-disable / --global-disable。
pub fn gatekeeper_global_switch_supported() -> bool {
    let r = fsutil::run_process("/usr/sbin/spctl", &["--disable-status"], 5);
    let combined = format!("{}{}", r.stdout, r.stderr);
    if combined.to_lowercase().contains("not available") || combined.to_lowercase().contains("no longer supported") {
        return false;
    }
    let help = fsutil::run_process("/usr/sbin/spctl", &["-h"], 4);
    let h = format!("{}{}", help.stdout, help.stderr);
    h.contains("--global-disable") || h.contains("--master-disable")
}

/// 检查指定 App 是否带有 Gatekeeper 隔离属性（com.apple.quarantine）
pub fn app_has_quarantine(app_path: &str) -> bool {
    if !app_path.ends_with(".app") { return false; }
    let r = fsutil::run_process("/usr/bin/xattr", &["-p", "com.apple.quarantine", app_path], 5);
    r.ok() && !r.stdout.trim().is_empty()
}

/// 扫描常见下载/安装目录下带有隔离属性、尚未放行的 App（供用户一键解除隔离放行）
pub fn list_quarantined_apps() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let home = home_dir();
    let dirs = [
        home.join("Downloads"),
        home.join("Desktop"),
        home.join("Applications"),
        std::path::PathBuf::from("/Applications"),
    ];
    for d in dirs {
        for f in fsutil::list_dir(&d.to_string_lossy()) {
            let ps = f.to_string_lossy().into_owned();
            if !ps.ends_with(".app") || !seen.insert(ps.clone()) { continue; }
            if app_has_quarantine(&ps) {
                let name = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(ps.clone());
                out.push((name, ps));
            }
        }
    }
    out
}

/// 为单个指定 App 解除 Gatekeeper 隔离属性（等效于右键「打开」或隐私设置中点「仍要打开」，在新版 macOS 上完全有效）
pub fn dequarantine_single_app(app_path: &str) -> Result<String, String> {
    let std = lexical_standardize(app_path);
    let p = std.to_string_lossy().into_owned();
    if !p.ends_with(".app") || !Path::new(&p).is_dir() {
        return Err(format!("目标不是一个有效的 .app 应用包：{p}"));
    }
    if p.starts_with("/System/") || p.starts_with("/usr/") {
        return Err("不允许修改系统目录中应用的隔离属性".into());
    }
    if !app_has_quarantine(&p) {
        return Ok(format!("「{}」本来就没有隔离标记，可以直接正常打开", Path::new(&p).file_stem().map(|s| s.to_string_lossy()).unwrap_or_default()));
    }

    // 先以当前用户权限尝试移除（自己下载的 App 属主就是当前用户，无需密码！）
    let r1 = fsutil::run_process("/usr/bin/xattr", &["-d", "-r", "com.apple.quarantine", &p], 30);
    let _ = r1;
    if !app_has_quarantine(&p) {
        return Ok(format!("已成功为「{}」解除隔离属性！现在直接双击即可正常打开，无需再去系统设置放行。", Path::new(&p).file_stem().map(|s| s.to_string_lossy()).unwrap_or_default()));
    }

    // 若属主为 root 等原因导致用户态无权修改，弹一次管理员密码执行
    run_admin_shell_batch(&[format!("/usr/bin/xattr -dr com.apple.quarantine {}", shell_quote(&p))])?;
    if app_has_quarantine(&p) {
        Err("隔离属性移除后仍存在（可能受文件系统保护），请尝试右键点击 App 选择「打开」".into())
    } else {
        Ok(format!("已通过管理员权限为「{}」解除隔离属性，现在可以直接双击打开！", Path::new(&p).file_stem().map(|s| s.to_string_lossy()).unwrap_or_default()))
    }
}

pub fn set_gatekeeper_allow_anywhere(allow: bool) -> Result<String, String> {
    if allow && !gatekeeper_global_switch_supported() {
        return Err("当前 macOS 版本（15 及以上）已禁止全局开启「任何来源」（Apple 已移除 spctl --master-disable 功能）。请使用下方的「为指定 App 解除隔离放行」，只对信任的软件单独放行更安全。".into());
    }
    let flag = if allow { "--master-disable" } else { "--master-enable" };
    run_admin_shell_batch(&[format!("/usr/sbin/spctl {} && /usr/sbin/spctl --status", flag)])?;
    Ok(if allow {
        "已开启「任何来源」App 允许安装（Gatekeeper 已放宽，请仅安装可信来源软件）".into()
    } else {
        "已恢复 Gatekeeper 默认保护（仅允许 App Store 与已认证开发者）".into()
    })
}

pub fn is_dark_mode() -> bool {
    fsutil::run_process("/usr/bin/defaults", &["read", "NSGlobalDomain", "AppleInterfaceStyle"], 5).stdout.trim() == "Dark"
}

pub fn set_dark_mode(dark: bool) -> Result<(), String> {
    let on_off = if dark { "true" } else { "false" };
    let script = format!("tell application \"System Events\" to tell appearance preferences to set dark mode to {}", on_off);
    let r = fsutil::run_process("/usr/bin/osascript", &["-e", &script], 10);
    if r.ok() { Ok(()) } else { Err(r.stderr.trim().to_string()) }
}

/// 系统强调色 AppleAccentColor 数值映射
pub fn accent_color_index() -> i32 {
    fsutil::run_process("/usr/bin/defaults", &["read", "NSGlobalDomain", "AppleAccentColor"], 5).stdout.trim().parse::<i32>().unwrap_or(0)
}

pub fn set_accent_color_index(idx: i32) -> Result<(), String> {
    if !(-3..=6).contains(&idx) { return Err("无效的强调色编号".into()); }
    let v = idx.to_string();
    let r = fsutil::run_process("/usr/bin/defaults", &["write", "NSGlobalDomain", "AppleAccentColor", "-int", &v], 8);
    if r.ok() {
        // 通知偏好变更让系统刷新（未完全生效的窗口重开应用即可）
        let _ = fsutil::run_process("/usr/bin/killall", &["cfprefsd"], 5);
        Ok(())
    } else {
        Err(r.stderr)
    }
}

pub fn system_overview() -> (String, String) {
    let csr = fsutil::run_process("/usr/bin/csrutil", &["status"], 5).stdout.trim().to_string();
    let gk = fsutil::run_process("/usr/sbin/spctl", &["--status"], 5).stdout.trim().to_string();
    (csr, gk)
}

#[cfg(test)]
mod simple_toggle_tests {
    use super::*;

    #[test]
    fn ax_auth_record_parser_handles_quoted_unquoted_and_missing() {
        assert_eq!(parse_ax_auth_record_value("{\n    \"com.apple.accessibility.AXVisualSupportAgent\" = 0;\n}"), Some(0));
        assert_eq!(parse_ax_auth_record_value("{\n    com.apple.accessibility.AXVisualSupportAgent = 1;\n    \"com.other\" = 0;\n}"), Some(1));
        assert_eq!(parse_ax_auth_record_value("{\n    \"com.other\" = 0;\n}"), None);
        assert_eq!(parse_ax_auth_record_value("{\n}"), None);
    }

    #[test]
    fn ax_menu_indicator_toggle_listed_readonly() {
        let list = list_simple_toggles();
        let tg = list.iter().find(|t| t.id == AX_TOGGLE_ID).expect("应列出菜单栏实时活动开关");
        assert_eq!(tg.category, "菜单栏与实时活动");
        assert_eq!(tg.is_on, ax_indicator_hidden_now());
    }
}
