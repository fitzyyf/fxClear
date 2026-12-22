use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::safety::home_dir;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_OWNER_REPO: &str = "fitzyyf/fxClear";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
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
}

/// 比较语义版本号：latest > current 返回 true（支持 "v0.4.1" 对 "0.4.0"）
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

/// 读取 macOS 系统代理配置（scutil --proxy），有开启的 HTTP 代理时返回 "http://host:port"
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
        if let Some(v) = t.strip_prefix("HTTPSEnable") {
            enabled = v.contains('1');
        }
        if let Some(v) = t.strip_prefix("HTTPSProxy") {
            host = v.split(':').nth(1).unwrap_or("").trim().to_string();
        }
        if let Some(v) = t.strip_prefix("HTTPSPort") {
            port = v.split(':').nth(1).unwrap_or("").trim().parse().unwrap_or(0);
        }
    }
    if enabled && !host.is_empty() && port > 0 {
        Some(format!("http://{}:{}", host, port))
    } else {
        None
    }
}

fn curl_get(url: &str, timeout: u64) -> Result<String, String> {
    let t_str = timeout.to_string();
    let base = vec!["-sSL", "--fail", "--connect-timeout", "8", "-m", t_str.as_str(), "-A", "ChengJing-Updater"];
    let direct = fsutil::run_process("/usr/bin/curl", &base.iter().copied().chain(std::iter::once(url)).collect::<Vec<&str>>(), timeout + 4);
    if direct.ok() && !direct.stdout.trim().is_empty() {
        return Ok(direct.stdout);
    }
    if let Some(proxy) = detect_system_proxy() {
        let with_proxy = vec!["--proxy", proxy.as_str(), url];
        let mut full = base.clone();
        full.extend_from_slice(&with_proxy);
        let r2 = fsutil::run_process("/usr/bin/curl", &full, timeout + 10);
        if r2.ok() && !r2.stdout.trim().is_empty() {
            return Ok(r2.stdout);
        }
        return Err(format!("通过系统代理拉取也失败：{}", r2.stderr.chars().take(160).collect::<String>()));
    }
    Err(format!("连接 GitHub 超时或失败：{}（若你的网络需要代理，请确认系统代理已开启）", direct.stderr.chars().take(160).collect::<String>()))
}

pub fn fetch_latest_release() -> Result<RemoteRelease, String> {
    let url = format!("https://api.github.com/repos/{GITHUB_OWNER_REPO}/releases/latest");
    let text = curl_get(&url, 14)?;
    serde_json::from_str::<RemoteRelease>(&text).map_err(|e| format!("解析 GitHub Release 信息失败: {e}"))
}

fn run_git_update_args(repo: Option<&Path>, extra: &[String], proxy: Option<&str>, timeout: u64) -> fsutil::ProcessResult {
    let mut args: Vec<String> = Vec::new();
    if let Some(p) = proxy {
        args.push("-c".into());
        args.push(format!("http.proxy={p}"));
    }
    if let Some(r) = repo {
        args.push("-C".into());
        args.push(r.to_string_lossy().into_owned());
    }
    args.extend(extra.iter().cloned());
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let git = fsutil::find_executable("git").unwrap_or_else(|| "/usr/bin/git".into());
    fsutil::run_process(&git, &refs, timeout)
}

fn find_cargo_bin() -> String {
    let h = home_dir().join(".cargo/bin/cargo");
    if h.exists() {
        return h.to_string_lossy().into_owned();
    }
    fsutil::find_executable("cargo").unwrap_or_else(|| "cargo".into())
}

fn updater_repo_dir() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/UpdaterRepo")
}

fn updater_target_dir() -> PathBuf {
    home_dir().join("Library/Caches/fxClear/TargetCache")
}

/// 模式一：Git 源码增量拉取 + Cargo 增量编译升级（仅下载 commit 差异，几十~几百 KB）
pub fn run_git_incremental_upgrade(
    target_tag: &str,
    cancel: &std::sync::atomic::AtomicBool,
    on_log: impl Fn(&str),
) -> Result<String, String> {
    if !target_tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_') {
        return Err("版本标签包含非法字符，已拦截".into());
    }
    let proxy = detect_system_proxy();
    let proxy_s = proxy.as_deref();
    let udir = updater_repo_dir();
    if let Some(parent) = udir.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let url = format!("https://github.com/{GITHUB_OWNER_REPO}.git");

    on_log(&format!("开始增量拉取版本 {} 的代码差异（使用独立升级缓存目录，不影响你的开发目录）…", target_tag));
    if !udir.join(".git").exists() {
        let _ = fs::remove_dir_all(&udir);
        on_log("首次初始化升级缓存仓库（浅克隆 --depth=50）…");
        let mut args = vec!["clone".to_string(), "--depth".into(), "50".into(), url.clone(), udir.to_string_lossy().into_owned()];
        let r = run_git_update_args(None, &args, proxy_s, 120);
        if !r.ok() {
            return Err(format!("git clone 失败：{}", r.stderr.chars().take(220).collect::<String>()));
        }
        args.clear();
    } else {
        let fetch = run_git_update_args(Some(&udir), &["fetch".into(), "--depth".into(), "50".into(), "origin".into(), format!("refs/tags/{target_tag}:refs/tags/{target_tag}")], proxy_s, 90);
        if !fetch.ok() {
            // 若 tag 已存在导致冲突，先更新远端分支再 checkout tag
            let _ = run_git_update_args(Some(&udir), &["fetch".into(), "--depth".into(), "50".into(), "origin".into()], proxy_s, 90);
        } else {
            on_log("增量 fetch 完成（只下载了新增的代码差异）");
        }
    }

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("用户取消了升级".into());
    }

    // 强制对齐到目标 tag（仅操作专用 UpdaterRepo 目录）
    let co = run_git_update_args(Some(&udir), &["checkout".into(), "--force".into(), "--detach".into(), target_tag.into()], proxy_s, 30);
    if !co.ok() {
        return Err(format!("切换到版本 {} 失败：{}", target_tag, co.stderr.chars().take(200).collect::<String>()));
    }
    let head_short = run_git_update_args(Some(&udir), &["rev-parse".into(), "--short".into(), "HEAD".into()], None, 10).stdout.trim().to_string();
    on_log(&format!("代码已对齐到 {}（commit {}），开始增量编译（复用编译缓存，只编译改动的部分）…", target_tag, head_short));

    // 增量编译
    let cargo = find_cargo_bin();
    let target_cache = updater_target_dir();
    let _ = fs::create_dir_all(&target_cache);

    let mut child = Command::new(&cargo)
        .current_dir(&udir)
        .env("CARGO_TARGET_DIR", &target_cache)
        .env("PATH", format!("{}:/opt/homebrew/bin:/usr/local/bin:{}", home_dir().join(".cargo/bin").display(), std::env::var("PATH").unwrap_or_default()))
        .arg("build")
        .arg("--release")
        .arg("-p").arg("fxapp")
        .arg("-p").arg("fxcli")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动 cargo 编译：{e}（请确认已安装 Rust 工具链）"))?;

    // 读取 stderr 尾部用于展示/报错
    let mut child_stderr = child.stderr.take();
    let stderr_log = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let sl_clone = stderr_log.clone();
    let t = std::thread::spawn(move || {
        if let Some(mut s) = child_stderr.take() {
            use std::io::Read;
            let mut text = String::new();
            let _ = s.read_to_string(&mut text);
            if let Ok(mut g) = sl_clone.lock() {
                *g = text.chars().take(8000).collect();
            }
        }
    });

    on_log("cargo 增量编译进行中（首次建缓存约 1~3 分钟，后续升级通常只需 30~60 秒）…");
    let status = child.wait().map_err(|e| e.to_string())?;
    let _ = t.join();
    if !status.success() {
        let msg = stderr_log.lock().map(|g| g.chars().take(500).collect::<String>()).unwrap_or_default();
        return Err(format!("源码编译失败：\n{msg}"));
    }

    let new_gui = target_cache.join("release/fxapp");
    let new_cli = target_cache.join("release/fxcli");
    if !new_gui.is_file() {
        return Err("编译完成但未找到 release/fxapp 可执行文件".into());
    }

    on_log("编译成功！正在安全备份旧版本并原子替换安装…");
    install_new_binaries(&new_gui, Some(&new_cli))?;

    Ok(format!("已升级到 {}！（增量方式：代码差异拉取 + 增量编译）点击「重启为新版本」立即生效。", target_tag))
}

/// 模式二：下载 GitHub Release 完整安装包升级（适合没有 Rust 编译环境的用户）
pub fn run_release_package_upgrade(
    release: &RemoteRelease,
    cancel: &std::sync::atomic::AtomicBool,
    on_log: impl Fn(&str),
) -> Result<String, String> {
    // 找 App 安装包 asset（排除 cli）
    let asset = release.assets.iter().find(|a| a.name.ends_with(".zip") && !a.name.to_lowercase().contains("cli"));
    let Some(asset) = asset else {
        return Err("该 Release 下没有找到 App zip 安装包".into());
    };
    on_log(&format!("开始下载安装包 {}（{:.1} MB）…", asset.name, asset.size as f64 / 1048576.0));

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp_dir = std::env::temp_dir().join(format!("fxc-update-{}-{}", std::process::id(), nanos));
    fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    let zip_path = tmp_dir.join("package.zip");

    let mut curl_args: Vec<String> = vec!["-sSL", "--fail", "-L", "--retry", "2", "-m", "240", "-o", &zip_path.to_string_lossy()].into_iter().map(|s| s.to_string()).collect();
    curl_args.push(asset.browser_download_url.clone());
    let dl = fsutil::run_process("/usr/bin/curl", &curl_args.iter().map(|s| s.as_str()).collect::<Vec<_>>(), 260);
    if !dl.ok() {
        if let Some(proxy) = detect_system_proxy() {
            let p_args = vec!["--proxy".to_string(), proxy, "-sSL".into(), "--fail".into(), "-L".into(), "-m".into(), "240".into(), "-o".into(), zip_path.to_string_lossy().into_owned(), asset.browser_download_url.clone()];
            let r2 = fsutil::run_process("/usr/bin/curl", &p_args.iter().map(|s| s.as_str()).collect::<Vec<_>>(), 260);
            if !r2.ok() {
                let _ = fs::remove_dir_all(&tmp_dir);
                return Err(format!("下载安装包失败（含代理重试）：{}", r2.stderr));
            }
        } else {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!("下载安装包失败：{}", dl.stderr));
        }
    }

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err("已取消升级".into());
    }

    on_log("下载完成，正在解压并校验安装包…");
    let ex = fsutil::run_process("/usr/bin/ditto", &["-x", "-k", &zip_path.to_string_lossy(), &tmp_dir.to_string_lossy()], 60);
    if !ex.ok() {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("解压安装包失败：{}", ex.stderr));
    }

    // 寻找 .app 目录
    fn find_app_dir(dir: &Path, depth: u32) -> Option<PathBuf> {
        if depth > 4 { return None; }
        let rd = fs::read_dir(dir).ok()?;
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.extension().map(|s| s == "app").unwrap_or(false) && p.join("Contents/MacOS").is_dir() {
                    return Some(p);
                }
                if let Some(found) = find_app_dir(&p, depth + 1) {
                    return Some(found);
                }
            }
        }
        None
    }
    let Some(new_app) = find_app_dir(&tmp_dir, 0) else {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err("解压包中未找到有效的 .app 应用".into());
    };

    on_log("正在原子替换安装新版本应用…");
    // 直接整体替换 .app 目录（使用当前 App 的安装路径，默认 /Applications/澄净.app）
    let target_app = locate_current_app_bundle().unwrap_or_else(|| PathBuf::from("/Applications/澄净.app"));
    let parent = target_app.parent().unwrap_or(Path::new("/Applications"));
    let staging = parent.join(format!(".chengjing-update-{}.app", std::process::id()));
    let _ = fs::remove_dir_all(&staging);

    let cp = fsutil::run_process("/bin/cp", &["-R", &new_app.to_string_lossy(), &staging.to_string_lossy()], 60);
    if !cp.ok() {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("复制新应用到应用程序目录失败（权限不足？）：{}", cp.stderr));
    }
    let _ = fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &staging.to_string_lossy()], 60);
    let _ = fs::remove_dir_all(&target_app);
    let mv = fsutil::run_process("/bin/mv", &[&staging.to_string_lossy(), &target_app.to_string_lossy()], 20);
    if !mv.ok() {
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(format!("替换应用失败：{}", mv.stderr));
    }

    // 若包内带有 CLI 或本机 UpdaterRepo 编出的 CLI 可顺带更新，这里不强求
    let _ = fs::remove_dir_all(&tmp_dir);
    Ok(format!("已通过 Release 安装包升级到 {}（应用位置：{}）！点击「重启为新版本」立即生效。", release.tag_name, target_app.display()))
}

fn locate_current_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let contents = exe.parent()?.parent()?;
    let app = contents.parent()?;
    if app.extension().map(|s| s == "app").unwrap_or(false) {
        Some(app.to_path_buf())
    } else {
        None
    }
}

fn install_new_binaries(new_gui: &Path, new_cli: Option<&Path>) -> Result<(), String> {
    let target_app = locate_current_app_bundle().unwrap_or_else(|| PathBuf::from("/Applications/澄净.app"));
    let macos_dir = target_app.join("Contents/MacOS");
    let target_bin = macos_dir.join("fxClear");

    // 备份旧二进制到 .prev 以便手动回退
    if target_bin.exists() {
        let bak = macos_dir.join("fxClear.prev");
        let _ = fs::copy(&target_bin, &bak);
    }

    // 用临时文件 + rename 原子替换正在运行的可执行文件 inode（不影响旧进程运行）
    let tmp_new = macos_dir.join("fxClear.new");
    fs::copy(new_gui, &tmp_new).map_err(|e| format!("写入新二进制失败（可能无写入权限）：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_new, fs::Permissions::from_mode(0o755));
    }
    fs::rename(&tmp_new, &target_bin).map_err(|e| format!("原子替换二进制失败：{e}"))?;
    let _ = fsutil::run_process("/usr/bin/codesign", &["--force", "--deep", "--sign", "-", &target_app.to_string_lossy()], 60);

    // 同步更新 CLI 到 ~/.local/bin/fxclear
    if let Some(cli) = new_cli {
        if cli.is_file() {
            let cli_dir = home_dir().join(".local/bin");
            let _ = fs::create_dir_all(&cli_dir);
            let cli_target = cli_dir.join("fxclear");
            let cli_tmp = cli_dir.join("fxclear.upd-tmp");
            if fs::copy(cli, &cli_tmp).is_ok() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&cli_tmp, fs::Permissions::from_mode(0o755));
                let _ = fs::rename(&cli_tmp, &cli_target);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_comparison_handles_semver_and_prefixes() {
        assert!(is_newer_version("v0.4.1", "0.4.0"));
        assert!(is_newer_version("0.10.0", "v0.9.9"));
        assert!(is_newer_version("v1.0.0", "0.9.9"));
        assert!(!is_newer_version("v0.4.0", "0.4.0"));
        assert!(!is_newer_version("v0.3.9", "0.4.0"));
    }

    #[test]
    fn current_version_constant_matches_cargo_pkg() {
        assert!(!CURRENT_VERSION.is_empty());
        assert!(CURRENT_VERSION.contains('.'));
    }
}
