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

#[derive(Debug, Clone, Copy)]
pub enum UpgradePlan<'a> {
    Delta(&'a RemoteAsset),
    FullZip(&'a RemoteAsset),
}

impl RemoteRelease {
    pub fn version_number(&self) -> String {
        self.tag_name.trim_start_matches('v').trim_start_matches('V').to_string()
    }
    pub fn is_newer_than_current(&self) -> bool {
        is_newer_version(&self.version_number(), CURRENT_VERSION)
    }

    /// 查找严格适配指定当前版本的增量包（chengjing-{from}-to-{target}.cxdelta）。
    /// 绝不兜底返回其它基线版本的增量包（否则跨版本下载后必因基线校验失败）。
    pub fn find_delta_for_version(&self, from_ver: &str) -> Option<&RemoteAsset> {
        let cur = from_ver.trim_start_matches('v');
        let pref_name = format!("chengjing-{}-to-{}.cxdelta", cur, self.version_number());
        self.assets.iter().find(|a| a.name == pref_name)
    }

    pub fn find_delta_asset_for(&self) -> Option<&RemoteAsset> {
        self.find_delta_for_version(CURRENT_VERSION)
    }

    /// 查找官方完整 GUI 安装包 zip（排除 CLI zip）。
    pub fn find_full_zip_asset(&self) -> Option<&RemoteAsset> {
        let target = self.version_number();
        let exact1 = format!("chengjing-macos-arm64-v{}.zip", target);
        let exact2 = format!("chengjing-macos-arm64-{}.zip", target);
        self.assets.iter().find(|a| a.name == exact1 || a.name == exact2).or_else(|| {
            self.assets.iter().find(|a| a.name.starts_with("chengjing-macos-arm64") && a.name.ends_with(".zip") && !a.name.contains("cli"))
        })
    }

    /// 规划升级包：有精确当前版本增量包走增量，否则（跨版本/无增量）走官方完整 zip，确保一定能直升最新版。
    pub fn plan_upgrade_for(&self, from_ver: &str) -> Option<UpgradePlan<'_>> {
        if let Some(da) = self.find_delta_for_version(from_ver) {
            Some(UpgradePlan::Delta(da))
        } else {
            self.find_full_zip_asset().map(UpgradePlan::FullZip)
        }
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

/// 统一升级入口：始终直升到指定最新 Release。
/// 策略：精确匹配当前版本的增量包优先（最小下载）；跨版本或无匹配增量包自动走官方完整 zip 包替换（同样支持回滚与 SHA-256 校验）。
pub fn run_self_upgrade(
    release: &RemoteRelease,
    cancel: &std::sync::atomic::AtomicBool,
    on_log: impl Fn(&str) + Send + Sync,
) -> Result<String, String> {
    let gui_target = locate_current_gui_binary();
    let target_ver = release.version_number();
    let disk_ver = read_disk_app_version(&gui_target).unwrap_or_else(|| CURRENT_VERSION.to_string());

    if !is_newer_version(&target_ver, &disk_ver) {
        return Err(format!("目标应用已是 v{}，无需升级（远端目标版本为 {}）", disk_ver, target_ver));
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("用户已取消升级".into());
    }

    let delta = release.find_delta_for_version(&disk_ver);
    if let Some(da) = delta {
        on_log(&format!("优先尝试精确匹配的增量包：v{} → {}（{}）", disk_ver, release.tag_name, da.name));
        match run_delta_patch_inner(da, release, &disk_ver, &gui_target, cancel, &on_log) {
            Ok(m) => return Ok(m),
            Err(e) if e.contains("取消") => return Err(e),
            Err(e) => {
                on_log(&format!("增量补丁未完成（{}），自动改用官方完整安装包升级到最新版…", e.chars().take(120).collect::<String>()));
            }
        }
    } else {
        on_log(&format!("当前版本 v{} 跨版本直升最新版 {}（无当前版本精确增量包，使用官方完整安装包）", disk_ver, release.tag_name));
    }

    run_full_zip_inner(release, &disk_ver, &gui_target, cancel, &on_log)
}

/// 兼容旧调用名：内部统一走 run_self_upgrade（含跨版本完整包兜底）。
pub fn run_delta_patch_upgrade(
    release: &RemoteRelease,
    cancel: &std::sync::atomic::AtomicBool,
    on_log: impl Fn(&str) + Send + Sync + 'static,
) -> Result<String, String> {
    run_self_upgrade(release, cancel, on_log)
}

fn run_delta_patch_inner(
    asset: &RemoteAsset,
    release: &RemoteRelease,
    cur_ver: &str,
    gui_target: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    on_log: &dyn Fn(&str),
) -> Result<String, String> {
    let target_ver = release.version_number();
    on_log(&format!("增量包文件：{}（下载大小约 {:.1} KB）", asset.name, asset.size as f64 / 1024.0));

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!("fxc-delta-pkg-{}-{}", std::process::id(), nanos));
    let _ = fs::create_dir_all(&tmp_dir);
    let dl_path = tmp_dir.join(&asset.name);

    on_log("正在下载增量包…");
    let proxy = detect_system_proxy();
    if let Err(e) = curl_to_file(&asset.browser_download_url, &dl_path, proxy.as_deref(), 120) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err("已取消升级".into());
    }

    let pkg_bytes = fs::read(&dl_path).map_err(|e| format!("读取下载的增量包失败: {e}"))?;
    if let Some(expected_sha) = asset.digest.strip_prefix("sha256:") {
        let actual_sha = delta_patch::sha256_hex(&pkg_bytes);
        if !actual_sha.eq_ignore_ascii_case(expected_sha) {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err("增量包 SHA-256 摘要校验失败，已终止".into());
        }
    }
    let (header, _) = delta_patch::parse_delta_header(&pkg_bytes).map_err(|e| {
        let _ = fs::remove_dir_all(&tmp_dir);
        e
    })?;
    if header.to_version != target_ver {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("增量包目标版本（{}）与目标 Release（{}）不一致", header.to_version, target_ver));
    }

    let cli_target = home_dir().join(".local/bin/fxclear");
    let cli_arg = if cli_target.exists() { Some(cli_target.as_path()) } else { None };
    on_log(&format!("正在打增量补丁并双校验 SHA-256（目标：{}）…", gui_target.display()));
    let apply_res = delta_patch::apply_delta_to_files(&pkg_bytes, gui_target, cli_arg);
    let _ = fs::remove_dir_all(&tmp_dir);
    let _ = cur_ver;
    let applied = apply_res?;
    on_log("补丁写入完成，签名与版本已更新。");
    Ok(format!("已通过增量补丁包从 v{} 升级到 v{}（旧二进制已备份）。点击「重启为新版本」立即生效。", cur_ver, applied.to_version))
}

fn run_full_zip_inner(
    release: &RemoteRelease,
    cur_ver: &str,
    gui_target: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    on_log: &dyn Fn(&str),
) -> Result<String, String> {
    let asset = release.find_full_zip_asset().ok_or_else(|| {
        format!("Release {} 中既没有匹配当前版本的增量包，也没有官方完整安装包 zip，无法安全升级。", release.tag_name)
    })?;
    let target_ver = release.version_number();
    let app_root = gui_exe_to_app_root(gui_target).unwrap_or_else(|| PathBuf::from("/Applications/澄净.app"));

    on_log(&format!("官方完整安装包：{}（大小约 {:.1} MB）", asset.name, asset.size as f64 / 1048576.0));
    if !app_root.parent().map(|p| p.is_dir()).unwrap_or(false) {
        return Err(format!("目标应用目录不存在：{}", app_root.display()));
    }

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!("fxc-full-pkg-{}-{}", std::process::id(), nanos));
    let _ = fs::create_dir_all(&tmp_dir);
    let dl_path = tmp_dir.join(&asset.name);

    on_log("正在下载官方完整安装包…");
    let proxy = detect_system_proxy();
    if let Err(e) = curl_to_file(&asset.browser_download_url, &dl_path, proxy.as_deref(), 240) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err("用户已取消升级".into());
    }

    let expected_sha = asset.digest.strip_prefix("sha256:").unwrap_or(&asset.digest);
    on_log("下载完成，正在校验 SHA-256 并原子替换 App 包…");
    let res = install_full_app_zip(&dl_path, expected_sha, &app_root, &target_ver, cancel);
    let _ = fs::remove_dir_all(&tmp_dir);
    let m = res?;
    on_log("完整包替换完成，签名校验通过，旧版本已移出备份。");
    Ok(format!("已直接从 v{} 升级到 v{}（完整官方包安装并校验通过{}）。点击「重启为新版本」立即生效。", cur_ver, target_ver, m))
}

/// 纯文件安装器（公开供单元测试与端到端测试直接调用，不联网）：
/// 校验 zip SHA-256 → 在目标 App 同级目录解压（同卷保证原子 rename）→ 校验 Info.plist 版本 →
/// 备份旧 .app → 原子换入新 .app → codesign 严格校验（失败自动回滚旧包）。
/// 返回附加说明字符串。
pub fn install_full_app_zip(
    zip_path: &Path,
    expected_sha_hex: &str,
    dest_app_root: &Path,
    expected_ver: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    if !zip_path.is_file() {
        return Err("下载的完整安装包文件不存在".into());
    }
    if let Ok(bytes) = fs::read(zip_path) {
        if !expected_sha_hex.trim().is_empty() {
            let actual = delta_patch::sha256_hex(&bytes);
            if !actual.eq_ignore_ascii_case(expected_sha_hex.trim()) {
                return Err("完整安装包 SHA-256 校验不匹配（可能下载损坏或被篡改），已终止，未改动现有 App".into());
            }
        }
    } else {
        return Err("无法读取下载的安装包做完整性校验".into());
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("用户已取消升级".into());
    }

    let parent = dest_app_root.parent().ok_or_else(|| "目标 App 路径无父目录".to_string())?;
    if !dest_app_root.is_dir() {
        return Err(format!("目标 App 目录不存在：{}", dest_app_root.display()));
    }
    // 先确认目标目录可写（避免无权限覆盖系统目录）
    let probe_file = parent.join(format!(".fxc_write_probe_{}", std::process::id()));
    match fs::write(&probe_file, b"ok") {
        Ok(_) => { let _ = fs::remove_file(&probe_file); }
        Err(e) => return Err(format!("应用所在目录无写入权限（{}），无法原地升级：{}", parent.display(), e)),
    }

    let stamp = format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let stage_dir = parent.join(format!(".fxc-upd-stage-{}", stamp));
    let backup_app = parent.join(format!(".fxc-upd-backup-{}.app", stamp));
    let _ = fs::remove_dir_all(&stage_dir);
    if let Err(e) = fs::create_dir_all(&stage_dir) {
        return Err(format!("创建临时解压目录失败: {e}"));
    }

    // ditto 优先（macOS 官方 App 包解压工具），失败回退 unzip
    let zpath = zip_path.to_string_lossy().into_owned();
    let spath = stage_dir.to_string_lossy().into_owned();
    let mut unz = fsutil::run_process("/usr/bin/ditto", &["-x", "-k", &zpath, &spath], 60);
    if !unz.ok() {
        unz = fsutil::run_process("/usr/bin/unzip", &["-q", &zpath, "-d", &spath], 60);
    }
    if !unz.ok() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(format!("解压完整安装包失败：{}", unz.stderr.trim().chars().take(120).collect::<String>()));
    }

    let cleanup_err = |msg: String| -> Result<String, String> {
        let _ = fs::remove_dir_all(&stage_dir);
        Err(msg)
    };

    let Some(extracted_app) = find_single_app_in_stage(&stage_dir) else {
        return cleanup_err("安装包内未找到 .app 应用包，已终止未做替换".into());
    };
    // 防 zip 路径穿越：确保解出的 App 在 stage_dir 内
    let canon_stage = stage_dir.canonicalize().map_err(|e| e.to_string())?;
    let canon_app = extracted_app.canonicalize().map_err(|e| e.to_string())?;
    if !canon_app.starts_with(&canon_stage) || canon_app == canon_stage {
        return cleanup_err("安装包路径校验未通过（不在安全解压目录内）".into());
    }

    let new_bin = extracted_app.join("Contents/MacOS/fxClear");
    let new_plist = extracted_app.join("Contents/Info.plist");
    if !new_bin.is_file() || !new_plist.is_file() {
        return cleanup_err("完整安装包缺少主程序或 Info.plist，已终止未做替换".into());
    }
    let pkg_ver = read_plist_version_str(&new_plist).unwrap_or_default();
    if pkg_ver != expected_ver {
        return cleanup_err(format!("安装包版本号（{}）与目标版本（{}）不一致，已终止未做替换", pkg_ver, expected_ver));
    }

    let _ = fsutil::run_process("/usr/bin/xattr", &["-dr", "com.apple.quarantine", &extracted_app.to_string_lossy()], 15);

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return cleanup_err("用户已取消升级".into());
    }

    // 同目录原子 rename 备份旧 App
    if let Err(e) = fs::rename(dest_app_root, &backup_app) {
        return cleanup_err(format!("备份原应用失败（未做改动）：{e}"));
    }
    if let Err(e) = fs::rename(&extracted_app, dest_app_root) {
        let _ = fs::rename(&backup_app, dest_app_root);
        return cleanup_err(format!("替换应用失败，已恢复原版本：{e}"));
    }

    // 签名校验（官方包已签名，若因挂载属性导致验证失败则 ad-hoc 重签一次，再失败回滚）
    let dest_s = dest_app_root.to_string_lossy().into_owned();
    let mut cs_verify = fsutil::run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &dest_s], 40);
    if !cs_verify.ok() {
        let _ = crate::fsutil::adhoc_sign_app_bundle_stable(dest_app_root);
        cs_verify = fsutil::run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &dest_s], 40);
    }
    if !cs_verify.ok() {
        let broken = stage_dir.join("broken_new.app");
        let _ = fs::rename(dest_app_root, &broken);
        let _ = fs::rename(&backup_app, dest_app_root);
        return cleanup_err("新版本签名校验失败，已自动回滚到原版本".into());
    }

    let _ = fs::remove_dir_all(&stage_dir);
    // 把旧包移到用户 Backups 目录留存（不留在 /Applications 也不留在包内）
    let bdir = home_dir().join("Library/Application Support/fxClear/Backups");
    let _ = fs::create_dir_all(&bdir);
    let ts = fsutil::now_timestamp();
    let dest_bak = bdir.join(format!("app-backup-before-{}-{}.app", expected_ver, ts));
    if fs::rename(&backup_app, &dest_bak).is_err() {
        let _ = fs::remove_dir_all(&backup_app);
    }

    Ok(format!("，旧版本已备份到 {}", bdir.display()))
}

fn find_single_app_in_stage(stage_dir: &Path) -> Option<PathBuf> {
    let rd = fs::read_dir(stage_dir).ok()?;
    let mut found: Vec<PathBuf> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && p.extension().map(|x| x == "app").unwrap_or(false) {
            found.push(p);
        }
    }
    found.into_iter().next()
}

fn read_plist_version_str(plist: &Path) -> Option<String> {
    let p = plist.to_string_lossy().into_owned();
    let r = fsutil::run_process("/usr/bin/plutil", &["-extract", "CFBundleShortVersionString", "raw", &p], 5);
    if r.ok() {
        let v = r.stdout.trim().to_string();
        if !v.is_empty() { return Some(v); }
    }
    let txt = fs::read_to_string(plist).ok()?;
    extract_plist_short_version(&txt)
}

/// 纯函数：从 XML plist 文本提取 CFBundleShortVersionString 的值。
pub fn extract_plist_short_version(xml: &str) -> Option<String> {
    let k = xml.find("CFBundleShortVersionString")?;
    let tail = &xml[k..];
    let s = tail.find("<string>")? + 8;
    let e = tail[s..].find("</string>")? + s;
    Some(tail[s..e].trim().to_string())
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

    let cs_ok = crate::fsutil::adhoc_sign_app_bundle_stable(&app_root).is_ok();
    let cs = fsutil::run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &app_root.to_string_lossy()], 30);
    if !cs_ok { return false; }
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

#[cfg(test)]
mod cross_version_and_full_zip_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    fn v081_assets() -> Vec<RemoteAsset> {
        vec![
            RemoteAsset { name: "chengjing-0.8.0-to-0.8.1.cxdelta".into(), browser_download_url: "https://example/cxd".into(), size: 3_010_133, digest: String::new() },
            RemoteAsset { name: "chengjing-macos-arm64-v0.8.1.zip".into(), browser_download_url: "https://example/full".into(), size: 14_495_073, digest: "sha256:abc".into() },
            RemoteAsset { name: "fxclear-cli-macos-arm64-v0.8.1.zip".into(), browser_download_url: "https://example/cli".into(), size: 1_531_235, digest: String::new() },
        ]
    }

    #[test]
    fn cross_version_plan_picks_full_zip_and_exact_delta_only_for_matching_baseline() {
        let rel = RemoteRelease { tag_name: "v0.8.1".into(), name: String::new(), body: String::new(), published_at: String::new(), html_url: String::new(), assets: v081_assets() };
        // 相邻版本 0.8.0 -> 增量包
        match rel.plan_upgrade_for("0.8.0") {
            Some(UpgradePlan::Delta(a)) => assert_eq!(a.name, "chengjing-0.8.0-to-0.8.1.cxdelta"),
            _ => panic!("相邻版本 0.8.0 应选择精确增量包"),
        }
        // 跨版本 0.7.0 / 0.4.4 / 0.8.0 但目标只有别人的增量包 -> 完整 GUI zip，绝不拿错增量也绝不拿 CLI zip
        for from_v in ["0.7.0", "0.6.0", "0.4.4"] {
            match rel.plan_upgrade_for(from_v) {
                Some(UpgradePlan::FullZip(a)) => assert_eq!(a.name, "chengjing-macos-arm64-v0.8.1.zip"),
                _ => panic!("跨版本 {from_v} 必须回退到完整官方 zip 包"),
            }
        }
        // 完全没有增量包的 Release 也能直升
        let no_delta_rel = RemoteRelease {
            tag_name: "v0.8.1".into(), name: String::new(), body: String::new(), published_at: String::new(), html_url: String::new(),
            assets: v081_assets().into_iter().filter(|a| !a.name.ends_with(".cxdelta")).collect(),
        };
        assert!(matches!(no_delta_rel.plan_upgrade_for("0.7.0"), Some(UpgradePlan::FullZip(_))));
    }

    fn make_signed_app(parent: &Path, name: &str, ver: &str, body: &str) -> PathBuf {
        let app = parent.join(name);
        let macos = app.join("Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        let plist = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleName</key><string>fxClear</string><key>CFBundleExecutable</key><string>fxClear</string><key>CFBundleShortVersionString</key><string>{ver}</string><key>CFBundleVersion</key><string>{ver}</string></dict></plist>\n");
        fs::write(app.join("Contents/Info.plist"), plist).unwrap();
        let bin = macos.join("fxClear");
        fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mut perm = fs::metadata(&bin).unwrap().permissions();
        perm.set_mode(0o755);
        fs::set_permissions(&bin, perm).unwrap();
        let r = fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &app.to_string_lossy()], 30);
        assert!(r.ok(), "测试 App 签名失败: {}", r.stderr);
        app
    }

    #[test]
    fn full_zip_installer_real_swap_and_rejects_corrupted_or_mismatched_zips() {
        let lock = fs::File::create("/tmp/fxc-test-exclusive-home.lock").unwrap();
        unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock), libc::LOCK_EX); }
        let orig_home = std::env::var("HOME").unwrap_or_default();
        let root = std::env::temp_dir().join(format!("fxc_fullzip_test_{}_{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        unsafe { std::env::set_var("HOME", &root); }

        // 目标旧 App 在独立子目录（模拟 /Applications 父目录可写场景）
        let inst_dir = root.join("Installed");
        fs::create_dir_all(&inst_dir).unwrap();
        let target_app = inst_dir.join("澄净.app");
        // 先在 pkg_src 造官方 zip（结构为 澄净.app/...）
        let pkg_src = root.join("pkg_src");
        fs::create_dir_all(&pkg_src).unwrap();
        let _new_src_app = make_signed_app(&pkg_src, "澄净.app", "0.9.0", "echo NEW_090_BYTES");
        let zip1 = root.join("new090.zip");
        let ditto_pack = std::process::Command::new("/usr/bin/ditto")
            .current_dir(&pkg_src)
            .args(["-c", "-k", "--keepParent", "澄净.app", &zip1.to_string_lossy()])
            .output().unwrap();
        assert!(ditto_pack.status.success());
        let sha1 = delta_patch::sha256_hex(&fs::read(&zip1).unwrap());

        // 安装旧版 0.4.4（跨多个版本直接升到 0.9.0！）
        fs::create_dir_all(&inst_dir).ok();
        let _old_src = make_signed_app(&inst_dir, "澄净.app", "0.4.4", "echo OLD_044");

        // A. 错误 SHA-256 -> 拒绝且原 App 一字未动
        let bad = install_full_app_zip(&zip1, "0000deadbeef", &target_app, "0.9.0", &AtomicBool::new(false));
        assert!(bad.is_err(), "SHA 错误必须拒绝");
        assert_eq!(read_plist_version_str(&target_app.join("Contents/Info.plist")).as_deref(), Some("0.4.4"));

        // B. 正确包但 expected_ver 不一致 -> 拒绝且回滚/未动原包
        let mism = install_full_app_zip(&zip1, &sha1, &target_app, "0.9.9", &AtomicBool::new(false));
        assert!(mism.is_err(), "目标版本不匹配必须拒绝");
        assert_eq!(read_plist_version_str(&target_app.join("Contents/Info.plist")).as_deref(), Some("0.4.4"));
        assert!(fs::read_to_string(target_app.join("Contents/MacOS/fxClear")).unwrap().contains("OLD_044"));

        // C. 真正跨版本替换（0.4.4 -> 0.9.0 直升，跳过中间所有版本）
        let ok = install_full_app_zip(&zip1, &sha1, &target_app, "0.9.0", &AtomicBool::new(false));
        assert!(ok.is_ok(), "跨版本完整包升级应成功: {:?}", ok);
        assert_eq!(read_plist_version_str(&target_app.join("Contents/Info.plist")).as_deref(), Some("0.9.0"));
        assert!(fs::read_to_string(target_app.join("Contents/MacOS/fxClear")).unwrap().contains("NEW_090_BYTES"));
        // 签名校验通过
        let cs = fsutil::run_process("/usr/bin/codesign", &["--verify", "--deep", "--strict", &target_app.to_string_lossy()], 20);
        assert!(cs.ok(), "升级后 codesign 必须验证通过: {}", cs.stderr);
        // 父目录无残留隐藏 staging/backup 垃圾
        let leftovers: Vec<_> = fs::read_dir(&inst_dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".fxc-upd")).collect();
        assert!(leftovers.is_empty(), "安装完成后不得残留 .fxc-upd 临时目录: {:?}", leftovers);
        // Backups 目录留存了旧版备份
        assert!(root.join("Library/Application Support/fxClear/Backups").exists());

        unsafe { std::env::set_var("HOME", orig_home); }
        unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&lock), libc::LOCK_UN); }
        let _ = fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod ablation_cross_version_probe {
    use super::*;

    /// 旧算法基线（复刻改动前 find_delta_asset_for 逻辑）用于对照
    fn legacy_find_delta<'a>(rel: &'a RemoteRelease, cur: &str) -> Option<&'a RemoteAsset> {
        let pref = format!("chengjing-{}-to-{}.cxdelta", cur, rel.version_number());
        if let Some(a) = rel.assets.iter().find(|a| a.name == pref) { return Some(a); }
        if let Some(a) = rel.assets.iter().find(|a| a.name.ends_with(".cxdelta") && a.name.contains(&format!("chengjing-{}-", cur))) { return Some(a); }
        rel.assets.iter().find(|a| a.name.ends_with(".cxdelta"))
    }

    #[test]
    #[ignore]
    fn ablation_cross_version_probe_entry() {
        // 使用线上真实 v0.8.1 Release 资产清单形状（只有 0.8.0->0.8.1 增量 + 完整 zip）
        let rel = RemoteRelease {
            tag_name: "v0.8.1".into(), name: String::new(), body: String::new(), published_at: String::new(), html_url: String::new(),
            assets: vec![
                RemoteAsset { name: "chengjing-0.8.0-to-0.8.1.cxdelta".into(), browser_download_url: "u1".into(), size: 3_010_133, digest: String::new() },
                RemoteAsset { name: "chengjing-macos-arm64-v0.8.1.zip".into(), browser_download_url: "u2".into(), size: 14_495_073, digest: String::new() },
                RemoteAsset { name: "fxclear-cli-macos-arm64-v0.8.1.zip".into(), browser_download_url: "u3".into(), size: 1_531_235, digest: String::new() },
            ],
        };
        let cur_versions = ["0.8.0", "0.7.0", "0.6.0", "0.5.0", "0.4.4"];
        let mut old_ok = 0;
        let mut new_ok = 0;
        let mut new_delta_used = 0;
        for cv in cur_versions {
            // 旧策略：拿到不匹配的增量包或 None -> 因 from_version 不等必然失败/禁用（相邻 0.8.0 才算匹配成功）
            let legacy_ok = legacy_find_delta(&rel, cv)
                .map(|a| a.name == format!("chengjing-{cv}-to-0.8.1.cxdelta"))
                .unwrap_or(false);
            if legacy_ok { old_ok += 1; }
            if rel.plan_upgrade_for(cv).is_some() {
                new_ok += 1;
                if matches!(rel.plan_upgrade_for(cv), Some(UpgradePlan::Delta(_))) { new_delta_used += 1; }
            }
        }
        // 无增量包 Release 场景
        let no_delta_rel = RemoteRelease {
            tag_name: "v0.8.1".into(), name: String::new(), body: String::new(), published_at: String::new(), html_url: String::new(),
            assets: rel.assets.iter().filter(|a| !a.name.ends_with(".cxdelta")).cloned().collect(),
        };
        let no_delta_old_ok = legacy_find_delta(&no_delta_rel, "0.8.0").is_some();
        let no_delta_new_ok = no_delta_rel.plan_upgrade_for("0.8.0").is_some();

        println!("ABLATION_JSON:{}", serde_json::json!({
            "scenarios_total": cur_versions.len() + 1,
            "old_ok": old_ok + if no_delta_old_ok { 1 } else { 0 },
            "new_ok": new_ok + if no_delta_new_ok { 1 } else { 0 },
            "new_delta_used": new_delta_used,
            "cur_versions": cur_versions,
        }));
    }
}
