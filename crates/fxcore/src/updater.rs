use std::os::unix::process::CommandExt;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::app_inventory::list_installed_apps;
use crate::fsutil;
use crate::models::AppSource;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    BrewCask,
    BrewFormula,
    AppStore,
    SelfUpdate,
}

impl UpdateKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::BrewCask => "Brew Cask",
            Self::BrewFormula => "Brew Formula",
            Self::AppStore => "App Store",
            Self::SelfUpdate => "应用自更新",
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpdateCandidate {
    pub id: String,
    pub name: String,
    pub path: String,
    pub bundle_id: String,
    pub kind: UpdateKind,
    pub brew_token: Option<String>,
    pub current_version: String,
    pub latest_version: String,
    pub size_bytes: u64,
}

impl UpdateCandidate {
    pub fn upgradable_via_brew(&self) -> bool {
        matches!(self.kind, UpdateKind::BrewCask | UpdateKind::BrewFormula) && self.brew_token.is_some()
    }

    /// 支持一键自动升级（Brew 包 或 通过 mas 检测到的 App Store 过期项）
    pub fn one_click_command(&self) -> Option<Vec<String>> {
        if self.upgradable_via_brew() {
            if let Some(brew) = fsutil::find_executable("brew") {
                return Some(brew_upgrade_command(self.kind, &brew, self.brew_token.as_deref().unwrap_or("")));
            }
            return None;
        }
        if self.kind == UpdateKind::AppStore {
            if let Some(adam_id) = self.id.strip_prefix("mas:") {
                if !adam_id.is_empty() && adam_id.chars().all(|c| c.is_ascii_digit()) {
                    if let Some(mas) = crate::system_update::find_mas_executable() {
                        return Some(vec![mas, "upgrade".into(), adam_id.to_string()]);
                    }
                }
            }
        }
        None
    }

    pub fn can_one_click(&self) -> bool {
        self.one_click_command().is_some()
    }
}

pub fn brew_upgrade_command(kind: UpdateKind, brew_exe: &str, token: &str) -> Vec<String> {
    match kind {
        UpdateKind::BrewCask => vec![brew_exe.into(), "upgrade".into(), "--cask".into(), token.into()],
        UpdateKind::BrewFormula => vec![brew_exe.into(), "upgrade".into(), token.into()],
        _ => Vec::new(),
    }
}

/// 检测可升级项（Brew 通过 brew outdated；其余 App Store / 自更新软件返回渠道信息）
pub fn check_updates<F>(include_other_channels: bool, mut progress: F) -> Vec<UpdateCandidate>
where
    F: FnMut(&str),
{
    let mut out: Vec<UpdateCandidate> = Vec::new();
    let installed = list_installed_apps(false);
    let brew = fsutil::find_executable("brew");

    if let Some(brew_exe) = &brew {
        progress("正在运行 brew outdated --json=v2 --greedy 检查新版本（访问网络可能需要十几秒）…");
        let mut res = fsutil::run_process(brew_exe, &["outdated", "--json=v2", "--greedy"], 120);
        if !res.ok() || res.stdout.trim().is_empty() {
            progress("--greedy 查询超时或失败，回退到本地元数据 brew outdated --json=v2…");
            res = fsutil::run_process(brew_exe, &["outdated", "--json=v2"], 30);
        }
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&res.stdout) {
            if let Some(casks) = json.get("casks").and_then(|v| v.as_array()) {
                for c in casks {
                    let token = c.get("token").and_then(|v| v.as_str()).unwrap_or("");
                    if token.is_empty() {
                        continue;
                    }
                    let latest = pick_latest(&c);
                    let cur = pick_installed(&c);
                    let matched = installed.iter().find(|a| {
                        a.brew_token.as_deref() == Some(token) && a.source == AppSource::HomebrewCask
                    });
                    out.push(UpdateCandidate {
                        id: format!("cask:{token}"),
                        name: matched.map(|m| m.name.clone()).unwrap_or_else(|| token.to_string()),
                        path: matched.map(|m| m.path.clone()).unwrap_or_else(|| format!("/opt/homebrew/Caskroom/{token}")),
                        bundle_id: matched.map(|m| m.bundle_id.clone()).unwrap_or_default(),
                        kind: UpdateKind::BrewCask,
                        brew_token: Some(token.to_string()),
                        current_version: cur,
                        latest_version: latest,
                        size_bytes: matched.map(|m| m.size_bytes).unwrap_or(0),
                    });
                }
            }
            if let Some(formulae) = json.get("formulae").and_then(|v| v.as_array()) {
                for f in formulae {
                    let name = f.get("full_name").and_then(|v| v.as_str())
                        .or_else(|| f.get("name").and_then(|v| v.as_str())).unwrap_or("");
                    if name.is_empty() {
                        continue;
                    }
                    let short = f.get("name").and_then(|v| v.as_str()).unwrap_or(name);
                    let latest = pick_latest(&f);
                    let cur = pick_installed(&f);
                    out.push(UpdateCandidate {
                        id: format!("formula:{name}"),
                        name: format!("{short}（Formula）"),
                        path: format!("/opt/homebrew/Cellar/{short}"),
                        bundle_id: String::new(),
                        kind: UpdateKind::BrewFormula,
                        brew_token: Some(name.to_string()),
                        current_version: cur,
                        latest_version: latest,
                        size_bytes: 0,
                    });
                }
            }
        } else if !res.ok() {
            progress(&format!("brew outdated 返回非零状态：{}", res.stderr.trim().chars().take(120).collect::<String>()));
        }
    } else {
        progress("未找到 Homebrew（brew），仅列出其他应用的更新渠道…");
    }

    if include_other_channels {
        // 1) App Store 应用：仅当本机安装有 `mas` 时用 `mas outdated` 输出真实过期项；
        // 未装 mas 时不在列表里伪造更新（由顶部「App Store 渠道卡」提供打开商店/安装 mas 入口）。
        progress("正在检查 App Store 更新（优先通过 mas 比对真实版本）…");
        match crate::system_update::check_mas_outdated() {
            Some(Ok(mas_items)) => {
                for m in mas_items {
                    let matched = installed.iter().find(|a| a.bundle_id == m.name || a.name.eq_ignore_ascii_case(&m.name));
                    out.push(UpdateCandidate {
                        id: format!("mas:{}", m.adam_id),
                        name: m.name.clone(),
                        path: matched.map(|a| a.path.clone()).unwrap_or_else(|| format!("/Applications/{}.app", m.name)),
                        bundle_id: matched.map(|a| a.bundle_id.clone()).unwrap_or_default(),
                        kind: UpdateKind::AppStore,
                        brew_token: None,
                        current_version: m.current_version,
                        latest_version: m.latest_version,
                        size_bytes: matched.map(|a| a.size_bytes).unwrap_or(0),
                    });
                }
            }
            Some(Err(e)) => progress(&format!("mas 查询未完成（{}），App Store 更新可在 App Store 页面查看", e)),
            None => progress("未安装 mas：App Store 更新可使用页面顶部「打开 App Store 更新」入口查看"),
        }

        // 2) Sparkle 自更新应用：真实请求 SUFeedURL 解析 appcast 版本号，仅列入确有新版本的 App
        let mut sparkle_cands = Vec::new();
        for a in &installed {
            if a.is_system || a.source == AppSource::HomebrewCask || a.source == AppSource::HomebrewFormula { continue; }
            if !a.path.ends_with(".app") { continue; }
            if std::path::Path::new(&a.path).join("Contents/_MASReceipt/receipt").is_file() { continue; }
            let plist_p = std::path::Path::new(&a.path).join("Contents/Info.plist");
            if let Some(d) = fsutil::read_plist_dict(&plist_p.to_string_lossy()) {
                if let Some(url) = d.get("SUFeedURL").and_then(|v| v.as_string()) {
                    if url.starts_with("http://") || url.starts_with("https://") {
                        sparkle_cands.push(crate::system_update::SparkleCandidate {
                            name: a.name.clone(), path: a.path.clone(), bundle_id: a.bundle_id.clone(),
                            current_version: a.version.clone(), feed_url: url.to_string(), size_bytes: a.size_bytes,
                        });
                    }
                }
            }
        }
        if !sparkle_cands.is_empty() {
            progress(&format!("正在比对 {} 个 Sparkle 自更新应用的在线版本…", sparkle_cands.len()));
            for su in crate::system_update::check_sparkle_outdated(sparkle_cands) {
                out.push(UpdateCandidate {
                    id: format!("self:{}", su.path),
                    name: su.name,
                    path: su.path,
                    bundle_id: su.bundle_id,
                    kind: UpdateKind::SelfUpdate,
                    brew_token: None,
                    current_version: su.current_version,
                    latest_version: su.latest_version,
                    size_bytes: su.size_bytes,
                });
            }
        }
    }

    out.sort_by(|a, b| a.kind_label_order().cmp(&b.kind_label_order()).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    progress(&format!("检查完成：Brew 可一键升级 {} 个，App Store 可升级 {} 个，Sparkle 有新版 {} 个",
        out.iter().filter(|x| x.upgradable_via_brew()).count(),
        out.iter().filter(|x| x.kind == UpdateKind::AppStore).count(),
        out.iter().filter(|x| x.kind == UpdateKind::SelfUpdate).count()));
    out
}

impl UpdateCandidate {
    fn kind_label_order(&self) -> u8 {
        match self.kind {
            UpdateKind::BrewCask => 0,
            UpdateKind::BrewFormula => 1,
            UpdateKind::AppStore => 2,
            UpdateKind::SelfUpdate => 3,
        }
    }
}


fn pick_latest(v: &serde_json::Value) -> String {
    v.get("latest_version").and_then(|x| x.as_str())
        .or_else(|| v.get("current_version").and_then(|x| x.as_str()))
        .unwrap_or("最新版")
        .to_string()
}

fn pick_installed(v: &serde_json::Value) -> String {
    if let Some(arr) = v.get("installed_versions").and_then(|x| x.as_array()) {
        if let Some(s) = arr.first().and_then(|x| x.as_str()) {
            return s.to_string();
        }
    }
    v.get("version").and_then(|x| x.as_str()).unwrap_or("").to_string()
}

/// 执行单个命令并逐行实时回调输出（stdout/stderr 合流，支持取消与超时强杀，绝不进 shell）
pub fn run_streaming_command<F>(cmd: &[String], cancel: &AtomicBool, timeout_secs: u64, on_line: F) -> bool
where
    F: Fn(String) + Send + Sync + 'static,
{
    if cmd.is_empty() {
        return false;
    }
    let exe = if std::path::Path::new(&cmd[0]).is_absolute() && fsutil::exists_no_follow(&cmd[0]) {
        cmd[0].clone()
    } else {
        match fsutil::find_executable(&cmd[0]) {
            Some(p) => p,
            None => {
                on_line(format!("找不到可执行文件: {}", cmd[0]));
                return false;
            }
        }
    };

    let mut child = match Command::new(&exe)
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_ENV_HINTS", "1")
        .env("HOMEBREW_NO_COLOR", "1")
        .process_group(0)
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            on_line(format!("启动失败: {e}"));
            return false;
        }
    };

    let (line_tx, line_rx) = mpsc::channel::<String>();
    if let Some(out) = child.stdout.take() {
        spawn_line_reader(out, line_tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        spawn_line_reader(err, line_tx.clone());
    }
    drop(line_tx);

    let start = Instant::now();
    let mut status_ok = false;
    let mut exited = false;
    loop {
        while let Ok(line) = line_rx.try_recv() {
            on_line(line);
        }
        if cancel.load(Ordering::Relaxed) || start.elapsed() > Duration::from_secs(timeout_secs) {
            crate::fsutil::kill_process_group_of(&mut child);
            let _ = child.wait();
            on_line("已取消或超时，已终止整个命令进程组（含全部子进程）。".into());
            break;
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                status_ok = st.success();
                exited = true;
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(60)),
            Err(_) => break,
        }
    }
    if !exited {
        let _ = child.try_wait();
    }
    // 收干剩余输出（给 1 秒窗口）
    let deadline = Instant::now() + Duration::from_millis(800);
    loop {
        match line_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(l) => on_line(l),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= deadline || exited { break; }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    status_ok
}


fn spawn_line_reader<R: std::io::Read + Send + 'static>(stream: R, tx: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let reader = BufReader::new(stream);
        for line in reader.lines() {
            match line {
                Ok(l) => {
                    let clean = strip_ansi(&l);
                    if tx.send(clean).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
}

fn strip_ansi(s: &str) -> String {
    let re = regex::Regex::new(r"\x1b\[[0-9;?]*[a-zA-Z]").unwrap();
    re.replace_all(s, "").replace('\r', "").trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_brew_outdated_shapes_and_builds_upgrade_cmds() {
        let j: serde_json::Value = serde_json::from_str(r#"{"casks":[{"token":"iterm","installed_versions":["3.5.0"],"current_version":"3.6.0"}],"formulae":[{"name":"ffmpeg","full_name":"ffmpeg","installed_versions":["7.0"],"current_version":"7.1"}]}"#).unwrap();
        assert_eq!(pick_latest(&j["casks"][0]), "3.6.0");
        assert_eq!(pick_installed(&j["casks"][0]), "3.5.0");
        let c = brew_upgrade_command(UpdateKind::BrewCask, "/opt/homebrew/bin/brew", "iterm");
        assert_eq!(c, vec!["/opt/homebrew/bin/brew", "upgrade", "--cask", "iterm"]);
        let f = brew_upgrade_command(UpdateKind::BrewFormula, "brew", "ffmpeg");
        assert_eq!(f, vec!["brew", "upgrade", "ffmpeg"]);
    }

    #[test]
    fn ansi_strip_works() {
        assert_eq!(strip_ansi("\x1b[32m==>\x1b[0m Upgrading pkg\r"), "==> Upgrading pkg");
    }
}
