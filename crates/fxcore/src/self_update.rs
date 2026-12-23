use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::delta_patch;
use crate::fsutil;
use crate::safety::home_dir;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_OWNER_REPO: &str = "fitzyyf/fxClear";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
    #[serde(default)]
    pub digest: String, // GitHub API 返回的 sha256:... 摘要（若有则先校验下载包完整性）
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteRelease {
    pub tag_name: String,
    pub name: String,
    pub body: String,
    pub published_at: String,
    pub html_url: String,
    pub assets: Vec<RemoteAsset>,
}

impl RemoteRelease {
    pub fn version_number(&self) -> String {
        self.tag_name.trim_start_matches('v').trim_start_matches('V').to_string()
    }
    pub fn is_newer_than_current(&self) -> bool {
        is_newer_version(&self.version_number(), CURRENT_VERSION)
    }

    /// 查找适配当前版本的增量包资产（命名约定：chengjing-{from}-to-{to}.cxdelta）
    pub fn find_delta_asset_for(&self) -> Option<&RemoteAsset> {
        let cur = CURRENT_VERSION;
        let pref_name = format!("chengjing-{}-to-{}.cxdelta", cur, self.version_number());
        // 1. 精确匹配当前版本 -> 目标版本的增量包
        if let Some(a) = self.assets.iter().find(|a| a.name == pref_name) {
            return Some(a);
        }
        // 2. 同名任意前缀匹配的 .cxdelta
        if let Some(a) = self.assets.iter().find(|a| a.name.ends_with(".cxdelta") && a.name.contains(&format!("chengjing-{}-", cur))) {
            return Some(a);
        }
        // 3. 兜底返回第一个 .cxdelta 文件（下载后内部仍会严格检查 from_version 与 old_size/old_sha256）
        self.assets.iter().find(|a| a.name.ends_with(".cxdelta"))
    }
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    fn parse(v: &str) -> Vec<u64> {
        v.trim()
            .trim_start_matches('v')
            .trim_start_matches('V')
            .split('-')
            .next()
            .unwrap_or("0")
            .split('.')
            .map(|s| s.trim().parse::<u64>().unwrap_or(0))
            .collect()
    }
    let a = parse(latest);
    let b = parse(current);
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

pub fn detect_system_proxy() -> Option<String> {
    let r = fsutil::run_process("/usr/sbin/scutil", &["--proxy"], 4);
    if !r.ok() {
        return None;
    }
    let mut enabled = false;
    let mut host = String::new();
    let mut port = 0u32;
    for line in r.stdout.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("HTTPSEnable") { enabled = v.contains('1'); }
        if let Some(v) = t.strip_prefix("HTTPSProxy") { host = v.split(':').nth(1).unwrap_or("").trim().to_string(); }
        if let Some(v) = t.strip_prefix("HTTPSPort") { port = v.split(':').nth(1).unwrap_or("").trim().parse().unwrap_or(0); }
    }
    if enabled && !host.is_empty() && port > 0 {
        Some(format!("http://{}:{}", host, port))
    } else {
        None
    }
}

fn curl_to_file(url: &str, out_path: &Path, proxy: Option<&str>, timeout: u64) -> Result<(), String> {
    let t_str = timeout.to_string();
    // --speed-limit 32768 --speed-time 12：若连续 12 秒平均下载速度低于 32KB/s（直连 GitHub 慢拉），立即中止直连走系统代理重试
    let base = [
        "-sSL", "--fail", "--connect-timeout", "8", "--speed-limit", "32768", "--speed-time", "12", "-m",
        t_str.as_str(), "-A", "ChengJing-Delta-Updater",
        "-o", &out_path.to_string_lossy(),
    ];
    let refs_base: Vec<&str> = base.iter().map(|s| s.as_ref()).collect();

    let mut args1 = refs_base.clone();
    args1.push(url);
    let r1 = fsutil::run_process("/usr/bin/curl", &args1, timeout + 10);
    if r1.ok() {
        return Ok(());
    }

    if let Some(p) = proxy {
        let mut args2: Vec<String> = vec!["--proxy".into(), p.into()];
        for s in &refs_base { args2.push((*s).to_string()); }
        args2.push(url.to_string());
        let a2refs: Vec<&str> = args2.iter().map(|s| s.as_str()).collect();
        let r2 = fsutil::run_process("/usr/bin/curl", &a2refs, timeout + 15);
        if r2.ok() {
            return Ok(());
        }
        return Err(format!("下载失败（直连与系统代理均未成功）：{}", r2.stderr.trim().chars().take(160).collect::<String>()));
    }

    Err(format!("下载失败（网络超时或被拦截，请确认网络/代理正常）：{}", r1.stderr.trim().chars().take(160).collect::<String>()))
}

pub fn fetch_latest_release() -> Result<RemoteRelease, String> {
    let url = format!("https://api.github.com/repos/{GITHUB_OWNER_REPO}/releases/latest");
    let tmp = std::env::temp_dir().join(format!("fxc-release-info-{}.json", std::process::id()));
    let proxy = detect_system_proxy();
    curl_to_file(&url, &tmp, proxy.as_deref(), 15)?;
    let text = fs::read_to_string(&tmp).map_err(|e| format!("读取版本信息失败: {e}"))?;
    let _ = fs::remove_file(&tmp);
    serde_json::from_str::<RemoteRelease>(&text).map_err(|e| format!("解析 GitHub Release 信息失败: {e}"))
}

pub fn locate_current_gui_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        // 若正在运行的就是 .app 包内二进制，返回该路径
        if let Some(app_root) = exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
            if app_root.extension().map(|s| s == "app").unwrap_or(false) {
                return exe;
            }
        }
    }
    let installed = PathBuf::from("/Applications/澄净.app/Contents/MacOS/fxClear");
    if installed.is_file() {
        installed
    } else {
        std::env::current_exe().unwrap_or(installed)
    }
}

/// 唯一升级入口：下载增量补丁包（.cxdelta）并本地打补丁升级
pub fn run_delta_patch_upgrade(
    release: &RemoteRelease,
    cancel: &std::sync::atomic::AtomicBool,
    on_log: impl Fn(&str) + Send + Sync + 'static,
) -> Result<String, String> {
    let asset = release.find_delta_asset_for().ok_or_else(|| {
        format!(
            "Release {} 中未提供增量升级包（.cxdelta 文件）。请稍等发布者上传增量包后再试。",
            release.tag_name
        )
    })?;

    // 读取磁盘上目标 App 的 Info.plist 版本号（而非当前进程编译时常量，保证磁盘真实版本判断准确）
    let gui_target = locate_current_gui_binary();
    let target_ver = release.version_number();
    let disk_ver = read_disk_app_version(&gui_target).unwrap_or_else(|| CURRENT_VERSION.to_string());

    if !is_newer_version(&target_ver, &disk_ver) {
        return Err(format!("目标应用已是 v{}，无需升级（远端目标版本为 {}）", disk_ver, target_ver));
    }

    let cur_ver = disk_ver;
    on_log(&format!("准备从 v{} 升级到 {}（唯一渠道：增量补丁包）", cur_ver, release.tag_name));
    on_log(&format!("增量包文件：{}（下载大小约 {:.1} KB）", asset.name, asset.size as f64 / 1024.0));
    on_log("特点：只下载新旧二进制间的差异字节，无需 Cargo 编译、无需下载完整安装包。");

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("用户已取消升级".into());
    }

    let tmp_dir = std::env::temp_dir().join(format!("fxc-delta-pkg-{}", std::process::id()));
    let _ = fs::create_dir_all(&tmp_dir);
    let dl_path = tmp_dir.join(&asset.name);

    on_log("正在下载增量包…");
    let proxy = detect_system_proxy();
    let dl_res = curl_to_file(&asset.browser_download_url, &dl_path, proxy.as_deref(), 120);
    if let Err(e) = dl_res {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err("已取消升级".into());
    }

    let pkg_bytes = fs::read(&dl_path).map_err(|e| format!("读取下载的增量包失败: {e}"))?;

    // 1. 下载包摘要校验（GitHub API 提供 sha256 digest 时严格核对）
    if let Some(expected_sha) = asset.digest.strip_prefix("sha256:") {
        let actual_sha = delta_patch::sha256_hex(&pkg_bytes);
        if actual_sha != expected_sha {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!("下载的增量包摘要校验失败（SHA-256 不匹配，可能网络传输损坏）。已终止升级，未改动任何文件。"));
        }
        on_log("增量包下载完整性校验通过（SHA-256 匹配）");
    }

    let (header, _) = delta_patch::parse_delta_header(&pkg_bytes).map_err(|e| {
        let _ = fs::remove_dir_all(&tmp_dir);
        e
    })?;
    on_log(&format!("增量包元数据：{} → {}（目标新二进制大小 {:.2} MB）",
        header.from_version, header.to_version, header.new_size as f64 / 1048576.0));

    if header.to_version != target_ver {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("增量包目标版本（{}）与所选 Release 版本（{}）不一致，已中止", header.to_version, target_ver));
    }

    let cli_target = home_dir().join(".local/bin/fxclear");
    let cli_arg = if cli_target.exists() { Some(cli_target.as_path()) } else { None };

    on_log(&format!("正在对本地主程序打增量补丁并进行前后 SHA-256 双校验（目标位置：{}）…", gui_target.display()));

    let apply_res = delta_patch::apply_delta_to_files(&pkg_bytes, &gui_target, cli_arg);
    let _ = fs::remove_dir_all(&tmp_dir);

    let applied = apply_res?;
    on_log("补丁写入完成！新二进制 SHA-256 与官方发布值 100% 一致，ad-hoc 签名已更新。");

    Ok(format!(
        "已通过增量补丁包成功升级到 v{}（GUI 与 CLI 均已更新；旧二进制已备份为 fxClear.prev）。点击「重启为新版本」立即生效。",
        applied.to_version
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_handles_semver_and_prefixes() {
        assert!(is_newer_version("v0.4.4", "0.4.3"));
        assert!(is_newer_version("0.10.0", "v0.9.9"));
        assert!(!is_newer_version("v0.4.3", "0.4.3"));
        assert!(!is_newer_version("v0.4.2", "0.4.3"));
    }

    #[test]
    fn find_delta_asset_prefers_exact_from_to_match() {
        let rel = RemoteRelease {
            tag_name: "v0.5.0".into(), name: "v0.5.0".into(), body: String::new(),
            published_at: String::new(), html_url: String::new(),
            assets: vec![
                RemoteAsset { name: "other.cxdelta".into(), browser_download_url: "u1".into(), size: 100, digest: String::new() },
                RemoteAsset { name: format!("chengjing-{}-to-0.5.0.cxdelta", CURRENT_VERSION), browser_download_url: "u2".into(), size: 200, digest: String::new() },
            ],
        };
        assert_eq!(rel.find_delta_asset_for().unwrap().browser_download_url, "u2");
    }
}


/// 增量升级后启动自举收尾（幂等）：
/// 兼容旧版（如 v0.4.4）增量升级器只替换二进制却未更新 Info.plist、且把 fxClear.prev 留在 App 包内的历史行为。
/// 若检测到当前进程所在 .app 的磁盘版本号低于当前编译版本，或包内存在遗留 fxClear.prev：
/// 1) 修正 Info.plist 的 CFBundleShortVersionString / CFBundleVersion 为当前版本；
/// 2) 将包内 fxClear.prev 移到 App 包外 Application Support/fxClear/Backups 目录保存（不丢回滚备份）；
/// 3) 统一重签并严格验证签名。完成后磁盘二进制字节与官方全新安装包完全一致。
pub fn ensure_post_delta_bundle_consistency() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    ensure_post_delta_bundle_consistency_impl(&exe, true)
}

pub fn ensure_post_delta_bundle_consistency_at(exe: &Path) -> bool {
    ensure_post_delta_bundle_consistency_impl(exe, true)
}

fn ensure_post_delta_bundle_consistency_impl(exe: &Path, skip_temp_dir_check: bool) -> bool {
    let Some(app_root) = gui_exe_to_app_root(exe) else { return false };
    if !skip_temp_dir_check || app_root.starts_with(std::env::temp_dir()) {
        if skip_temp_dir_check { return false; } // 预览/测试目录不自动改动
    }
    let plist = app_root.join("Contents/Info.plist");
    if !plist.is_file() { return false; }

    let disk_ver = fsutil::run_process("/usr/bin/plutil", &["-extract", "CFBundleShortVersionString", "raw", &plist.to_string_lossy()], 5)
        .stdout.trim().to_string();
    let disk_behind = is_newer_version(CURRENT_VERSION, &disk_ver);
    let macos_prev = app_root.join("Contents/MacOS/fxClear.prev");
    let has_prev_in_bundle = macos_prev.is_file();

    if !disk_behind && !has_prev_in_bundle {
        return false;
    }

    if disk_behind {
        if delta_patch::update_app_bundle_version_strings(&app_root, CURRENT_VERSION).is_err() {
            return false;
        }
    }
    if has_prev_in_bundle {
        let bdir = crate::safety::home_dir().join("Library/Application Support/fxClear/Backups");
        let _ = fs::create_dir_all(&bdir);
        let target_bak = bdir.join(format!("fxClear-migrated-from-{}.prev", if disk_ver.is_empty() { "unknown" } else { &disk_ver }));
        if fs::rename(&macos_prev, &target_bak).is_err() {
            let _ = fs::copy(&macos_prev, &target_bak);
            let _ = fs::remove_file(&macos_prev);
        }
    }

    let cs = fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &app_root.to_string_lossy()], 60);
    if !cs.ok() { return false; }
    let verify = fsutil::run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &app_root.to_string_lossy()], 30);
    verify.ok()
}

fn gui_exe_to_app_root(exe: &Path) -> Option<std::path::PathBuf> {
    // .../xxx.app/Contents/MacOS/<bin>
    let macos = exe.parent()?;
    if macos.file_name()?.to_str()? != "MacOS" { return None; }
    let contents = macos.parent()?;
    if contents.file_name()?.to_str()? != "Contents" { return None; }
    let root = contents.parent()?;
    if root.extension()?.to_str()? != "app" { return None; }
    Some(root.to_path_buf())
}

fn read_disk_app_version(gui_bin: &Path) -> Option<String> {
    if let Some(app_root) = gui_bin.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
        let plist = app_root.join("Contents/Info.plist");
        if plist.is_file() {
            let r = fsutil::run_process("/usr/bin/plutil", &["-extract", "CFBundleShortVersionString", "raw", &plist.to_string_lossy()], 5);
            if r.ok() {
                let v = r.stdout.trim().to_string();
                if !v.is_empty() {
                    if is_newer_version(CURRENT_VERSION, &v) { return Some(CURRENT_VERSION.to_string()); }
                    return Some(v);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod post_delta_self_heal_unit_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn self_heal_repairs_info_plist_and_moves_prev_out_of_bundle() {
        // 跨线程共享 HOME 需文件锁（与项目其他改 HOME 测试一致的 flock 保护）
        let lock_file = fs::File::create("/tmp/fxc-test-exclusive-home.lock").unwrap();
        unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock_file), libc::LOCK_EX); }

        let orig_home = std::env::var("HOME").unwrap_or_default();
        let sand = std::env::temp_dir().join(format!("fxc_heal_home_{}", std::process::id()));
        let _ = fs::remove_dir_all(&sand);
        fs::create_dir_all(&sand).unwrap();
        unsafe { std::env::set_var("HOME", &sand); }

        // 在临时目录内构造 .app（带假主程序并真实 codesign）
        let app_root = sand.join("Fake.app");
        let macos = app_root.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        fs::write(app_root.join("Contents/Info.plist"), "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>0.4.4</string><key>CFBundleVersion</key><string>0.4.4</string></dict></plist>").unwrap();
        let exe = macos.join("fxClear");
        fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
        let mut perm = fs::metadata(&exe).unwrap().permissions();
        perm.set_mode(0o755);
        fs::set_permissions(&exe, perm).unwrap();
        // 老代码留下的包内 .prev
        let prev_in_app = macos.join("fxClear.prev");
        fs::write(&prev_in_app, "OLD_BACKUP_BYTES").unwrap();

        // 重签使初始状态有效
        let _ = fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &app_root.to_string_lossy()], 30);

        // 在临时沙盒中执行自举（跳过 temp_dir 自动忽略守卫）
        let changed = ensure_post_delta_bundle_consistency_impl(&exe, false);
        assert!(changed, "检测到 Info.plist 落后与包内 .prev 时必须执行自举");

        // 验证 Info.plist 被更新为当前编译版本
        let ver_now = fsutil::run_process("/usr/bin/plutil", &["-extract", "CFBundleShortVersionString", "raw", &app_root.join("Contents/Info.plist").to_string_lossy()], 5).stdout;
        assert_eq!(ver_now.trim(), CURRENT_VERSION);
        // 验证包内 .prev 已移出，备份存到 App 外 Backups
        assert!(!prev_in_app.exists(), "包内 fxClear.prev 必须移出");
        let bdir = sand.join("Library/Application Support/fxClear/Backups");
        let backed = fs::read_dir(&bdir).unwrap().count();
        assert!(backed >= 1, "App 外备份目录必须保留移出的旧二进制备份");

        // 验证 codesign 深度严格验证通过
        let verify = fsutil::run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &app_root.to_string_lossy()], 20);
        assert!(verify.ok(), "自举重签后 codesign 验证必须通过: {}", verify.stderr);

        // 幂等性：再次调用必须直接返回 false 不再改动
        let again = ensure_post_delta_bundle_consistency_impl(&exe, false);
        assert!(!again, "修复完成后再次调用必须幂等返回 false");

        unsafe { std::env::set_var("HOME", orig_home); }
        unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock_file), libc::LOCK_UN); }
        let _ = fs::remove_dir_all(&sand);
    }
}
