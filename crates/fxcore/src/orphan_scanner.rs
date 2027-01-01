use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::app_inventory::list_installed_apps;
use crate::fsutil;
use crate::macos;
use crate::models::OrphanItem;
use crate::safety::{generic_tokens, home_dir, normalize, shared_vendors, SafetyGuard};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlainExplanation {
    pub verdict: u8, // 0=铁证推荐清理, 1=核对后可删, 2=拿不准默认隐藏
    pub plain_source: String,
    pub plain_what: String,
}

/// 已知 Apple/系统共享群组与绝不能当孤儿处理的厂商标识段
fn vendor_whitelist_prefix() -> &'static [&'static str] {
    &[
        "is.workflow", // 系统快捷指令共享 Group Container
        "com.workflow",
        "group.is.workflow",
        "com.apple",
        "apple",
    ]
}

/// 从反向域名中提取一个可读的软件简称（纯展示用）
pub fn human_product_name(identifier: &str, raw_path: &str) -> String {
    let lower = identifier.to_lowercase();
    for (key, pretty) in [
        ("citrolabs", "Ego 浏览器（Citrolabs）"),
        ("cleanmymac", "CleanMyMac 系统清理工具"),
        ("camunda", "Camunda Modeler"),
        ("redisinsight", "RedisInsight"),
        ("postman", "Postman"),
        ("bartender", "Bartender"),
        ("sketch", "Sketch"),
        ("qoder", "Qoder（AI 编辑器）"),
        ("xmind", "XMind（思维导图）"),
        ("royaltsx", "Royal TSX（远程连接工具）"),
        ("affine", "AFFiNE（笔记软件）"),
        ("kiri", "Kiri"),
        ("sangfor", "深信服 VPN（aTrust）"),
        ("keystone", "Google 更新器旧组件（Keystone）"),
        ("googleupdater", "Google 更新器"),
        ("licensing", "Microsoft Office"),
        ("docker", "Docker"),
        ("jetbrains", "JetBrains IDE"),
        ("dingtalk", "钉钉"),
        ("wechat", "微信"),
        ("tencent", "腾讯系软件"),
        ("baidu", "百度系软件"),
        ("alibaba", "阿里系软件"),
        ("netease", "网易系软件"),
    ] {
        if lower.contains(key) {
            return pretty.to_string();
        }
    }

    // 如果程序路径里包含 .app 名，优先取它（最接近真实软件名）
    if let Some(app_pos) = raw_path.find(".app") {
        let before = &raw_path[..app_pos];
        if let Some(last_slash) = before.rfind('/') {
            let candidate = &before[last_slash + 1..];
            if !candidate.is_empty() && candidate.len() <= 40 && !candidate.contains(' ') {
                return candidate.to_string();
            }
        }
    }

    let clean = strip_team_and_group_prefix(identifier);
    let parts: Vec<&str> = clean.split('.').filter(|p| !p.is_empty()).collect();
    let generic = ["app", "mac", "desktop", "client", "macos", "osx", "daemon", "helper", "agent", "service", "update", "updater", "launcher", "plist"];
    for p in parts.iter().rev() {
        let lp = p.to_lowercase();
        if generic.contains(&lp.as_str()) || *p == parts.first().copied().unwrap_or("") {
            continue;
        }
        let mut chars = p.chars();
        let pretty = match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => continue,
        };
        if pretty.len() >= 2 {
            return pretty;
        }
    }
    parts.last().map(|s| s.to_string()).unwrap_or_else(|| clean)
}

/// 剥掉 TeamID 前缀（10位大写字母+数字，如 4WV38P2X5K.）与 group. 前缀，得到真实候选 Bundle ID
pub fn strip_team_and_group_prefix(identifier: &str) -> String {
    let mut s = identifier.trim().to_string();
    if let Some(rest) = s.strip_prefix("group.") {
        s = rest.to_string();
    }
    // 反复处理 teamid 前缀
    for _ in 0..2 {
        let parts: Vec<&str> = s.split('.').collect();
        if parts.len() >= 3 {
            let f = parts[0];
            if f.len() == 10
                && f.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                && f.chars().any(|c| c.is_ascii_alphabetic())
                && f.chars().any(|c| c.is_ascii_digit())
            {
                s = parts[1..].join(".");
            }
        }
    }
    s
}

pub fn vendor_prefix_of(bundle_like: &str) -> String {
    let parts: Vec<&str> = bundle_like.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        format!("{}.{}", parts[0].to_lowercase(), parts[1].to_lowercase())
    } else {
        bundle_like.to_lowercase()
    }
}

/// 构建已安装软件的厂商前缀集合（如 com.google、com.microsoft、com.sangfor）
pub fn installed_vendor_prefixes(apps_bids: &HashSet<String>) -> HashSet<String> {
    let mut out = HashSet::new();
    for b in apps_bids {
        out.insert(vendor_prefix_of(b));
    }
    // 补充已知但 bundle 名不直接等于域名第二段的厂商识别
    for b in apps_bids {
        if b.contains("xmind") { out.insert("net.xmind".into()); }
        if b.contains("sangfor") || b.contains("atrust") { out.insert("com.sangfor".into()); }
        if b.contains("orbstack") || b.contains("kdrag0n") { out.insert("dev.orbstack".into()); }
    }
    out
}

pub fn looks_like_bundle_id(s: &str) -> bool {
    if s.contains(' ') || s.starts_with('.') || s.is_empty() {
        return false;
    }
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

const KNOWN_TLDS: [&str; 45] = [
    "com", "org", "io", "net", "cn", "me", "co", "tv", "app", "dev", "cc", "jp", "uk", "de",
    "fr", "ru", "au", "ca", "us", "in", "ai", "so", "sh", "tech", "xyz", "cloud", "online",
    "site", "im", "pro", "edu", "gov", "info", "biz", "name", "mobi", "asia", "eu", "ch",
    "se", "no", "fi", "nl", "it", "es",
];

fn is_valid_reverse_domain(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() < 3 {
        return false;
    }
    KNOWN_TLDS.contains(&parts[parts.len() - 1].to_lowercase().as_str())
}

fn strip_known_suffix(name: &str) -> String {
    for ext in [".plist", ".savedState", ".binarycookies", ".sfl3", ".sfl2", ".sfl"] {
        if name.ends_with(ext) {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    name.to_string()
}

fn is_known_system_or_shared(norm: &str, raw_name: &str) -> bool {
    if shared_vendors().contains(norm) {
        return true;
    }
    let skip_exact: &[&str] = &[
        "apple", "caches", "cache", "logs", "crashreporter", "trash", "byhost", "desktop",
        "icloud", "clouddocs", "cloudkit", "webkit", "chromium", "cef", "swiftpm", "clang",
        "lldb", "xcode", "instruments", "xcodes", "ios", "watchos", "macos", "kernel",
        "system", "users", "shared", "default", "defaults", "systempreferences", "finder",
        "dock", "spotlight", "siri", "safari", "mail", "messages", "photos", "music", "tv",
        "podcasts", "home", "facetime", "notes", "reminders", "calendar", "contacts",
        "python", "nodejs", "node", "npm", "homebrew", "microsoft", "jetbrains", "android",
        "gradle", "java", "jvm", "docker", "orbstack", "vmware", "parallels", "virtualbox", "addressbook", "callhistory", "usernotifications",
    ];
    if skip_exact.contains(&norm) {
        return true;
    }
    let lower = raw_name.to_lowercase();
    let sys_prefixes = [
        "com.apple", "apple.", "knowledge", "geoservices", "mobilesync", "syncservices",
        "passkit", "sharedfilelistd", "contextstoreagent", "identityservicesd", "diagnostic",
        "com.crashlytics", "io.sentry", "sentry", "crashlytics", "com.google.keystone", "keystone",
    ];
    sys_prefixes.iter().any(|p| lower.starts_with(p))
}

fn related_to_installed(
    norm: &str,
    installed_names_norm: &HashSet<String>,
    strong_tokens: &HashSet<String>,
) -> bool {
    if installed_names_norm.contains(norm) {
        return true;
    }
    if strong_tokens.iter().any(|t| t.chars().count() >= 3 && (norm.contains(t.as_str()) && (t.chars().count() >= 5 || norm.starts_with(t.as_str())))) {
        return true;
    }
    false
}

/// 解释一个候选配置/数据目录残留（非启动项）
pub fn explain_folder_or_file_orphan(identifier: &str, kind_label: &str, confidence: f64) -> PlainExplanation {
    let src = human_product_name(identifier, "");
    let verdict = if confidence >= 0.8 { 1 } else { 2 };
    let action_text = match kind_label {
        "偏好设置残留" => "这是以前软件的「设置文件」（记住窗口大小、偏好选项之类）。以后如果重装它，只会恢复默认设置，不影响你的文档。",
        "应用缓存残留" => "这是以前软件存的临时缓存文件。删掉没有任何副作用，纯释放空间。",
        "网络存储残留" | "WebKit 残留" => "这是以前软件联网留下的 Cookie / 网页缓存小文件。软件都不在了，基本可以放心清理。",
        "沙盒容器残留" | "群组容器残留" | "应用脚本残留" => "这是以前软件沙盒里存数据的文件夹。删之前建议点「看看里面」确认没有你还留着的文件（比如导出文档）。",
        _ => "这是以前软件留下的文件夹。删之前建议点「看看里面」瞄一眼里面装的是什么。",
    };
    PlainExplanation {
        verdict,
        plain_source: src.clone(),
        plain_what: format!("「{src}」留下的残留。查不到这台电脑还装着它。{action_text}"),
    }
}

pub fn scan_orphans<F>(cancel: Arc<AtomicBool>, mut on_progress: F) -> Vec<OrphanItem>
where
    F: FnMut(&str, usize),
{
    let safety = SafetyGuard::system_default();
    let home = home_dir();

    on_progress("读取本机已安装软件名单（用来判断谁还活着）…", 0);
    let apps = list_installed_apps(true);
    let installed_bids: HashSet<String> = apps
        .iter()
        .map(|a| a.bundle_id.to_lowercase())
        .filter(|b| !b.is_empty())
        .collect();
    let vendor_prefixes = installed_vendor_prefixes(&installed_bids);
    let installed_names_norm: HashSet<String> = apps
        .iter()
        .map(|a| normalize(&a.name))
        .filter(|n| n.chars().count() >= 4)
        .collect();
    let mut strong_tokens: HashSet<String> = HashSet::new();
    for a in &apps {
        let nn = normalize(&a.name);
        if nn.chars().count() >= 3 && !generic_tokens().contains(nn.as_str()) && !shared_vendors().contains(nn.as_str()) {
            strong_tokens.insert(nn);
        }
    }

    let mut ls_cache: HashMap<String, bool> = HashMap::new();
    let bid_installed = |candidate: &str, ls_cache: &mut HashMap<String, bool>| -> bool {
        let c = candidate.to_lowercase();
        if installed_bids.contains(&c) {
            return true;
        }
        if let Some(v) = ls_cache.get(&c) {
            if *v { return true; }
        }
        // 前缀归属：若候选属于已装 App 的子命名空间（如 com.foo.app.helper 对应 com.foo.app）也算活着
        if installed_bids.iter().any(|ib| c.starts_with(&format!("{ib}."))) {
            ls_cache.insert(c.clone(), true);
            return true;
        }
        let r = macos::is_bundle_installed(&c);
        ls_cache.insert(c.clone(), r);
        r
    };

    let roots: Vec<(&str, &str, &str)> = vec![
        ("/Library/LaunchDaemons", "失效的开机启动项", "abs"),
        ("/Library/LaunchAgents", "失效的开机启动项", "abs"),
        ("Library/LaunchAgents", "失效的开机启动项", "rel"),
        ("Library/Preferences", "偏好设置残留", "rel"),
        ("Library/HTTPStorages", "网络存储残留", "rel"),
        ("Library/WebKit", "WebKit 残留", "rel"),
        ("Library/Group Containers", "群组容器残留", "rel"),
        ("Library/Containers", "沙盒容器残留", "rel"),
        ("Library/Application Scripts", "应用脚本残留", "rel"),
        ("Library/Application Support", "应用支持目录残留", "rel"),
        ("Library/Caches", "应用缓存残留", "rel"),
        ("/Library/PrivilegedHelperTools", "特权小工具残留", "abs"),
    ];

    let mut out: Vec<OrphanItem> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();

    for (idx, (rpath, kind_label, kind_type)) in roots.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let full_root = if *kind_type == "rel" {
            home.join(rpath).to_string_lossy().into_owned()
        } else {
            (*rpath).to_string()
        };
        on_progress(&format!("正在检查：{}（{} / {}）", full_root, idx + 1, roots.len()), out.len());

        for entry in fsutil::list_dir(&full_root) {
            let p = entry.to_string_lossy().into_owned();
            if seen_paths.contains(&p) || safety.is_path_protected(&p) || safety.protected_roots().contains(&p) {
                continue;
            }
            let name = entry.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') || name == ".DS_Store" {
                continue;
            }
            let lower = name.to_lowercase();
            if lower.starts_with("com.apple") || lower.starts_with("apple.") || normalize(&name).starts_with("comapple") || lower.starts_with("systemgroup.") {
                continue;
            }

            // ============ 1. 启动项 plist：严格看 Program 指向的程序文件是否还在！ ============
            if rpath.contains("LaunchAgents") || rpath.contains("LaunchDaemons") {
                if !p.ends_with(".plist") {
                    continue;
                }
                let Some(dict) = fsutil::read_plist_dict(&p) else { continue };

                // 空字典 plist：被软件升级掏空留下的空壳文件
                if dict.is_empty() {
                    let label = name.trim_end_matches(".plist");
                    let src = human_product_name(label, "");
                    push_item(
                        &mut out, &mut seen_paths, &p, label, 0.99, kind_label,
                        format!("这个启动配置文件是空白的（内容已被后续升级清空），留在系统里没有任何作用，删掉它不影响任何软件。"),
                        PlainExplanation {
                            verdict: 0,
                            plain_source: src.clone(),
                            plain_what: format!("一个空白无用的开机启动残留文件（大概率来自 {src} 升级时没清干净的旧文件）。删掉没有任何影响。"),
                        },
                    );
                    continue;
                }

                // Apple 官方字段 AssociatedBundleIdentifiers：只要关联的任一 App 还在安装，直接跳过！
                if let Some(arr) = dict.get("AssociatedBundleIdentifiers").and_then(|v| v.as_array()) {
                    let assoc: Vec<String> = arr.iter().filter_map(|v| v.as_string().map(|s| s.to_string())).collect();
                    if assoc.iter().any(|b| bid_installed(b, &mut ls_cache)) {
                        continue;
                    }
                }

                // 提取要执行的业务程序路径：Program 优先，其次 ProgramArguments 中非 flag 参数
                let program_str = dict.get("Program").and_then(|v| v.as_string()).map(|s| s.to_string());
                let args: Vec<String> = dict.get("ProgramArguments").and_then(|v| v.as_array())
                    .map(|arr| arr.iter().filter_map(|v| v.as_string().map(|s| s.to_string())).collect())
                    .unwrap_or_default();

                // 收集所有绝对路径候选（排除带空格的参数串和变量参数）
                let mut abs_paths: Vec<String> = Vec::new();
                if let Some(ps) = &program_str {
                    if ps.starts_with('/') {
                        abs_paths.push(ps.clone());
                    }
                }
                for a in &args {
                    if a.starts_with('/') && !a.contains(' ') && !a.contains('*') && a.len() > 4 {
                        abs_paths.push(a.clone());
                    }
                }

                // 过滤掉系统解释器（sh/bash/python 等）本身路径，重点看业务脚本/App 路径
                let interpreters = ["/bin/sh", "/bin/bash", "/bin/zsh", "/usr/bin/env", "/usr/bin/python", "/usr/bin/python3", "/usr/bin/perl"];
                let business_paths: Vec<&String> = abs_paths.iter().filter(|p| {
                    !interpreters.contains(&p.as_str()) && !p.starts_with("/usr/bin/") && !p.starts_with("/bin/")
                }).collect();

                let check_targets: Vec<&String> = if !business_paths.is_empty() { business_paths } else { abs_paths.iter().collect() };
                if check_targets.is_empty() {
                    // 拿不到明确程序路径的 plist（例如依赖特殊 XPC 声明）绝不乱判孤儿
                    continue;
                }

                // 铁律：只要任何一个业务可执行文件/脚本还存在于磁盘上，就说明这个后台任务还有主人 → 直接跳过！
                let any_program_alive = check_targets.iter().any(|t| fsutil::exists_no_follow(t));
                if any_program_alive {
                    continue;
                }

                // 程序路径全部不存在：再确认第一个执行路径不在系统核心路径下
                let primary = check_targets[0];
                if primary.starts_with("/System/") || primary.starts_with("/usr/bin/") || primary.starts_with("/usr/sbin/") || primary.starts_with("/usr/libexec/") {
                    continue;
                }

                let label = dict.get("Label").and_then(|v| v.as_string()).unwrap_or(name.trim_end_matches(".plist")).to_string();
                let src = human_product_name(&label, primary);
                push_item(
                    &mut out, &mut seen_paths, &p, &label, 0.97, kind_label,
                    format!("启动项指向的程序 {} 已经不存在了，它一开机只会白跑一次空任务（死链启动项）。", primary),
                    PlainExplanation {
                        verdict: 0,
                        plain_source: src.clone(),
                        plain_what: format!("这是「{src}」留下的开机自动启动开关。它原本要启动的程序（{primary}）已经从电脑里删掉了，留着只会每次开机让系统白找一次。删掉很安全。"),
                    },
                );
                continue;
            }

            // ============ 2. 特权助手：一律进「拿不准（默认隐藏）」组，不为几百 KB 冒险 ============
            if rpath.ends_with("PrivilegedHelperTools") {
                let src = human_product_name(&name, &p);
                push_item(
                    &mut out, &mut seen_paths, &p, &name, 0.5, kind_label,
                    "系统级后台小工具。归属不易 100% 判定，且体积通常只有几百 KB，不建议专门清理。",
                    PlainExplanation {
                        verdict: 2,
                        plain_source: src,
                        plain_what: "这是一个拥有高权限的后台小工具。只有完全确定对应软件已卸载才可删；它很小，留着基本不占空间。".into(),
                    },
                );
                continue;
            }

            // ============ 3. 沙盒容器：优先用 MCMMetadataIdentifier ============
            if rpath.ends_with("Containers") {
                if let Some(cid) = fsutil::container_bundle_id(&p) {
                    if cid.to_lowercase().starts_with("com.apple") || vendor_whitelist_prefix().iter().any(|w| cid.to_lowercase().starts_with(w)) {
                        continue;
                    }
                    let std_cid = strip_team_and_group_prefix(&cid);
                    let vp = vendor_prefix_of(&std_cid);
                    let cid_is_live = bid_installed(&std_cid, &mut ls_cache) || bid_installed(&cid, &mut ls_cache);
                    if cid_is_live {
                        continue;
                    }
                    if vendor_prefixes.contains(&vp) {
                        // 同厂商其他软件还在装：放进拿不准隐藏组
                        push_item(&mut out, &mut seen_paths, &p, &cid, 0.55, kind_label,
                            "容器标识未直接匹配到 App，但同厂商其他软件仍在本机安装，建议保留。",
                            PlainExplanation { verdict: 2, plain_source: human_product_name(&std_cid, ""), plain_what: format!("这个沙盒容器（{cid}）找不到精确的同名 App，但同公司的其他软件还装在这台电脑上，有可能仍在被使用，默认不碰。") });
                    } else if is_valid_reverse_domain(&std_cid) {
                        let norm = normalize(&std_cid);
                        if !related_to_installed(&norm, &installed_names_norm, &strong_tokens) {
                            let exp = explain_folder_or_file_orphan(&std_cid, kind_label, 0.84);
                            push_item(&mut out, &mut seen_paths, &p, &cid, 0.84, kind_label,
                                format!("容器属于 {}，本机查无此软件（已卸载残留）。", std_cid), exp);
                        }
                    }
                    continue;
                }
            }

            // ============ 4. 偏好/缓存/支持目录/Group Containers：Bundle ID 或文件夹名反查 ============
            let stem = strip_known_suffix(&name);
            let stripped = strip_team_and_group_prefix(&stem);

            if looks_like_bundle_id(&stripped) {
                if stripped.to_lowercase().starts_with("com.apple") || vendor_whitelist_prefix().iter().any(|w| stripped.to_lowercase().starts_with(w)) {
                    continue;
                }
                if !is_valid_reverse_domain(&stripped) {
                    continue;
                }
                let cand_l = stripped.to_lowercase();
                // 同名 Bundle ID 或子命名空间已安装 → 活着，跳过
                if bid_installed(&stripped, &mut ls_cache) || installed_bids.iter().any(|ib| cand_l.starts_with(&format!("{ib}."))) {
                    continue;
                }
                let vp = vendor_prefix_of(&stripped);
                if vendor_prefixes.contains(&vp) {
                    // 同公司其他软件还在装（如装了 Chrome 那么 com.google.* 组件一律存疑保护）
                    push_item(&mut out, &mut seen_paths, &p, &name, 0.55, kind_label,
                        "属于当前仍在安装的同一厂商旗下组件，不判为卸载残留。",
                        PlainExplanation { verdict: 2, plain_source: human_product_name(&stripped, ""), plain_what: format!("标识为 {stripped}。虽然没查到完全同名的独立软件，但同公司（{vp}）的其他软件还装在这台电脑上，可能是它们的共享后台组件，建议保留。") });
                    continue;
                }
                let norm = normalize(&stripped);
                if related_to_installed(&norm, &installed_names_norm, &strong_tokens) {
                    continue;
                }
                // XMind 等已卸载软件：`4WV38P2X5K.net.xmind.vana.app` 剥掉 TeamID 后是 net.xmind.vana.app
                let exp = explain_folder_or_file_orphan(&stripped, kind_label, 0.84);
                push_item(&mut out, &mut seen_paths, &p, &name, 0.84, kind_label,
                    format!("偏好/数据标识 {stripped} 对应的软件未在本机安装，且同厂商无其他软件在用。"), exp);
                continue;
            }

            // 非 Bundle ID 的顶层 Application Support / Caches 文件夹：名字较具体的才放进「拿不准」组（默认隐藏）
            if fsutil::is_dir_no_follow(&p) && (rpath.ends_with("Application Support") || rpath.ends_with("Caches")) {
                let norm = normalize(&name);
                if norm.chars().count() >= 5 && !is_known_system_or_shared(&norm, &name) && !related_to_installed(&norm, &installed_names_norm, &strong_tokens) {
                    let src = name.clone();
                    push_item(&mut out, &mut seen_paths, &p, &name, 0.6, kind_label,
                        "文件夹名称未匹配到任何已安装软件，但无法排除它是命令行工具或运行库的数据目录。",
                        PlainExplanation { verdict: 2, plain_source: src, plain_what: format!("文件夹「{name}」不在已安装软件的清单里。有些开发工具的数据文件夹不带公司名，所以拿不准，请先看看里面装了什么。") });
                }
            }
        }
    }

    // 并入 pkg 安装考古发现的真实孤儿隐藏文件与死安装账本（统一 OrphanItem + 类型化 RemovalAction）
    if !cancel.load(Ordering::Relaxed) {
        on_progress("正在做 pkg 安装考古（排查隐藏驱动残留与失效安装账本）…", out.len());
        let pkg_items = crate::pkg_residue::scan_pkg_orphan_items(&cancel);
        for item in pkg_items {
            if item.id.starts_with("path:") && (seen_paths.contains(&item.path) || out.iter().any(|x| x.path == item.path)) {
                continue;
            }
            if out.iter().any(|x| x.id == item.id) { continue; }
            out.push(item);
        }
    }

    // 排序：verdict 0（推荐删）排最前，其次 1（核对后可删），最后 2（拿不准默认隐藏）
    out.sort_by(|a, b| {
        a.verdict
            .cmp(&b.verdict)
            .then(b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal))
            .then(b.size_bytes.cmp(&a.size_bytes))
            .then(a.name.cmp(&b.name))
    });

    let v0 = out.iter().filter(|i| i.verdict == 0).count();
    let v1 = out.iter().filter(|i| i.verdict == 1).count();
    on_progress(&format!("扫描完成：找到 {} 项铁证可删的残留、{} 项核对后可删的数据", v0, v1), out.len());
    out
}

#[allow(clippy::too_many_arguments)]
fn push_item(
    out: &mut Vec<OrphanItem>,
    seen: &mut HashSet<String>,
    path: &str,
    name: &str,
    conf: f64,
    kind_label: &str,
    reason: impl Into<String>,
    exp: PlainExplanation,
) {
    if seen.insert(path.to_string()) {
        let display_name = if path.ends_with(".plist") {
            name.trim_end_matches(".plist").to_string()
        } else {
            name.to_string()
        };
        let mtime = shallow_last_modified_ts(path);
        let now_ts = fsutil::now_timestamp();
        let mut final_verdict = exp.verdict;
        let mut final_what = exp.plain_what;
        // 近期活跃保护：非铁证死链（verdict != 0）的文件夹若最近 45 天内仍有写入，自动降级为不建议动！
        if final_verdict == 1 && mtime > 0 && now_ts - mtime < 45 * 86400 {
            let days = ((now_ts - mtime).max(0) / 86400).max(0);
            let when = if days == 0 { "今天或昨天".to_string() } else { format!("{days} 天前") };
            final_verdict = 2;
            final_what = format!("注意：虽然没找到同名软件，但这个文件夹在 {when} 刚被修改过，很可能有正在运行的后台程序或命令行工具在用它！安全起见不推荐清理。");
        }
        out.push(OrphanItem {
            id: path.to_string(),
            path: path.to_string(),
            name: display_name,
            inferred_identifier: strip_team_and_group_prefix(name),
            size_bytes: 0,
            size_known: false,
            reason: reason.into(),
            confidence: conf,
            needs_admin: !fsutil::can_remove_without_admin(path),
            kind_label: kind_label.to_string(),
            verdict: final_verdict,
            plain_source: exp.plain_source,
            plain_what: final_what,
            last_modified_ts: mtime,
                action: crate::models::RemovalAction::Path(path.to_string()),
            });
    }
}

/// 统一孤儿残留全量扫描：无主残留 + pkg 考古（scan_orphans 内部已含）+ 引擎卸载残留 + Dock 失效图标。
/// 供「孤儿残留」专页与「扫描清理」聚合页共用，保证两处数据口径完全一致。
pub fn scan_all_orphan_items<F>(cancel: Arc<AtomicBool>, mut on_progress: F) -> Vec<OrphanItem>
where
    F: FnMut(&str, usize),
{
    let mut items = scan_orphans(Arc::clone(&cancel), |stage, count| on_progress(stage, count));
    if cancel.load(Ordering::Relaxed) {
        return items;
    }

    on_progress("正在排查虚拟化/容器引擎卸载残留…", items.len());
    for m in crate::engine_residue::scan_orphaned_engine_residues() {
        let li = m.leftover;
        if items.iter().any(|x| !li.path.is_empty() && x.path == li.path) {
            continue;
        }
        let plain_what = if li.path.starts_with("/private/etc/resolver") {
            format!("{} 留下的本地域名解析配置（.local 域名指向已失效，删除不影响你正常上网和现有引擎）", m.engine_name)
        } else if li.name.contains("Context") {
            format!("{} 卸载后留在 Docker 配置里的无效条目（删掉后 docker context ls 不再冒出失效条目）", m.engine_name)
        } else {
            format!("{} 软件已经不在了，这是它留在主目录隐藏处的配置和日志残留", m.engine_name)
        };
        let mtime = fsutil::mtime_of(&li.path).unwrap_or(0);
        items.push(OrphanItem {
            id: li.id.clone(),
            path: li.path.clone(),
            name: li.name.clone(),
            inferred_identifier: li.path.clone(),
            size_bytes: li.size_bytes,
            size_known: true,
            reason: li.reason.clone(),
            confidence: li.confidence,
            needs_admin: li.needs_admin,
            kind_label: "引擎卸载残留".to_string(),
            verdict: 0,
            plain_source: format!("{}（已卸载）", m.engine_name),
            plain_what,
            last_modified_ts: mtime,
            action: crate::models::RemovalAction::Path(li.path.clone()),
        });
    }

    if cancel.load(Ordering::Relaxed) {
        return items;
    }
    on_progress("正在检查 Dock 程序坞上的失效问号图标…", items.len());
    for e in crate::dock_cleaner::scan_orphan_icons() {
        if items.iter().any(|x| x.id == format!("dock:{}", e.local_path)) {
            continue;
        }
        items.push(OrphanItem {
            id: format!("dock:{}", e.local_path),
            name: format!("{} 的失效图标", e.label),
            path: String::new(),
            inferred_identifier: e.local_path.clone(),
            size_bytes: 0,
            size_known: true,
            reason: format!("Dock 磁贴指向 {} 但该 App 已不存在", e.local_path),
            confidence: 0.98,
            needs_admin: false,
            kind_label: "Dock 图标".into(),
            verdict: 0,
            plain_source: e.label.clone(),
            plain_what: format!("程序坞上还留着「{}」的图标，但应用本体已经不存在了（会显示成问号）。清理后自动从 Dock 移除，不影响其他图标。", e.label),
            last_modified_ts: 0,
            action: crate::models::RemovalAction::DockRemove(e.local_path),
        });
    }

    items.sort_by(|a, b| {
        a.verdict
            .cmp(&b.verdict)
            .then(b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal))
            .then(b.size_bytes.cmp(&a.size_bytes))
            .then(a.name.cmp(&b.name))
    });
    items
}

pub fn compute_orphan_sizes(paths: Vec<String>, cancel: Arc<AtomicBool>) -> Vec<(String, u64)> {
    fsutil::compute_sizes_parallel(paths, cancel, |_, _| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_and_group_prefix_stripping() {
        assert_eq!(strip_team_and_group_prefix("4WV38P2X5K.net.xmind.vana.app"), "net.xmind.vana.app");
        assert_eq!(strip_team_and_group_prefix("group.is.workflow.my.app"), "is.workflow.my.app");
        assert_eq!(strip_team_and_group_prefix("HUAQ24HBR6.dev.orbstack"), "dev.orbstack");
        assert_eq!(strip_team_and_group_prefix("com.qoder.app"), "com.qoder.app");
    }

    #[test]
    fn human_readable_names_are_friendly() {
        assert!(human_product_name("com.qoder.app", "").contains("Qoder"));
        assert!(human_product_name("net.xmind.vana.app", "").contains("XMind"));
        assert!(human_product_name("com.foo.bar", "/Applications/MyGreatApp.app/Contents/MacOS/run").contains("MyGreatApp"));
    }

    #[test]
    fn vendor_prefix_protects_sibling_components() {
        let bids: HashSet<String> = ["com.google.chrome", "com.sangfor.tray", "com.microsoft.word"].into_iter().map(|s| s.to_string()).collect();
        let vp = installed_vendor_prefixes(&bids);
        assert!(vp.contains("com.google"));
        assert!(vp.contains("com.sangfor"));
        assert!(vp.contains("com.microsoft"));
        assert_eq!(vendor_prefix_of("com.google.keystone.agent"), "com.google");
        assert_eq!(vendor_prefix_of("com.sangfor.aTrustDaemon"), "com.sangfor");
    }
}


/// 浅层估算最后写入时间：取路径自身 mtime 与前 80 个直接子项 mtime 的最大值（速度快，不进深层递归）
pub fn shallow_last_modified_ts(path: &str) -> i64 {
    let mut best: i64 = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    if fsutil::is_dir_no_follow(path) && !fsutil::is_symlink(path) {
        if let Ok(rd) = fs::read_dir(path) {
            for e in rd.flatten().take(80) {
                let name = e.file_name();
                if name == ".DS_Store" || name == ".com.apple.containermanagerd.metadata.plist" {
                    continue; // 系统元数据时间不算活跃写入
                }
                if let Ok(md) = e.metadata() {
                    if let Ok(d) = md.modified().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "neg"))) {
                        let ts = d.as_secs() as i64;
                        if ts > best {
                            best = ts;
                        }
                    }
                }
            }
        }
    }
    best
}

/// 考古挖掘：针对用户记得名字但已卸载的软件关键词，跨 Library 深层目录专门搜捕残留
pub fn excavate_keyword<F>(keyword: &str, cancel: Arc<AtomicBool>, mut on_progress: F) -> Vec<OrphanItem>
where
    F: FnMut(&str),
{
    let kw = keyword.trim().to_string();
    if kw.chars().count() < 2 {
        return Vec::new();
    }
    let kw_lower = kw.to_lowercase();
    let kw_norm = normalize(&kw);
    let generic_block = ["app", "com", "org", "net", "plist", "cache", "caches", "data", "mac", "apple", "test", "code"];
    if generic_block.contains(&kw_lower.as_str()) || (kw_norm.chars().count() < 3 && kw_norm.is_ascii()) {
        return Vec::new();
    }

    on_progress("正在加载已安装软件图谱，避免挖出还在用的软件数据…");
    let apps = list_installed_apps(true);
    let installed_bids: HashSet<String> = apps.iter().map(|a| a.bundle_id.to_lowercase()).filter(|b| !b.is_empty()).collect();
    let installed_names_norm: HashSet<String> = apps.iter().map(|a| normalize(&a.name)).filter(|n| n.chars().count() >= 4).collect();

    let home = home_dir();
    let safety = SafetyGuard::system_default();
    let mut out: Vec<OrphanItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let roots: Vec<(PathBuf, &str)> = vec![
        (home.join("Library/Application Support"), "应用数据文件夹"),
        (home.join("Library/Caches"), "缓存文件夹"),
        (home.join("Library/Preferences"), "偏好设置文件"),
        (home.join("Library/HTTPStorages"), "网络与 Cookie 存储"),
        (home.join("Library/WebKit"), "网页缓存"),
        (home.join("Library/Group Containers"), "群组数据容器"),
        (home.join("Library/Containers"), "沙盒容器"),
        (home.join("Library/LaunchAgents"), "开机启动项"),
        (home.join("Library/Saved Application State"), "窗口状态存档"),
        (home.join("Library/Logs"), "日志文件夹"),
        (PathBuf::from("/Library/Application Support"), "系统级数据目录"),
        (PathBuf::from("/Library/LaunchAgents"), "系统级开机启动项"),
        (PathBuf::from("/Library/LaunchDaemons"), "系统级后台守护配置"),
        (PathBuf::from("/Library/Preferences"), "系统级偏好配置"),
    ];

    let total_roots = roots.len();
    for (idx, (root, kind_name)) in roots.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        on_progress(&format!("考古挖掘中 {}/{}：正在翻找 {}", idx + 1, total_roots, root.to_string_lossy()));
        for entry in fsutil::list_dir(&root.to_string_lossy()) {
            let name = entry.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let p = entry.to_string_lossy().into_owned();
            if seen.contains(&p) || safety.is_path_protected(&p) || safety.protected_roots().contains(&p) {
                continue;
            }
            let lower_name = name.to_lowercase();
            let norm_name = normalize(&name);
            // 命中关键词（原始小写子串 或 归一化包含）
            let hit = (!kw_lower.is_empty() && lower_name.contains(&kw_lower))
                || (kw_norm.chars().count() >= 3 && norm_name.contains(&kw_norm));
            if !hit {
                continue;
            }
            // 保护 Apple 命名空间
            if lower_name.starts_with("com.apple") || norm_name.starts_with("comapple") || lower_name.starts_with("apple.") {
                continue;
            }

            // 排除属于已安装软件精确 Bundle ID 的项（防止输入 "Chrome" 挖出正在用的 Chrome 配置！）
            let stem = strip_known_suffix(&name);
            if looks_like_bundle_id(&stem) {
                let bid_l = stem.to_lowercase();
                if installed_bids.contains(&bid_l)
                    || installed_bids.iter().any(|ib| bid_l.starts_with(&format!("{ib}.")) || ib.starts_with(&format!("{bid_l}.")))
                {
                    continue;
                }
                // 如果关键词本身非常像已安装软件名，且文件在 Caches/Preferences 下归属不明，走下面的存疑处理
            } else {
                // 非 Bundle ID 文件夹：若名字与某个已安装软件同名（如用户搜 "Chrome"），跳过以免误伤活着的软件
                if installed_names_norm.contains(&norm_name) || related_to_installed(&norm_name, &installed_names_norm, &HashSet::new()) {
                    continue;
                }
            }

            let mtime = shallow_last_modified_ts(&p);
            let now_ts = fsutil::now_timestamp();

            let (verdict, explain) = if let Some(dict) = if p.ends_with(".plist") { fsutil::read_plist_dict(&p) } else { None } {
                if dict.is_empty() {
                    (0u8, format!("「{kw}」留下的空白启动配置文件（里面是空的），删掉无影响。"))
                } else if let Some(prog) = dict.get("Program").and_then(|v| v.as_string()) {
                    if prog.starts_with('/') && !fsutil::exists_no_follow(prog) {
                        (0u8, format!("「{kw}」相关的启动配置，指向的程序 {prog} 已不存在。"))
                    } else {
                        (1u8, format!("匹配关键词「{kw}」的配置文件，建议点「看看里面」确认内容。"))
                    }
                } else {
                    (1u8, format!("匹配关键词「{kw}」的配置文件，点「看看里面」查看它记录的内容。"))
                }
            } else if mtime > 0 && now_ts - mtime < 30 * 86400 {
                (2u8, format!("名称含「{kw}」，但最近 30 天内仍有写入！可能是同名工具或仍在运行的进程在用，请先「看看里面」核实。"))
            } else {
                (1u8, format!("在{kind_name}中找到了名称含「{kw}」的遗留项（不在已安装软件清单内），可先看内容再决定。"))
            };

            seen.insert(p.clone());
            out.push(OrphanItem {
                id: p.clone(),
                path: p.clone(),
                name: name.clone(),
                inferred_identifier: strip_team_and_group_prefix(&stem),
                size_bytes: 0,
                size_known: false,
                reason: format!("考古关键词「{kw}」匹配"),
                confidence: if verdict == 0 { 0.96 } else if verdict == 1 { 0.8 } else { 0.5 },
                needs_admin: !fsutil::can_remove_without_admin(&p),
                kind_label: kind_name.to_string(),
                verdict,
                plain_source: format!("{kw} 的遗留痕迹"),
                plain_what: explain,
                last_modified_ts: mtime,
                action: crate::models::RemovalAction::Path(p.clone()),
            });
        }
    }

    out.sort_by(|a, b| a.verdict.cmp(&b.verdict).then(b.size_bytes.cmp(&a.size_bytes)).then(a.name.cmp(&b.name)));
    on_progress(&format!("考古完成：找到 {} 处与「{kw}」相关的可疑遗留（已自动避开仍在使用的同名软件）", out.len()));
    out
}

