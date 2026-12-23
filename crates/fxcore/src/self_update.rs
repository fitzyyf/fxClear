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

fn read_disk_app_version(gui_bin: &Path) -> Option<String> {
    if let Some(app_root) = gui_bin.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
        let plist = app_root.join("Contents/Info.plist");
        if plist.is_file() {
            let r = fsutil::run_process("/usr/bin/plutil", &["-extract", "CFBundleShortVersionString", "raw", &plist.to_string_lossy()], 5);
            if r.ok() {
                let v = r.stdout.trim().to_string();
                if !v.is_empty() { return Some(v); }
            }
        }
    }
    None
}
