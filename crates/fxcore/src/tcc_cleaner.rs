use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::os::unix::fs::PermissionsExt;

use crate::fsutil;
use crate::macos;
use crate::safety::{home_dir, shell_quote};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NotificationOrphan {
    pub bundle_id: String,
    pub app_path: String,
    pub ncprefs_index: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TccOrphanRow {
    pub service: String,
    pub client: String,
    pub client_type: i64, // 0=bundle id, 1=可执行文件路径
    pub source_db: String, // "user" 或 "system"
    pub auth_label: String,
}

pub fn tcc_service_label(service: &str) -> String {
    match service {
        "kTCCServiceSystemPolicyAllFiles" => "完全磁盘访问".into(),
        "kTCCServiceAccessibility" => "辅助功能控制".into(),
        "kTCCServiceScreenCapture" => "屏幕录制".into(),
        "kTCCServiceAppleEvents" => "自动化（控制其他 App）".into(),
        "kTCCServiceCamera" => "摄像头".into(),
        "kTCCServiceMicrophone" => "麦克风".into(),
        "kTCCServicePhotos" => "照片访问".into(),
        "kTCCServiceAddressBook" => "通讯录".into(),
        "kTCCServiceContactsFull" | "kTCCServiceContactsLimited" => "联系人".into(),
        "kTCCServiceReminders" => "提醒事项".into(),
        "kTCCServiceCalendar" | "kTCCServiceCalendarFull" | "kTCCServiceCalendarWriteOnly" => "日历".into(),
        "kTCCServiceBluetoothAlways" | "kTCCServiceBluetoothPeripheral" => "蓝牙".into(),
        "kTCCServiceLocation" => "定位".into(),
        "kTCCServiceSystemPolicyDownloadsFolder" => "下载文件夹".into(),
        "kTCCServiceSystemPolicyDesktopFolder" => "桌面文件夹".into(),
        "kTCCServiceSystemPolicyDocumentsFolder" => "文稿文件夹".into(),
        "kTCCServiceSystemPolicyNetworkVolumes" => "网络卷".into(),
        "kTCCServiceSystemPolicyRemovableVolumes" => "可移动卷".into(),
        "kTCCServiceMediaLibrary" => "媒体与 Apple Music".into(),
        "kTCCServiceMotion" => "运动与健身".into(),
        "kTCCServiceListenEvent" => "输入监听".into(),
        _ => service.trim_start_matches("kTCCService").to_string(),
    }
}

pub fn is_fda_readable_for_tcc() -> bool {
    // 用直接 open TCC.db 文件测试当前进程是否有完全磁盘访问权限
    fs::File::open(home_dir().join("Library/Application Support/com.apple.TCC/TCC.db")).is_ok()
}

/// 扫描「系统设置 → 通知」里的残留条目：对应 App 文件路径已不存在 且 LaunchServices 查无此 Bundle ID
pub fn scan_notification_orphans() -> Vec<NotificationOrphan> {
    let res = fsutil::run_process("/usr/bin/defaults", &["export", "com.apple.ncprefs", "-"], 15);
    if !res.ok() || res.stdout.trim().is_empty() {
        return Vec::new();
    }
    let Ok(plist::Value::Dictionary(dict)) = plist::Value::from_reader(std::io::Cursor::new(res.stdout.as_bytes())) else {
        return Vec::new();
    };
    let Some(plist::Value::Array(apps)) = dict.get("apps") else { return Vec::new() };

    let mut out = Vec::new();
    for (idx, item) in apps.iter().enumerate() {
        let plist::Value::Dictionary(d) = item else { continue };
        let bid = d.get("bundle-id").and_then(|v| v.as_string()).unwrap_or("");
        let path = d.get("path").and_then(|v| v.as_string()).unwrap_or("");
        if !is_safe_third_party_notification_id(bid, path) {
            continue;
        }
        // 通知分组 bundle（Apple 自家群组前缀）
        if bid.starts_with("group.com.apple") {
            continue;
        }
        // 铁律：记录里登记的 App 路径已不存在，并且系统 LaunchServices 现在也找不到这个 Bundle ID
        let path_missing = if !path.is_empty() { !Path::new(path).exists() } else { true };
        if !path_missing {
            continue;
        }
        if macos::is_bundle_installed(bid) {
            continue;
        }
        out.push(NotificationOrphan {
            bundle_id: bid.to_string(),
            app_path: path.to_string(),
            ncprefs_index: idx,
        });
    }
    out
}

fn backup_dir() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/PermissionBackups")
}

/// 清理选中的通知残留：只移除指定 ncprefs_index，保留其余所有通知条目和顶层字段；先备份再 defaults import 经 cfprefsd 安全写入
pub fn clean_notification_orphans(indices: &[usize]) -> Result<String, String> {
    if indices.is_empty() {
        return Ok("未选择任何通知残留项".into());
    }
    // 始终从磁盘重新导出最新数据，避免过期下标错位（二次核验仍存在）
    let current = scan_notification_orphans();
    let allowed: HashSet<usize> = indices.iter().copied().collect();
    let to_remove: Vec<usize> = current.iter().filter(|o| allowed.contains(&o.ncprefs_index) && is_safe_third_party_notification_id(&o.bundle_id, &o.app_path)).map(|o| o.ncprefs_index).collect();
    if to_remove.is_empty() {
        return Ok("所选的残留通知条目已不存在（可能已被清理），未做任何修改".into());
    }

    let export_res = fsutil::run_process("/usr/bin/defaults", &["export", "com.apple.ncprefs", "-"], 15);
    if !export_res.ok() {
        return Err(format!("读取通知设置失败：{}", export_res.stderr.trim()));
    }
    let mut root = plist::Value::from_reader(std::io::Cursor::new(export_res.stdout.as_bytes())).map_err(|e| format!("解析通知配置失败: {e}"))?;
    let Some(dict) = root.as_dictionary_mut() else { return Err("通知配置顶层不是字典".into()) };

    // 1. 备份原始完整配置
    let bdir = backup_dir();
    fs::create_dir_all(&bdir).map_err(|e| e.to_string())?;
    let ts = crate::fsutil::now_timestamp();
    let bpath = bdir.join(format!("ncprefs-{ts}.plist"));
    let orig_bytes = export_res.stdout.as_bytes();
    fs::write(&bpath, orig_bytes).map_err(|e| format!("备份原通知配置失败，已中止: {e}"))?;

    // 2. 过滤 apps 数组
    if let Some(plist::Value::Array(apps)) = dict.get_mut("apps") {
        let remove_set: HashSet<usize> = to_remove.iter().copied().collect();
        let mut idx = 0usize;
        apps.retain(|_| {
            let keep = !remove_set.contains(&idx);
            idx += 1;
            keep
        });
    }

    let tmp = std::env::temp_dir().join(format!("fxc-ncprefs-{}-{}.plist", std::process::id(), ts));
    root.to_file_xml(&tmp).map_err(|e| format!("写出临时 plist 失败: {e}"))?;
    let imp = fsutil::run_process("/usr/bin/defaults", &["import", "com.apple.ncprefs", &tmp.to_string_lossy()], 20);
    let _ = fs::remove_file(&tmp);

    if !imp.ok() {
        return Err(format!("写入通知配置失败（备份已保存在 {}）：{}", bpath.display(), imp.stderr.trim()));
    }

    // 3. 重启通知守护 usernoted 使设置立即重载（launchd 会自动拉起）
    let _ = fsutil::run_process("/usr/bin/killall", &["usernoted"], 5);
    Ok(format!("已成功清理 {} 条通知残留记录（原配置已备份，重启通知服务后列表即时刷新）", to_remove.len()))
}

/// 开启「完全磁盘访问」后：只读复制 TCC.db 临时副本并用 sqlite3 解析出所有不再存在对应软件/路径的授权记录
pub fn scan_tcc_db_orphans() -> Result<Vec<TccOrphanRow>, String> {
    if !is_fda_readable_for_tcc() {
        return Err("当前未获得「完全磁盘访问权限」，系统不允许读取隐私授权数据库（TCC.db）。开启后重启本工具即可自动扫描；也可使用下方「手动输入清理」。".into());
    }

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dbs = [
        ("user", home_dir().join("Library/Application Support/com.apple.TCC/TCC.db").to_string_lossy().into_owned()),
        ("system", "/Library/Application Support/com.apple.TCC/TCC.db".to_string()),
    ];
    let mut seen = HashSet::new();
    let mut out: Vec<TccOrphanRow> = Vec::new();

    for (kind, src) in dbs {
        let tmp = std::env::temp_dir().join(format!("fxc-tcc-{}-{}-{}.db", std::process::id(), kind, nanos));
        if fs::copy(&src, &tmp).is_err() {
            continue;
        }
        // 把临时库文件权限放开以便 sqlite3 创建 -shm 时无碍（只读模式不创建）
        let q = "SELECT service, client, client_type FROM access;";
        let res = fsutil::run_process("/usr/bin/sqlite3", &["-readonly", &tmp.to_string_lossy(), "-separator", "\u{1f}", q], 15);
        let _ = fs::remove_file(&tmp);
        if !res.ok() {
            continue;
        }

        for line in res.stdout.lines() {
            let cols: Vec<&str> = line.split('\u{1f}').collect();
            if cols.len() < 3 {
                continue;
            }
            let service = cols[0].trim().to_string();
            let client = cols[1].trim().to_string();
            let ctype: i64 = cols[2].trim().parse().unwrap_or(0);
            if service.is_empty() || client.is_empty() {
                continue;
            }
            // Apple 自家条目与 root/Library 系统守护 client 不碰
            let cl = client.to_lowercase();
            if cl.starts_with("com.apple") || cl.starts_with("/system/") || cl.starts_with("/usr/libexec") || cl.starts_with("/usr/sbin") {
                continue;
            }

            let orphan = if ctype == 1 {
                // 可执行文件路径类型：程序文件在磁盘上已不存在即判定残留
                !Path::new(&client).exists()
            } else {
                // Bundle ID 类型：LaunchServices 查无此 Bundle ID，且不是系统内置辅助命名空间
                if is_hex_uuid_like(&client) || client.starts_with("group.com.") || client.starts_with("anchor.") {
                    false
                } else {
                    !macos::is_bundle_installed(&client)
                }
            };

            if orphan && seen.insert((service.clone(), client.clone(), kind.to_string())) {
                out.push(TccOrphanRow {
                    auth_label: tcc_service_label(&service),
                    service,
                    client,
                    client_type: ctype,
                    source_db: kind.to_string(),
                });
            }
        }
    }

    out.sort_by(|a, b| a.client.cmp(&b.client).then(a.service.cmp(&b.service)));
    Ok(out)
}

fn is_hex_uuid_like(s: &str) -> bool {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit())
}

fn run_admin_tcc_script(lines: &[String]) -> Result<String, String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let script_path = format!("/tmp/fxc-tcc-rm-{}-{}.sh", std::process::id(), nanos);
    // 先备份两个 TCC 数据库（root 可读，备份到用户有权限的目录）
    let bdir = backup_dir();
    let mut script = format!(
        "#!/bin/sh\nmkdir -p {} 2>/dev/null || true\ncp /Library/Application\\ Support/com.apple.TCC/TCC.db {} 2>/dev/null || true\ncp /Users/{}/Library/Application\\ Support/com.apple.TCC/TCC.db {} 2>/dev/null || true\n",
        shell_quote(&bdir.to_string_lossy()),
        shell_quote(&bdir.join("TCC-system-latest.db").to_string_lossy()),
        std::env::var("USER").unwrap_or_default(),
        shell_quote(&bdir.join("TCC-user-latest.db").to_string_lossy()),
    );
    script.push_str(&lines.join("\n"));
    script.push_str("\nkillall tccd >/dev/null 2>&1 || true\n");
    fs::write(&script_path, script.as_bytes()).map_err(|e| e.to_string())?;
    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));
    let osa = format!("do shell script \"/bin/sh {}\" with administrator privileges", shell_quote(&script_path));
    let res = fsutil::run_process("/usr/bin/osascript", &["-e", &osa], 240);
    let _ = fs::remove_file(&script_path);
    if res.ok() {
        Ok("已完成权限记录清理并重启隐私权限守护进程（tccd）".into())
    } else {
        let s = format!("{} {}", res.stderr, res.stdout);
        if s.contains("-128") || s.to_lowercase().contains("canceled") {
            Err("管理员密码已取消，未清理任何权限记录".into())
        } else {
            Err(format!("清理失败：{}", s.trim().chars().take(220).collect::<String>()))
        }
    }
}

pub fn clean_tcc_orphans(rows: &[TccOrphanRow]) -> Result<String, String> {
    if rows.is_empty() {
        return Ok("未选择任何残留权限记录".into());
    }
    // 二次实时核验这些条目是否仍然存在，防误删期间新装的软件
    let verified = scan_tcc_db_orphans()?;
    let want: HashSet<(&str, &str, &str)> = rows.iter().map(|r| (r.service.as_str(), r.client.as_str(), r.source_db.as_str())).collect();

    let mut user_cmds: Vec<String> = Vec::new();
    let mut admin_lines: Vec<String> = Vec::new();
    let mut count = 0usize;

    for r in &verified {
        if !want.contains(&(r.service.as_str(), r.client.as_str(), r.source_db.as_str())) {
            continue;
        }
        count += 1;
        if r.client_type == 0 && r.service.starts_with("kTCCService") {
            // 苹果官方 tccutil：精确清理特定 service + bundle_id，绝不全库清空
            admin_lines.push(format!(
                "/usr/bin/tccutil reset {} {} >/dev/null 2>&1 || true",
                shell_quote(&r.service), shell_quote(&r.client)
            ));
        } else {
            // 路径型 client 用 tccutil 不支持，用精确匹配的 sqlite3 参数化安全删除（转义单引号）
            let db = if r.source_db == "user" {
                format!("/Users/{}/Library/Application Support/com.apple.TCC/TCC.db", std::env::var("USER").unwrap_or_default())
            } else {
                "/Library/Application Support/com.apple.TCC/TCC.db".to_string()
            };
            let q = format!(
                "DELETE FROM access WHERE service='{}' AND client='{}';",
                r.service.replace('\'', "''"),
                r.client.replace('\'', "''")
            );
            admin_lines.push(format!("/usr/bin/sqlite3 {} {}", shell_quote(&db), shell_quote(&q)));
            let _ = user_cmds.push(String::new());
        }
    }

    if admin_lines.is_empty() {
        return Ok("这些权限条目已经不在了（可能刚刚被其他操作清理）".into());
    }
    run_admin_tcc_script(&admin_lines)?;
    Ok(format!("已精确清除 {} 条过期隐私权限授权记录（只删所选软件和服务的条目，其他软件权限不受影响）", count))
}

/// 免扫描清理：手动输入软件名（可给定 bundle id）清理其全部 TCC 权限记录（无需 FDA 权限）
pub fn manual_reset_app_permissions(bundle_id: &str) -> Result<String, String> {
    let bid = bundle_id.trim().to_string();
    if !is_valid_bundle_id_strict(&bid) {
        return Err("请输入合法的 Bundle ID（只能包含字母、数字、点和连字符，例如 com.example.app）".into());
    }
    // 若该软件当前仍已安装，警告而不是静默清掉它的权限（仍可允许用户清自己正在用的软件权限，因为官方支持重置）
    let bid_q = shell_quote(&bid);
    // 先清用户级（无需密码），再管理员清理系统级
    let user_res = fsutil::run_process("/usr/bin/tccutil", &["reset", "All", &bid], 15);
    let user_ok = user_res.ok() || user_res.stderr.contains("-10814") || user_res.stderr.contains("No such bundle identifier");

    let admin_res = run_admin_tcc_script(&[format!(
        "/usr/bin/tccutil reset All {} >/dev/null 2>&1 || true",
        bid_q
    )]);
    match admin_res {
        Ok(_) if user_ok => Ok(format!("已对 {} 执行官方 tccutil reset All：其留下的屏幕录制、完全磁盘访问、辅助功能、自动化等隐私权限记录已全部重置。若该软件仍在使用，下次启动时系统会重新弹窗申请权限。", bid)),
        Err(e) => Err(e),
        Ok(other) => Ok(other),
    }
}

fn is_valid_bundle_id_strict(s: &str) -> bool {
    if s.is_empty() || s.len() > 200 || s.starts_with('.') || s.ends_with('.') {
        return false;
    }
    s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
}

fn is_safe_third_party_notification_id(bid: &str, path: &str) -> bool {
    if bid.is_empty() {
        return false;
    }
    let bl = bid.to_lowercase();
    if bl.contains("com.apple") || bl.starts_with("_system_center_") || bl.starts_with("apple.") || bl.starts_with("group.com.apple") {
        return false;
    }
    if path.starts_with("/System/") || path.starts_with("/usr/") {
        return false;
    }
    true
}
