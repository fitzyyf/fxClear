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

    // 2. 过滤 apps 数组（纯函数处理）
    let before_apps = dict.get("apps").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
    let mut root_for_write = root.clone();
    let removed_expected = retain_ncprefs_indices(&mut root_for_write, &to_remove);
    if removed_expected == 0 {
        let _ = fs::remove_file(&bpath);
        return Ok("所选的残留通知条目已不存在，未做任何修改".into());
    }

    let tmp = std::env::temp_dir().join(format!("fxc-ncprefs-{}-{}.plist", std::process::id(), ts));
    if let Err(e) = root_for_write.to_file_xml(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写出临时 plist 失败: {e}"));
    }
    let imp = fsutil::run_process("/usr/bin/defaults", &["import", "com.apple.ncprefs", &tmp.to_string_lossy()], 20);
    let _ = fs::remove_file(&tmp);

    if !imp.ok() {
        return Err(format!("写入通知配置失败（备份已保存在 {}）：{}", bpath.display(), imp.stderr.trim()));
    }

    // 3. 回读核验：重新导出系统配置，确认 apps 条目数确实减少了预期数量（防假成功）
    let mut verified_ok = false;
    let exp_after = fsutil::run_process("/usr/bin/defaults", &["export", "com.apple.ncprefs", "-"], 15);
    if exp_after.ok() {
        if let Ok(v) = plist::Value::from_reader(std::io::Cursor::new(exp_after.stdout.as_bytes())) {
            let after_apps = v.as_dictionary().and_then(|d| d.get("apps")).and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(usize::MAX);
            verified_ok = after_apps == before_apps.saturating_sub(removed_expected);
        }
    }

    if !verified_ok {
        // 回读不一致：用刚备份的原配置自动恢复，绝不留下半截状态也不假报成功
        let _ = fsutil::run_process("/usr/bin/defaults", &["import", "com.apple.ncprefs", &bpath.to_string_lossy()], 20);
        let _ = fsutil::run_process("/usr/bin/killall", &["usernoted"], 5);
        return Err(format!("通知设置写入后回读核验未通过（已自动恢复原配置备份 {}），未虚报清理结果", bpath.display()));
    }

    let _ = fsutil::run_process("/usr/bin/killall", &["usernoted"], 5);
    Ok(format!("已成功清理 {} 条通知残留记录并回读确认（原配置已备份，重启通知服务后列表即时刷新）", removed_expected))
}

/// 纯函数：从 ncprefs plist 顶层字典的 apps 数组里按指定下标移除条目，返回实际移除条数。
pub fn retain_ncprefs_indices(root: &mut plist::Value, remove_indices: &[usize]) -> usize {
    let remove_set: HashSet<usize> = remove_indices.iter().copied().collect();
    let mut removed = 0usize;
    if let Some(dict) = root.as_dictionary_mut() {
        if let Some(plist::Value::Array(apps)) = dict.get_mut("apps") {
            let mut idx = 0usize;
            apps.retain(|_| {
                let drop_this = remove_set.contains(&idx);
                idx += 1;
                if drop_this { removed += 1; }
                !drop_this
            });
        }
    }
    removed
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

/// 权限清理计划（纯函数）：官方 tccutil 可处理的 Bundle ID 项 vs SIP 保护下不能安全代删的路径型项。
#[derive(Debug, Clone, PartialEq)]
pub struct TccResetPlan {
    pub official_pairs: Vec<(String, String)>, // (service, bundle_id)
    pub manual_only_path_rows: Vec<(String, String)>, // (service, executable_path)
}

pub fn plan_tcc_reset(rows: &[TccOrphanRow]) -> TccResetPlan {
    let mut official_pairs = Vec::new();
    let mut manual_only_path_rows = Vec::new();
    for r in rows {
        if r.client_type == 0 && r.service.starts_with("kTCCService") && is_valid_bundle_id_strict(&r.client) {
            let p = (r.service.clone(), r.client.clone());
            if !official_pairs.contains(&p) { official_pairs.push(p); }
        } else {
            let p = (r.service.clone(), r.client.clone());
            if !manual_only_path_rows.contains(&p) { manual_only_path_rows.push(p); }
        }
    }
    TccResetPlan { official_pairs, manual_only_path_rows }
}

/// 生成带回执文件的 shell 脚本：每条命令真实执行，绝不加 `|| true` 掩盖非零退出码。
pub fn build_receipt_script(cmds: &[String], res_path: &str) -> String {
    let mut s = String::from("#!/bin/sh\n");
    let rp = shell_quote(res_path);
    for (i, cmd) in cmds.iter().enumerate() {
        s.push_str(&format!("if {cmd}; then echo \"OK {i}\" >> {rp}; else echo \"FAIL {i}\" >> {rp}; fi\n"));
    }
    s
}

/// 纯函数：解析回执文件，返回每条命令的真实成功布尔数组（未写回执的一律判失败）。
pub fn parse_receipt_results(text: &str, count: usize) -> Vec<bool> {
    let mut out = vec![false; count];
    for line in text.lines() {
        let mut it = line.split_whitespace();
        if let (Some(kind), Some(idx_s)) = (it.next(), it.next()) {
            if let Ok(i) = idx_s.parse::<usize>() {
                if i < count && kind == "OK" { out[i] = true; }
            }
        }
    }
    out
}

/// 执行管理员命令数组（逐项回执核验，不吞错误码）。备份数据库文件失败不阻断清理，但动作命令本身失败一定如实上报。
fn run_admin_verified_commands(cmds: &[String]) -> Result<Vec<bool>, String> {
    if cmds.is_empty() { return Ok(Vec::new()); }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let base = format!("/tmp/fxc-tcc-verify-{}-{}", std::process::id(), nanos);
    let script_path = format!("{base}.sh");
    let res_path = format!("{base}.res");

    let bdir = backup_dir();
    let real_home = crate::fsutil::real_login_home().to_string_lossy().into_owned();
    let mut script = format!(
        "mkdir -p {} 2>/dev/null || true\ncp {} {} 2>/dev/null || true\ncp {} {} 2>/dev/null || true\n",
        shell_quote(&bdir.to_string_lossy()),
        shell_quote("/Library/Application Support/com.apple.TCC/TCC.db"),
        shell_quote(&bdir.join("TCC-system-latest.db").to_string_lossy()),
        shell_quote(&format!("{real_home}/Library/Application Support/com.apple.TCC/TCC.db")),
        shell_quote(&bdir.join("TCC-user-latest.db").to_string_lossy()),
    );
    script.push_str(&build_receipt_script(cmds, &res_path));
    script.push_str("killall tccd >/dev/null 2>&1 || true\n");

    if fs::write(&res_path, b"").is_err() || fs::write(&script_path, script.as_bytes()).is_err() {
        return Err("无法创建临时权限清理脚本".into());
    }
    let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700));
    let osa = format!("do shell script \"/bin/sh {}\" with administrator privileges", shell_quote(&script_path));
    let res = fsutil::run_process("/usr/bin/osascript", &["-e", &osa], 240);

    let res_txt = fs::read_to_string(&res_path).unwrap_or_default();
    let _ = fs::remove_file(&script_path);
    let _ = fs::remove_file(&res_path);

    if !res.ok() {
        let s = format!("{} {}", res.stderr, res.stdout);
        if s.contains("-128") || s.to_lowercase().contains("canceled") {
            return Err("管理员密码已取消，未清理任何权限记录".into());
        }
        // 非取消失败但回执文件里已有部分结果时按回执处理；完全无回执才报整体失败
        if res_txt.trim().is_empty() {
            return Err(format!("权限清理脚本执行失败：{}", s.trim().chars().take(180).collect::<String>()));
        }
    }
    Ok(parse_receipt_results(&res_txt, cmds.len()))
}

pub fn clean_tcc_orphans(rows: &[TccOrphanRow]) -> Result<String, String> {
    if rows.is_empty() {
        return Ok("未选择任何残留权限记录".into());
    }
    // 二次实时核验这些条目是否仍然存在，防误删期间新装的软件
    let verified = scan_tcc_db_orphans()?;
    let want: HashSet<(&str, &str, &str)> = rows.iter().map(|r| (r.service.as_str(), r.client.as_str(), r.source_db.as_str())).collect();
    let selected: Vec<TccOrphanRow> = verified.into_iter()
        .filter(|r| want.contains(&(r.service.as_str(), r.client.as_str(), r.source_db.as_str())))
        .collect();

    if selected.is_empty() {
        return Ok("这些权限条目已经不在了（可能刚刚被其他操作清理），未做任何修改".into());
    }

    let plan = plan_tcc_reset(&selected);
    let official_cmds: Vec<String> = plan.official_pairs.iter().map(|(s, c)| {
        format!("/usr/bin/tccutil reset {} {}", shell_quote(s), shell_quote(c))
    }).collect();

    let _oks = run_admin_verified_commands(&official_cmds)?;

    // 系统库回读核验：重新扫描残留权限库，只有对应 (service, client) 确实不再存在才计入成功！
    let after_rows = scan_tcc_db_orphans().unwrap_or_default();
    let after_keys: HashSet<(String, String)> = after_rows.into_iter().map(|r| (r.service, r.client)).collect();
    let confirmed_removed = plan.official_pairs.iter().filter(|(s, c)| !after_keys.contains(&(s.clone(), c.clone()))).count();
    let official_total = plan.official_pairs.len();
    let official_failed = official_total.saturating_sub(confirmed_removed);
    let manual_n = plan.manual_only_path_rows.len();

    if confirmed_removed == 0 {
        if official_total == 0 && manual_n > 0 {
            return Err(format!(
                "所选 {manual_n} 条均为「文件路径型」系统授权：受 macOS SIP 保护无法通过 tccutil 代删（直接改写 TCC.db 会被系统拒绝，旧版却会虚报成功）。请在「系统设置 → 隐私与安全性」对应服务列表选中后点「−」移除。原记录未动。"
            ));
        }
        return Err(format!(
            "权限重置未获系统确认（{official_total} 条官方重置后回读库仍全部存在，已保留原记录未虚报成功）。可改用「手动输入 Bundle ID 重置」或在系统设置手动移除。"
        ));
    }

    let mut msg = format!("已通过官方 tccutil 清除并经系统库回读确认 {confirmed_removed} 条权限记录（未触碰其他软件授权）");
    if official_failed > 0 {
        msg.push_str(&format!("；另有 {official_failed} 条官方重置未被系统确认删除（原记录仍保留）"));
    }
    if manual_n > 0 {
        msg.push_str(&format!("；另有 {manual_n} 条文件路径型授权受 SIP 保护无法代删，请在系统设置对应服务列表手动点「−」移除"));
    }
    Ok(msg)
}

/// 免扫描清理：手动输入软件名（Bundle ID）重置其全部权限记录（官方 tccutil，逐项核验不再 || true 吞错）
pub fn manual_reset_app_permissions(bundle_id: &str) -> Result<String, String> {
    let bid = bundle_id.trim().to_string();
    if !is_valid_bundle_id_strict(&bid) {
        return Err("请输入合法的 Bundle ID（只能包含字母、数字、点和连字符，例如 com.example.app）".into());
    }
    let user_res = fsutil::run_process("/usr/bin/tccutil", &["reset", "All", &bid], 15);
    let user_ok = user_res.ok() || user_res.stderr.contains("-10814") || user_res.stderr.contains("No such bundle identifier");

    let admin_cmd = format!("/usr/bin/tccutil reset All {}", shell_quote(&bid));
    let oks = run_admin_verified_commands(&[admin_cmd])?;
    let admin_ok = oks.first().copied().unwrap_or(false);

    if admin_ok && user_ok {
        Ok(format!("已对 {} 执行官方 tccutil reset All 并确认命令执行成功：隐私权限记录已重置。若该软件仍在使用，下次启动时系统会重新弹窗申请权限。", bid))
    } else if !admin_ok {
        Err(format!("对 {bid} 的系统级权限重置未被确认成功（tccutil 返回失败或未获授权），未虚报完成。请重试或在系统设置手动移除。"))
    } else {
        Err(format!("对 {bid} 的用户级权限重置返回非预期错误：{}（未虚报全部成功）", user_res.stderr.trim().chars().take(120).collect::<String>()))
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

#[cfg(test)]
mod tcc_verified_tests {
    use super::*;

    #[test]
    fn plan_partitions_bundle_ids_from_path_type_and_never_uses_sqlite_delete() {
        let rows = vec![
            TccOrphanRow { service: "kTCCServiceAccessibility".into(), client: "com.dead.app".into(), client_type: 0, source_db: "user".into(), auth_label: "".into() },
            TccOrphanRow { service: "kTCCServiceScreenCapture".into(), client: "/Users/me/old/bin".into(), client_type: 1, source_db: "user".into(), auth_label: "".into() },
            TccOrphanRow { service: "kTCCServiceAllFiles".into(), client: "bad'quote".into(), client_type: 0, source_db: "user".into(), auth_label: "".into() },
        ];
        let p = plan_tcc_reset(&rows);
        assert_eq!(p.official_pairs.len(), 1);
        assert_eq!(p.manual_only_path_rows.len(), 2, "路径型与非法标识都归入手动说明项");
        assert_eq!(p.official_pairs[0].0, "kTCCServiceAccessibility");
    }

    #[test]
    fn receipt_script_catches_failing_commands_unlike_legacy_or_true() {
        let dir = std::env::temp_dir().join(format!("fxc_rcpt_test_{}_{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&dir).unwrap();
        let res_path = dir.join("r.res").to_string_lossy().into_owned();
        let cmds = vec!["/usr/bin/true".into(), "/usr/bin/false".into(), "/bin/echo ok >/dev/null".into(), "/bin/sh -c 'exit 7'".into()];
        // 新回执脚本（直接本地 sh 执行，不需管理员权限）
        let new_script = build_receipt_script(&cmds, &res_path);
        assert!(!new_script.contains("|| true"), "动作脚本绝不允许出现 || true 掩盖错误");
        let sp = dir.join("new.sh");
        fs::write(&sp, &new_script).unwrap();
        let r = fsutil::run_process("/bin/sh", &[&sp.to_string_lossy()], 10);
        assert!(r.ok());
        let res_txt = fs::read_to_string(&res_path).unwrap();
        assert_eq!(parse_receipt_results(&res_txt, 4), vec![true, false, true, false], "回执必须精确识别 true/false 成败");

        // 旧策略对照：末尾接 `|| true` 的失败命令整脚本退出码仍为 0 -> 假成功
        let legacy_sp = dir.join("legacy.sh");
        fs::write(&legacy_sp, "#!/bin/sh\n/usr/bin/false || true\n/usr/bin/false || true\n").unwrap();
        let rl = fsutil::run_process("/bin/sh", &[&legacy_sp.to_string_lossy()], 10);
        assert!(rl.ok(), "复现旧假成功根因：|| true 让失败脚本返回 0");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn retain_ncprefs_indices_removes_exact_items_only() {
        let xml = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>apps</key><array><dict><key>bundle-id</key><string>a</string></dict><dict><key>bundle-id</key><string>b</string></dict><dict><key>bundle-id</key><string>c</string></dict></array></dict></plist>";
        let mut v = plist::Value::from_reader(std::io::Cursor::new(&xml[..])).unwrap();
        let n = retain_ncprefs_indices(&mut v, &[1]);
        assert_eq!(n, 1);
        let arr = v.as_dictionary().unwrap().get("apps").unwrap().as_array().unwrap();
        assert_eq!(arr.len(), 2);
    }
}

#[cfg(test)]
mod ablation_tcc_fake_success_probe {
    use super::*;

    #[test]
    #[ignore]
    fn ablation_tcc_fake_success_probe_entry() {
        let dir = std::env::temp_dir().join(format!("fxc_ab_tcc_{}_{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir_all(&dir).unwrap();
        // 模拟 5 次清理全部失败（模拟 SIP 拒绝写 TCC.db 或权限不足）
        let res_path = dir.join("res.txt").to_string_lossy().into_owned();
        let cmds = vec!["/usr/bin/false".into(); 5];

        // 旧策略：看脚本整体退出码（因为 || true 或最后 killall 掩盖了失败）
        let legacy_sp = dir.join("legacy.sh");
        fs::write(&legacy_sp, "#!/bin/sh\n/usr/bin/false || true\n/usr/bin/false || true\n/usr/bin/killall nonexistent_proc_xyz 2>/dev/null || true\n").unwrap();
        let mut legacy_reported_success = 0;
        for _ in 0..5 {
            let r = fsutil::run_process("/bin/sh", &[&legacy_sp.to_string_lossy()], 10);
            if r.ok() { legacy_reported_success += 1; } // 旧逻辑报 Ok("已清除")
        }

        // 新策略：回执逐项判定
        let new_sp = dir.join("new.sh");
        fs::write(&new_sp, build_receipt_script(&cmds, &res_path)).unwrap();
        let _ = fsutil::run_process("/bin/sh", &[&new_sp.to_string_lossy()], 10);
        let parsed = parse_receipt_results(&fs::read_to_string(&res_path).unwrap_or_default(), 5);
        let new_reported_success = parsed.iter().filter(|b| **b).count();

        // 计划分类：10 个混合条目（5 路径型 + 5 BundleID）里路径型不再产生 sqlite3 硬删库命令
        let rows: Vec<TccOrphanRow> = (0..5).map(|i| TccOrphanRow { service: "kTCCServiceAccessibility".into(), client: format!("/p/{i}"), client_type: 1, source_db: "user".into(), auth_label: "".into() }).chain(
            (0..5).map(|i| TccOrphanRow { service: "kTCCServiceAccessibility".into(), client: format!("com.dead.{i}"), client_type: 0, source_db: "user".into(), auth_label: "".into() })
        ).collect();
        let p = plan_tcc_reset(&rows);

        let _ = fs::remove_dir_all(&dir);
        println!("ABLATION_JSON:{}", serde_json::json!({
            "rounds": 5, "legacy_false_success": legacy_reported_success, "new_false_success": new_reported_success,
            "official_planned": p.official_pairs.len(), "manual_only_planned": p.manual_only_path_rows.len(),
        }));
    }
}
