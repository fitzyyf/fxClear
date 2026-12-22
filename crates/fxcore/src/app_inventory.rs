use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::fsutil;
use crate::models::{AppSource, AppTarget};
use crate::safety::{home_dir, lexical_standardize};

/// 扫描本机应用：/Applications、~/Applications、/System/Applications + Homebrew Cask/Formula
pub fn list_installed_apps(include_system: bool) -> Vec<AppTarget> {
    let home = home_dir();
    let mut by_path: HashMap<String, AppTarget> = HashMap::new();
    let running = crate::macos::running_bundle_ids();

    let roots = [
        ("/Applications".to_string(), false),
        (home.join("Applications").to_string_lossy().into_owned(), false),
        ("/Applications/Utilities".to_string(), false),
        ("/System/Applications".to_string(), true),
        ("/System/Applications/Utilities".to_string(), true),
    ];

    for (root, sys_root) in roots {
        scan_apps_in_root(&root, sys_root, 0, &running, &mut by_path);
    }

    // Homebrew 元数据合并
    merge_homebrew(&mut by_path);

    // 标记运行状态
    for app in by_path.values_mut() {
        if app.is_running {
            continue;
        }
        if !app.bundle_id.is_empty() && running.contains(&app.bundle_id) {
            app.is_running = true;
        }
    }

    let mut apps: Vec<AppTarget> = by_path.into_values().collect();
    if !include_system {
        apps.retain(|a| !a.is_system);
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.path.cmp(&b.path))
    });
    apps
}

fn scan_apps_in_root(
    root: &str,
    sys_root: bool,
    depth: usize,
    running: &HashSet<String>,
    out: &mut HashMap<String, AppTarget>,
) {
    if depth > 2 {
        return;
    }
    for entry in fsutil::list_dir(root) {
        let name = entry.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let path_str = entry.to_string_lossy().into_owned();

        let is_app_bundle = name.ends_with(".app") && path_str.contains(".app/");
        let has_info_plist = entry.join("Contents/Info.plist").is_file();

        if name.ends_with(".app") && has_info_plist {
            let std_path = lexical_standardize(&path_str).to_string_lossy().into_owned();
            if out.contains_key(&std_path) {
                continue;
            }
            let (bid, disp_name, ver) = fsutil::app_info(&std_path);
            let is_system = sys_root || std_path.starts_with("/System/") || std_path.contains("/System/Library/");
            // 跳过沙盒容器内或应用内部的嵌套 Helper app（只看根级和套件目录）
            let is_running = !bid.is_empty() && running.contains(&bid);
            let source = if is_system { AppSource::SystemApp } else { AppSource::UserApp };
            out.insert(
                std_path.clone(),
                AppTarget {
                    id: std_path.clone(),
                    name: disp_name,
                    bundle_id: bid,
                    version: ver,
                    path: std_path,
                    size_bytes: 0,
                    size_known: false,
                    source,
                    is_system,
                    is_running,
                    team_id: None,
                    extra_tokens: Vec::new(),
                    brew_token: None,
                },
            );
            let _ = is_app_bundle;
        } else if depth < 2 && !name.starts_with('.') && fsutil::is_dir_no_follow(&path_str) && !name.ends_with(".app") {
            // 套件目录，如 Microsoft Office、Utilities
            scan_apps_in_root(&path_str, sys_root, depth + 1, running, out);
        }
    }
}

fn merge_homebrew(out: &mut HashMap<String, AppTarget>) {
    let Some(brew) = fsutil::find_executable("brew") else { return };

    let cellar_res = fsutil::run_process(&brew, &["--cellar"], 10);
    let cellar_root = if cellar_res.ok() {
        cellar_res.stdout.trim().to_string()
    } else {
        "/opt/homebrew/Cellar".to_string()
    };

    let res = fsutil::run_process(&brew, &["info", "--json=v2", "--installed"], 30);
    if !res.ok() || res.stdout.trim().is_empty() {
        return;
    }
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&res.stdout) else { return };

    // app file name -> (cask token, bundle id from cask json, version)
    if let Some(casks) = json.get("casks").and_then(|v| v.as_array()) {
        for c in casks {
            let token = c.get("token").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if token.is_empty() {
                continue;
            }
            let version = c.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let bundle = c.get("bundle").and_then(|v| v.as_str()).map(|s| s.to_string());
            let mut app_names: Vec<String> = Vec::new();
            if let Some(artifacts) = c.get("artifacts").and_then(|v| v.as_array()) {
                for a in artifacts {
                    if let Some(obj) = a.as_object() {
                        if let Some(apps) = obj.get("app").and_then(|v| v.as_array()) {
                            for ap in apps {
                                if let Some(name) = ap.as_str() {
                                    app_names.push(name.to_string());
                                }
                            }
                        }
                    }
                }
            }

            let mut matched_paths: Vec<String> = Vec::new();
            for app_name in &app_names {
                for base in ["/Applications", &home_dir().join("Applications").to_string_lossy().into_owned()] {
                    let p = format!("{base}/{app_name}");
                    let real = resolve_symlink_lexical_or_real(&p);
                    if Path::new(&p).exists() || fsutil::is_symlink(&p) {
                        matched_paths.push(p.clone());
                    }
                    if let Some(rp) = real {
                        if Path::new(&rp).exists() {
                            matched_paths.push(rp);
                        }
                    }
                }
            }

            matched_paths.sort();
            matched_paths.dedup();
            if let Some(first_path) = matched_paths.first() {
                // 更新已有 .app 条目的来源为 Homebrew Cask
                let std_first = lexical_standardize(first_path).to_string_lossy().into_owned();
                // 反查 out 中对应的 key（可能是 symlink 路径或真实路径）
                let mut found_key: Option<String> = None;
                for key in out.keys() {
                    if key == &std_first {
                        found_key = Some(key.clone());
                        break;
                    }
                    if let Ok(real) = fs::canonicalize(key) {
                        if real.to_string_lossy() == std_first {
                            found_key = Some(key.clone());
                            break;
                        }
                    }
                }
                if let Some(k) = found_key {
                    if let Some(item) = out.get_mut(&k) {
                        item.source = AppSource::HomebrewCask;
                        item.brew_token = Some(token.clone());
                        if item.bundle_id.is_empty() {
                            if let Some(b) = &bundle {
                                item.bundle_id = b.clone();
                            }
                        }
                    }
                } else {
                    let (bid, disp, ver) = fsutil::app_info(first_path);
                    let final_bid = if bid.is_empty() { bundle.clone().unwrap_or_default() } else { bid };
                    out.insert(
                        std_first.clone(),
                        AppTarget {
                            id: std_first.clone(),
                            name: disp,
                            bundle_id: final_bid,
                            version: if ver.is_empty() { version.clone() } else { ver },
                            path: std_first,
                            size_bytes: 0,
                            size_known: false,
                            source: AppSource::HomebrewCask,
                            is_system: false,
                            is_running: false,
                            team_id: None,
                            extra_tokens: Vec::new(),
                            brew_token: Some(token.clone()),
                        },
                    );
                }
            } else {
                // 无 .app 的 Cask（如 pkg 安装到系统目录、字体、CLI cask）也列出，方便用 brew 卸载
                let caskroom_dir = format!(
                    "{}/{}",
                    brew_prefix_caskroom(&brew).unwrap_or_else(|| "/opt/homebrew/Caskroom".into()),
                    token
                );
                if Path::new(&caskroom_dir).is_dir() {
                    let disp = c
                        .get("name")
                        .and_then(|v| v.as_array())
                        .and_then(|arr| arr.first())
                        .and_then(|v| v.as_str())
                        .unwrap_or(&token)
                        .to_string();
                    let key = format!("brew-cask:{token}");
                    out.insert(
                        key.clone(),
                        AppTarget {
                            id: key,
                            name: disp,
                            bundle_id: bundle.unwrap_or_default(),
                            version,
                            path: caskroom_dir,
                            size_bytes: 0,
                            size_known: false,
                            source: AppSource::HomebrewCask,
                            is_system: false,
                            is_running: false,
                            team_id: None,
                            extra_tokens: vec![token.clone()],
                            brew_token: Some(token),
                        },
                    );
                }
            }
        }
    }

    // Formula 列表（开发包卸载入口）
    if let Some(formulae) = json.get("formulae").and_then(|v| v.as_array()) {
        for f in formulae {
            let name = f
                .get("full_name")
                .and_then(|v| v.as_str())
                .or_else(|| f.get("name").and_then(|v| v.as_str()))
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                continue;
            }
            let short_name = f.get("name").and_then(|v| v.as_str()).unwrap_or(&name);
            let cellar_pkg = Path::new(&cellar_root).join(short_name);
            let path_str = cellar_pkg.to_string_lossy().into_owned();
            let ver = f
                .get("installed")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.last())
                .and_then(|v| v.get("version"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let key = format!("brew-formula:{name}");
            if !out.contains_key(&key) {
                out.insert(
                    key.clone(),
                    AppTarget {
                        id: key,
                        name: format!("{short_name}（Homebrew Formula）"),
                        bundle_id: String::new(),
                        version: ver,
                        path: path_str,
                        size_bytes: 0,
                        size_known: false,
                        source: AppSource::HomebrewFormula,
                        is_system: false,
                        is_running: false,
                        team_id: None,
                        extra_tokens: vec![short_name.to_string(), name.replace('@', "")],
                        brew_token: Some(name),
                    },
                );
            }
        }
    }
}

fn brew_prefix_caskroom(brew: &str) -> Option<String> {
    let res = fsutil::run_process(brew, &["--caskroom"], 8);
    if res.ok() {
        let p = res.stdout.trim();
        if !p.is_empty() {
            return Some(p.to_string());
        }
    }
    None
}

fn resolve_symlink_lexical_or_real(path: &str) -> Option<String> {
    fs::canonicalize(path).ok().map(|p| p.to_string_lossy().into_owned())
}

/// 后台并行计算列表中所有未知大小的条目，按完成顺序通过 channel 发回 (id, size)
pub fn stream_sizes_for_targets(
    targets: Vec<AppTarget>,
    cancel: Arc<AtomicBool>,
    tx: crossbeam_channel::Sender<(String, u64)>,
) {
    let unknown: Vec<(String, String)> = targets
        .into_iter()
        .filter(|t| !t.size_known)
        .map(|t| {
            // 对 brew formula 统计整个包目录，对 cask 统计 app 本体
            (t.id, t.path)
        })
        .collect();

    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let items = Arc::new(unknown);
    let total = items.len();
    std::thread::scope(|s| {
        for _ in 0..4.min(total.max(1)) {
            let next = Arc::clone(&next);
            let items = Arc::clone(&items);
            let cancel = Arc::clone(&cancel);
            let tx = tx.clone();
            s.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= total {
                        break;
                    }
                    let (id, path) = &items[idx];
                    if !fsutil::exists_no_follow(path) {
                        let _ = tx.send((id.clone(), 0));
                        continue;
                    }
                    let size = fsutil::total_size(path, &cancel);
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if tx.send((id.clone(), size)).is_err() {
                        break;
                    }
                }
            });
        }
    });
}

pub fn custom_app_target(path: &Path) -> Option<AppTarget> {
    if !path.to_string_lossy().ends_with(".app") {
        return None;
    }
    let (bid, name, ver) = fsutil::app_info(&path.to_string_lossy());
    let is_sys = path.to_string_lossy().starts_with("/System/");
    Some(AppTarget {
        id: path.to_string_lossy().into_owned(),
        name,
        bundle_id: bid,
        version: ver,
        path: path.to_string_lossy().into_owned(),
        size_bytes: 0,
        size_known: false,
        source: if is_sys { AppSource::SystemApp } else { AppSource::CustomPath },
        is_system: is_sys,
        is_running: false,
        team_id: None,
        extra_tokens: Vec::new(),
        brew_token: None,
    })
}
