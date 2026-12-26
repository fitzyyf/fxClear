use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::safety::{home_dir, lexical_standardize};

/// 四级风险分级（聊天数据与普通缓存的本质区别必须如实告知用户）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SocialTier {
    /// L1 纯缓存/离线包/日志（不含聊天内容、不含登录凭证），默认勾选
    PureCache,
    /// L2 云端可重下媒体（如 Telegram 媒体服务器永久保留，删本地缓存随时重下）
    CloudRestorableMedia,
    /// L3 聊天图片/视频/缩略图缓存（文字保留，但微信服务器上的旧图可能已过期，删除后无法再看原图）
    ChatMediaCache,
    /// L4 接收的文件/附件原件（可能是唯一一份本地文件，删前须确认已另存）
    ReceivedFiles,
    /// L5 聊天文字数据库目录（绝不拆单文件删除！整目录打包可展示说明；支持官方入口或在软件退出后整目录原子入保险箱）
    ChatTextDatabase,
}

impl SocialTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::PureCache => "纯缓存·安全",
            Self::CloudRestorableMedia => "云端可重下",
            Self::ChatMediaCache => "图片/视频缓存·慎清",
            Self::ReceivedFiles => "接收文件原件·高危",
            Self::ChatTextDatabase => "聊天文字数据库·受保护",
        }
    }

    pub fn default_selected(self) -> bool {
        matches!(self, Self::PureCache)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SocialItem {
    pub id: String,
    pub app_id: String,      // wecom / wechat / qq / telegram / dingtalk / lark
    pub app_name: String,    // 企业微信 / 微信 / Telegram ...
    pub tier: SocialTier,
    pub title: String,
    pub detail: String,      // 诚实后果说明
    pub path: String,        // 目录路径（L5 为目录整体路径）
    pub size_bytes: u64,
    pub size_known: bool,
    pub default_selected: bool,
    /// L5 专用：整组数据库目录集合（包含同级 .db-wal/.db-shm，由引擎统一整体搬移）
    pub group_siblings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SocialAppProfile {
    pub app_id: &'static str,
    pub app_name: &'static str,
    pub bundle_id: &'static str,
    pub app_paths: &'static [&'static str],
    pub process_names: &'static [&'static str], // 用于判断是否在运行
    pub url_scheme: &'static str,               // 官方唤起协议
    pub official_guide: &'static str,           // 官方存储空间入口菜单路径说明
    pub db_dirs_names: &'static [&'static str], // 识别为聊天数据库目录的关键目录名（命中其父目录则保护）
}

pub fn social_app_profiles() -> Vec<SocialAppProfile> {
    vec![
        SocialAppProfile {
            app_id: "wecom",
            app_name: "企业微信",
            bundle_id: "com.tencent.WeWorkMac",
            app_paths: &["/Applications/企业微信.app", "/Applications/WeCom.app"],
            process_names: &["WXWork", "企业微信"],
            url_scheme: "wxwork://",
            official_guide: "左下角「≡」菜单 →「设置」→「通用」→「存储空间」→ 点击「清理」/「聊天记录管理」（官方工具会自动同步数据库索引，最安全）",
            db_dirs_names: &["Messages1"],
        },
        SocialAppProfile {
            app_id: "wechat",
            app_name: "微信",
            bundle_id: "com.tencent.xinWeChat",
            app_paths: &["/Applications/WeChat.app"],
            process_names: &["WeChat"],
            url_scheme: "weixin://",
            official_guide: "左下角「≡」菜单 →「设置」→「通用设置」→「存储空间」→「管理」聊天记录（微信自带按时间/大小筛选清理，最稳妥）",
            db_dirs_names: &["db_storage", "Message"],
        },
        SocialAppProfile {
            app_id: "qq",
            app_name: "QQ",
            bundle_id: "com.tencent.qq",
            app_paths: &["/Applications/QQ.app"],
            process_names: &["QQ"],
            url_scheme: "mqq://",
            official_guide: "「QQ」菜单 →「偏好设置/设置」→「通用」或「文件管理」→ 清理缓存与接收文件",
            db_dirs_names: &["QQMessage"],
        },
        SocialAppProfile {
            app_id: "telegram",
            app_name: "Telegram",
            bundle_id: "ru.keepcoder.Telegram",
            app_paths: &["/Applications/Telegram.app"],
            process_names: &["Telegram"],
            url_scheme: "tg://",
            official_guide: "Settings → Data and Storage → Storage Usage → Clear local cache（Telegram 云端永久保存聊天与媒体，官方清理最安全）",
            db_dirs_names: &["tdata"],
        },
        SocialAppProfile {
            app_id: "dingtalk",
            app_name: "钉钉",
            bundle_id: "com.alibaba.DingTalkMac",
            app_paths: &["/Applications/DingTalk.app", "/Applications/钉钉.app"],
            process_names: &["DingTalk"],
            url_scheme: "dingtalk://",
            official_guide: "左上角「钉钉」→「偏好设置」→「通用设置/存储空间」→ 清理缓存与文件",
            db_dirs_names: &["msgDB"],
        },
        SocialAppProfile {
            app_id: "lark",
            app_name: "飞书",
            bundle_id: "com.bytedance.lark.mac",
            app_paths: &["/Applications/Lark.app", "/Applications/飞书.app"],
            process_names: &["Lark", "Feishu"],
            url_scheme: "feishu://",
            official_guide: "左上角「飞书」→「设置」→「通用」→「存储空间」→「清理缓存」",
            db_dirs_names: &["MessagesDB", "message_db"],
        },
    ]
}

fn expand(rel: &str) -> PathBuf {
    if rel.starts_with('/') { PathBuf::from(rel) } else { home_dir().join(rel) }
}

fn is_under_dir(child: &str, parent: &str) -> bool {
    let c = lexical_standardize(child);
    let p = lexical_standardize(parent);
    c.starts_with(&p) && c != p
}

/// 检测指定 App 是否在运行
/// 精确查找指定进程名的 PID 列表（使用 ps 完整 comm 路径的文件名精确比对，规避 macOS pgrep -x 只匹配前 15 字符截断名的坑）
pub fn find_exact_process_pids(process_names: &[&str]) -> Vec<i32> {
    let r = fsutil::run_process("/bin/ps", &["-Ao", "pid=,comm="], 5);
    let mut out = Vec::new();
    for line in r.stdout.lines() {
        let t = line.trim();
        if let Some(sp) = t.find(char::is_whitespace) {
            if let Ok(pid) = t[..sp].parse::<i32>() {
                let comm_path = t[sp..].trim();
                let base = Path::new(comm_path).file_name().map(|s| s.to_string_lossy()).unwrap_or_default();
                if process_names.iter().any(|n| base == *n) {
                    out.push(pid);
                }
            }
        }
    }
    out
}

pub fn is_social_app_running(profile: &SocialAppProfile) -> bool {
    !find_exact_process_pids(profile.process_names).is_empty()
}

/// 优雅终止社交软件（向精确匹配的 PID 发送 SIGTERM，让软件自己正常关闭数据库并落盘，不杀 SIGKILL）
pub fn quit_social_app_gracefully(profile: &SocialAppProfile) -> Result<String, String> {
    let pids = find_exact_process_pids(profile.process_names);
    let pids_str: Vec<String> = pids.iter().map(|p| p.to_string()).collect();
    if !pids_str.is_empty() {
        let mut args = vec!["-TERM".to_string()];
        args.extend(pids_str);
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let _ = fsutil::run_process("/bin/kill", &refs, 5);
    }
    // 最多等待 8 秒确认退出
    for _ in 0..40 {
        if !is_social_app_running(profile) {
            return Ok(format!("{} 已完全退出，数据库已安全落盘关闭。", profile.app_name));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Err(format!("已向 {} 发送退出请求，但进程在 8 秒内仍未退出（可能有弹窗等待确认）。请在软件内手动退出后再清理。", profile.app_name))
}

pub fn launch_social_app(profile: &SocialAppProfile) -> Result<(), String> {
    if !profile.url_scheme.is_empty() {
        let r = fsutil::run_process("/usr/bin/open", &[profile.url_scheme], 8);
        if r.ok() { return Ok(()); }
    }
    for p in profile.app_paths {
        if Path::new(p).exists() {
            let r = fsutil::run_process("/usr/bin/open", &["-a", p], 8);
            if r.ok() { return Ok(()); }
        }
    }
    Err(format!("无法启动{}（App 未安装）", profile.app_name))
}

/// CEF / Chromium 内嵌缓存白名单子目录（绝不包含 Cookies、Local Storage、IndexedDB、Login Data、File System 等登录或离线数据目录）
const CEF_SAFE_CACHE_NAMES: &[&str] = &[
    "Cache", "Code Cache", "GPUCache", "ShaderCache", "GrShaderCache",
    "GraphiteDawnCache", "DawnWebGPUCache", "DawnGraphiteCache", "DawnCache",
    "component_crx_cache",
];
const CEF_SW_SAFE_SUB: &[&str] = &["CacheStorage", "ScriptCache"];

/// 判断文件名是否为 SQLite 数据库或其三件套伴生日志文件
pub fn is_sqlite_db_file_name(path: &str) -> bool {
    let name = Path::new(path).file_name().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    name.ends_with(".db") || name.ends_with(".db-wal") || name.ends_with(".db-shm") || name.ends_with(".db-journal")
        || name.ends_with(".sqlite") || name.ends_with(".sqlite3") || name.ends_with(".sqlite-wal") || name.ends_with(".sqlite-shm")
}

/// 判断路径是否为受保护的登录态/数据库文件（绝对红线：永不作为 L1 缓存清出）
pub fn is_login_or_db_sensitive(path: &str) -> bool {
    let pl = path.to_lowercase();

    // 数据库扩展与日志扩展红线（绝不作为单文件清理）
    if is_sqlite_db_file_name(path) {
        return true;
    }
    // 登录态与本地存储目录（删了会退出登录或丢离线同步数据）
    for kw in [
        "/cookies", "/local storage", "/session storage", "/indexeddb", "/login data", "/web data",
        "/file system", "/service worker/database", "/keychain", "/tokens", "credentials",
        "/config", "/setting.json",
    ] {
        if pl.contains(kw) {
            return true;
        }
    }
    false
}

fn collect_cef_caches(cef_root: &Path, items_out: &mut Vec<(String, String, SocialTier, String)>) {
    if !cef_root.is_dir() {
        return;
    }
    let mut stack: Vec<(PathBuf, u32)> = vec![(cef_root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 3 { continue; }
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if e.file_type().map(|t| t.is_symlink()).unwrap_or(true) || !p.is_dir() { continue; }
            let name = e.file_name().to_string_lossy().into_owned();

            // 在 CacheStorage / ScriptCache 下的目录不再往下钻，直接作为整块缓存
            let is_direct_ceil = dir.file_name().map(|n| {
                let ns = n.to_string_lossy();
                CEF_SW_SAFE_SUB.contains(&ns.as_ref())
            }).unwrap_or(false);
            if is_direct_ceil {
                continue; // 上层 Service Worker/CacheStorage 已作为整体项加入
            }

            if CEF_SAFE_CACHE_NAMES.contains(&name.as_str()) {
                items_out.push((
                    format!("网页与界面缓存 ({})", name),
                    p.to_string_lossy().into_owned(),
                    SocialTier::PureCache,
                    "内嵌网页/文档预览的界面渲染缓存，删除后自动重建，不影响聊天文字也不掉登录".into(),
                ));
                continue; // 不再深入其内部
            }

            if name == "Service Worker" {
                // 只把 Service Worker/CacheStorage 与 ScriptCache 作为整块安全缓存加入，不碰 Database 目录！
                if let Ok(srd) = fs::read_dir(&p) {
                    for se in srd.flatten() {
                        let sp = se.path();
                        let sname = se.file_name().to_string_lossy().into_owned();
                        if sp.is_dir() && !se.file_type().map(|t| t.is_symlink()).unwrap_or(true) && CEF_SW_SAFE_SUB.contains(&sname.as_str()) {
                            items_out.push((
                                format!("离线网页资源缓存 (Service Worker/{})", sname),
                                sp.to_string_lossy().into_owned(),
                                SocialTier::PureCache,
                                "内嵌应用离线网页资源缓存（微盘/文档/小程序页面加速缓存），删除后下次打开自动重新加载，不影响登录态与本地文件".into(),
                            ));
                        }
                    }
                }
                continue; // 不进入 Service Worker/Database
            }

            // 其他顶层目录继续向下找（如 wew_xxx/Cache、Default/Cache），但绝不深入 Cookies/IndexedDB 等内部（里面也不会有 Cache 命名的安全项，防护一层）
            if name == "Default" || name == "Profile" || name.starts_with("Profile ") || name.starts_with("wew_") {
                stack.push((p, depth + 1));
            }
        }
    }
}

pub fn scan_social_items() -> Vec<SocialItem> {
    let guard = crate::safety::SafetyGuard::system_default();
    let mut out: Vec<SocialItem> = Vec::new();
    let profiles = social_app_profiles();

    for prof in &profiles {
        let app_installed = prof.app_paths.iter().any(|p| Path::new(p).exists());

        if prof.app_id == "wecom" {
            // ===== 企业微信（实测目录结构精准适配） =====
            let doc = expand("Library/Containers/com.tencent.WeWorkMac/Data/Documents");
            if doc.is_dir() {
                // 1) cefcache 网页缓存
                let mut cef_items = Vec::new();
                collect_cef_caches(&doc.join("cefcache"), &mut cef_items);
                for (label, path, tier, detail) in cef_items {
                    push_if_safe(&guard, &mut out, prof, tier, &label, &detail, &path, vec![]);
                }

                // 2) 日志目录
                for lg in ["GYLog", "GYOssLog"] {
                    let lp = doc.join(lg);
                    if lp.is_dir() {
                        push_if_safe(&guard, &mut out, prof, SocialTier::PureCache, &format!("{} 运行日志", lg), "纯运行与诊断日志，清理后自动产生新日志，不含聊天内容", &lp.to_string_lossy(), vec![]);
                    }
                }

                // 3) Profiles/<hash>/ 逐账号处理
                let prof_dir = doc.join("Profiles");
                if let Ok(rd) = fs::read_dir(&prof_dir) {
                    let mut profiles_list: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                    profiles_list.sort();
                    for (idx, pdir) in profiles_list.iter().enumerate() {
                        let tag = format!("账号档案 #{}", idx + 1);

                        // L1: Publishsys 离线前端资源包（实测内部为 verify.json + work.weixin.qq.com 前端 JS 资源）
                        let pubsys = pdir.join("Publishsys");
                        if pubsys.is_dir() {
                            push_if_safe(&guard, &mut out, prof, SocialTier::PureCache,
                                &format!("{} · 内置功能离线资源包 (Publishsys)", tag),
                                "内置应用（文件预览/微盘页面等）的前端离线资源包，清理后下次用到对应功能时自动联网重新下载，与聊天记录无关",
                                &pubsys.to_string_lossy(), vec![]);
                        }

                        // L3/L4: Caches 下的图片与文件（分开！因为 Caches/Files 装的是聊天接收文件，绝不能混在普通 Cache 里当安全垃圾清掉）
                        let cache_root = pdir.join("Caches");
                        let sub_tiers: [(&str, SocialTier, &str, &str); 5] = [
                            ("Images", SocialTier::ChatMediaCache, "聊天图片缓存", "仅清除已缓存的聊天图片：文字聊天记录完整保留；但服务器不会永久保留旧图，若原图服务端已过期，清理后这些聊天图片将显示过期无法再看。"),
                            ("Link_Thumbnail", SocialTier::ChatMediaCache, "链接卡片缩略图缓存", "聊天链接分享的小封面缓存，删除后再次查看旧链接时会重新尝试加载封面（不影响文字）。"),
                            ("Video_Thumbnail", SocialTier::ChatMediaCache, "视频封面缩略图缓存", "视频消息封面预览图缓存，不影响文字聊天；视频原件不受影响。"),
                            ("Emotions", SocialTier::CloudRestorableMedia, "表情包缓存", "常用表情包图片缓存，大部分重新发图时会自动拉取。"),
                            ("Files", SocialTier::ReceivedFiles, "聊天接收文件缓存 (Caches/Files)", "【重要】这里保存的是会话中接收/预览过的文件（不一定是纯垃圾）！部分文件可能是唯一留在你电脑上的副本。请务必先确认重要文件已另存到其他文件夹；本工具默认移入保险箱可还原。"),
                        ];
                        for (sub, tier, title, detail) in sub_tiers {
                            let sp = cache_root.join(sub);
                            if sp.is_dir() {
                                push_if_safe(&guard, &mut out, prof, tier, &format!("{} · {}", tag, title), detail, &sp.to_string_lossy(), vec![]);
                            }
                        }

                        // L4: Files 与 UploadFiles 与 VOICE_RECORDS（个人文件/语音）
                        for (d, label, desc) in [
                            ("Files", "会话文件目录 (Files)", "存放在账号目录下的会话接收/发送文件，可能包含尚未另存的原件。"),
                            ("UploadFiles", "上传文件暂存 (UploadFiles)", "待上传/已上传文件的本地暂存副本。"),
                            ("VOICE_RECORDS", "语音消息记录 (VOICE_RECORDS)", "语音聊天音频文件，删除后语音消息可能无法重听。"),
                        ] {
                            let fp = pdir.join(d);
                            if fp.is_dir() {
                                push_if_safe(&guard, &mut out, prof, SocialTier::ReceivedFiles, &format!("{} · {}", tag, label), desc, &fp.to_string_lossy(), vec![]);
                            }
                        }

                        // L5: 聊天文字数据库（作为受保护的说明项列出，提供官方入口与可选整目录保险箱重置）
                        let db_dir = pdir.join("Messages1");
                        if db_dir.is_dir() {
                            let db_path = db_dir.to_string_lossy().into_owned();
                            if !out.iter().any(|o| o.path == db_path) {
                                // 找到同级所有关联的 db 目录（同一目录内即 Messages1，整体搬移不拆散）
                                out.push(SocialItem {
                                    id: format!("social-wecom-chatdb-{}", db_path),
                                    app_id: prof.app_id.into(),
                                    app_name: prof.app_name.into(),
                                    tier: SocialTier::ChatTextDatabase,
                                    title: format!("{} · 本机聊天文字数据库 (Messages1)", tag),
                                    detail: "这里存放加密的聊天文字数据库（Session.db / Info.db 等，含 .db-wal 日志文件）。本工具绝不拆开删除单个数据库文件！安全做法：优先点击下方「打开软件用官方入口清理」；或在软件完全退出后选择「整组打包移入保险箱」（所有相关数据库文件一起搬，可随时一键还原）。".into(),
                                    path: db_path.clone(),
                                    size_bytes: 0,
                                    size_known: false,
                                    default_selected: false,
                                    group_siblings: vec![db_path],
                                });
                            }
                        }
                    }
                }
            }

            // 企业微信 App 自身 Library/Caches（应用层缓存）
            let app_c = expand("Library/Containers/com.tencent.WeWorkMac/Data/Library/Caches");
            if app_c.is_dir() {
                collect_caches_root_safe(&app_c, "Library/Caches", &guard, &mut out, prof);
            }
        } else if prof.app_id == "wechat" {
            // ===== 微信（支持 4.x xwechat_files 与 3.x 容器结构，本机未装则只在有目录时列出） =====
            let wx4_root = expand("Library/Containers/com.tencent.xinWeChat/Data/Documents/xwechat_files");
            let mut acct_dirs: Vec<PathBuf> = Vec::new();
            if let Ok(rd) = fs::read_dir(&wx4_root) {
                for e in rd.flatten() {
                    let p = e.path();
                    let name = e.file_name().to_string_lossy().into_owned();
                    if !p.is_dir() { continue; }
                    if name == "all_users" || name == "All Users" {
                        // 公共目录里的小程序/缓存单独处理
                        for sub in ["Applet", "WMPF", "Temp"] {
                            let sp = p.join(sub);
                            if sp.is_dir() {
                                push_if_safe(&guard, &mut out, prof, SocialTier::PureCache, &format!("微信小程序与运行时缓存 ({}/{})", sub, name), "微信小程序离线包与运行缓存，清理后打开小程序会重新加载，不影响任何聊天文字记录", &sp.to_string_lossy(), vec![]);
                            }
                        }
                        continue;
                    }
                    if name == "Applet" || name == "WMPF" {
                        push_if_safe(&guard, &mut out, prof, SocialTier::PureCache, &format!("微信小程序缓存 ({})", name), "小程序包缓存，删除后重开小程序自动重新下载，不影响聊天记录", &p.to_string_lossy(), vec![]);
                        continue;
                    }
                    if name == "Backup" || name == "backup" {
                        // 备份绝不碰！直接跳过（手机聊天记录备份极其宝贵）
                        continue;
                    }
                    acct_dirs.push(p);
                }
            }

            for (i, ad) in acct_dirs.iter().enumerate() {
                let tag = format!("微信号目录 #{}", i + 1);
                // L1: cache / temp（不含 db_storage）
                for cdir in ["cache", "Cache", "temp", "Temp"] {
                    let cp = ad.join(cdir);
                    if cp.is_dir() {
                        push_if_safe(&guard, &mut out, prof, SocialTier::PureCache, &format!("{} · 临时与运行缓存 ({})", tag, cdir), "微信运行时临时缓存目录（不含聊天数据库与接收文件目录），清理不影响文字消息", &cp.to_string_lossy(), vec![]);
                    }
                }
                // L3/L4: msg 下媒体与文件分开
                let msg = ad.join("msg");
                let media_specs: [(&str, SocialTier, &str, &str); 3] = [
                    ("video", SocialTier::ChatMediaCache, "聊天视频缓存 (msg/video)", "聊天中收发的视频文件缓存。文字消息保留，但微信服务器的视频有保存期限，过期后清理将无法再次播放！默认不勾。"),
                    ("file", SocialTier::ReceivedFiles, "聊天接收文件 (msg/file)", "聊天中别人发给你的文件原件（按年月分目录）！服务器早已清理的文件只在这里有一份！删前请务必将重要文件另存到文件夹！默认不勾，移入保险箱可还原。"),
                    ("attach", SocialTier::ReceivedFiles, "聊天附件原图与文件 (msg/attach)", "聊天图片原图、文件等附件存储。可能包含服务端已过期的唯一高清原图，删除后旧图可能变模糊缩略图或无法打开！默认不勾，移入保险箱可还原。"),
                ];
                for (sub, tier, title, desc) in media_specs {
                    let sp = msg.join(sub);
                    if sp.is_dir() {
                        push_if_safe(&guard, &mut out, prof, tier, &format!("{} · {}", tag, title), desc, &sp.to_string_lossy(), vec![]);
                    }
                }
                // L5: db_storage/message 整组聊天库（绝不单文件删）
                let dbs = ad.join("db_storage/message");
                if dbs.is_dir() {
                    let pstr = dbs.to_string_lossy().into_owned();
                    out.push(SocialItem {
                        id: format!("social-wechat-chatdb-{}", pstr),
                        app_id: prof.app_id.into(),
                        app_name: prof.app_name.into(),
                        tier: SocialTier::ChatTextDatabase,
                        title: format!("{} · 本机聊天文字数据库 (db_storage/message)", tag),
                        detail: "加密的文字聊天数据库所在目录（含 message_*.db 及 wal/shm 配对文件）。本工具绝不单文件乱删！优先用「官方入口清理」；若确需彻底清空本机聊天文字，可在微信完全退出后整目录移入保险箱（可还原）。".into(),
                        path: pstr.clone(),
                        size_bytes: 0,
                        size_known: false,
                        default_selected: false,
                        group_siblings: vec![pstr],
                    });
                }
            }

            // 微信 3.x 旧结构检查
            let wx3_base = expand("Library/Containers/com.tencent.xinWeChat/Data/Library/Application Support/com.tencent.xinWeChat");
            if wx3_base.is_dir() {
                if let Ok(rd1) = fs::read_dir(&wx3_base) {
                    for ver in rd1.flatten() {
                        if let Ok(rd2) = fs::read_dir(ver.path()) {
                            for acc in rd2.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
                                let msg_d = acc.join("Message");
                                if msg_d.is_dir() {
                                    let pstr = msg_d.to_string_lossy().into_owned();
                                    out.push(SocialItem {
                                        id: format!("social-wx3-chatdb-{}", pstr),
                                        app_id: prof.app_id.into(), app_name: prof.app_name.into(), tier: SocialTier::ChatTextDatabase,
                                        title: "微信(旧版3.x) · 聊天数据库与媒体 (Message)".into(),
                                        detail: "旧版微信消息数据目录。建议优先用软件自带「存储空间管理」清理，避免损坏数据库。".into(),
                                        path: pstr.clone(), size_bytes: 0, size_known: false, default_selected: false, group_siblings: vec![pstr],
                                    });
                                }
                            }
                        }
                    }
                }
            }

            let wx_cache = expand("Library/Containers/com.tencent.xinWeChat/Data/Library/Caches");
            if wx_cache.is_dir() {
                collect_caches_root_safe(&wx_cache, "Library/Caches", &guard, &mut out, prof);
            }
        } else if prof.app_id == "telegram" {
            // ===== Telegram（云端完整保留聊天和媒体！本地媒体缓存清理最安全） =====
            let tg_grp = expand("Library/Group Containers/6N38VWS5BX.ru.keepcoder.Telegram");
            if !app_installed && tg_grp.exists() {
                // 已卸载残留！标记为 L1 可清残留（注明软件已卸载）
                let p = tg_grp.to_string_lossy().into_owned();
                push_if_safe(&guard, &mut out, prof, SocialTier::PureCache,
                    "Telegram 卸载遗留数据目录（软件已删除）",
                    "检测到你的电脑上 Telegram.app 已经不存在，但这个 50MB+ 的容器目录还留着。清理它不会影响你账号云端保存的任何聊天记录（重装 Telegram 登录后会从云端恢复）",
                    &p, vec![]);
            } else if app_installed {
                let stable = tg_grp.join("stable");
                // Telegram 缓存目录在 stable 下的 account-xxxx/cache 或 media cache，以及 logs/Wallpapers 外的大缓存
                if stable.is_dir() {
                    let mut cands = Vec::new();
                    collect_named_dirs_recursive(&stable, &["cache", "media_cache", "Cache"], 0, &mut cands);
                    for (p, _) in cands {
                        push_if_safe(&guard, &mut out, prof, SocialTier::CloudRestorableMedia,
                            "Telegram 媒体缓存（云端可随时重新下载）",
                            "Telegram 的所有聊天文字和媒体都永久保存在 Telegram 云端服务器上！清理本地缓存后，查看旧图片/视频时会重新下载，完全不会丢任何聊天内容！",
                            &p.to_string_lossy(), vec![]);
                    }
                    let logs = stable.join("logs");
                    if logs.is_dir() {
                        push_if_safe(&guard, &mut out, prof, SocialTier::PureCache, "Telegram 运行日志", "纯日志文件，不影响聊天数据", &logs.to_string_lossy(), vec![]);
                    }
                }
            }
        }
    }

    out
}

fn collect_named_dirs_recursive(root: &Path, targets: &[&str], depth: u32, out: &mut Vec<(PathBuf, String)>) {
    if depth > 4 { return; }
    let Ok(rd) = fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if e.file_type().map(|t| t.is_symlink()).unwrap_or(true) || !p.is_dir() { continue; }
        let name = e.file_name().to_string_lossy().into_owned();
        // 永不进 tdata / account 元数据根之外的敏感目录；对 targets 命中的目录整体收集且不再深入
        if targets.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
            // 安全检查：确保不是账号索引数据库目录
            if !is_login_or_db_sensitive(&p.to_string_lossy()) {
                out.push((p, name));
            }
            continue;
        }
        if name.starts_with("account-") || depth == 0 {
            collect_named_dirs_recursive(&p, targets, depth + 1, out);
        }
    }
}

fn collect_caches_root_safe(caches_dir: &Path, label: &str, guard: &crate::safety::SafetyGuard, out: &mut Vec<SocialItem>, prof: &SocialAppProfile) {
    // Library/Caches 下按子目录直接整块列出（跳过含 db 的目录——用 is_login_or_db_sensitive 简单前缀检查不足，用目录内是否只有缓存？保守只放顶层标准 Caches）
    if let Ok(rd) = fs::read_dir(caches_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if e.file_type().map(|t| t.is_symlink()).unwrap_or(true) || !p.is_dir() { continue; }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("com.apple") { continue; }
            push_if_safe(guard, out, prof, SocialTier::PureCache, &format!("应用缓存 ({} / {})", label, name), "应用界面与运行缓存目录，清理后自动重建，不含聊天数据库文件", &p.to_string_lossy(), vec![]);
        }
    }
}

fn push_if_safe(guard: &crate::safety::SafetyGuard, out: &mut Vec<SocialItem>, prof: &SocialAppProfile, tier: SocialTier, title: &str, detail: &str, path: &str, siblings: Vec<String>) {
    if guard.is_path_protected(path) { return; }
    if is_login_or_db_sensitive(path) { return; }
    // 禁止与已有条目重复或父子嵌套（若父目录已纳入则跳过子目录，避免重复统计）
    for existing in out.iter() {
        if existing.path == path || is_under_dir(path, &existing.path) || is_under_dir(&existing.path, path) {
            return;
        }
    }
    let id = format!("soc-{}-{}", prof.app_id, path);
    out.push(SocialItem {
        id,
        app_id: prof.app_id.to_string(),
        app_name: prof.app_name.to_string(),
        tier,
        title: title.to_string(),
        detail: detail.to_string(),
        path: path.to_string(),
        size_bytes: 0,
        size_known: false,
        default_selected: tier.default_selected(),
        group_siblings: siblings,
    });
}

/// 计算所有社交条目的体积
pub fn compute_social_sizes(items: &[SocialItem], cancel: Arc<AtomicBool>, on_item: impl Fn(&str, u64) + Send + Sync + 'static) {
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for it in items {
        for p in std::iter::once(&it.path).chain(it.group_siblings.iter()) {
            if seen.insert(p.clone()) {
                paths.push(p.clone());
            }
        }
    }
    let res = fsutil::compute_sizes_parallel(paths, cancel, |_, _| {});
    let map: HashMap<String, u64> = res.into_iter().collect();
    for it in items {
        let mut sum = map.get(&it.path).copied().unwrap_or(0);
        for sib in &it.group_siblings {
            if sib != &it.path {
                sum += map.get(sib).copied().unwrap_or(0);
            }
        }
        on_item(&it.id, sum);
    }
}

#[cfg(test)]
mod id_uniqueness_tests {
    use super::*;

    #[test]
    fn push_if_safe_ids_do_not_collide_on_same_dir_name() {
        let guard = crate::safety::SafetyGuard::system_default();
        let prof = social_app_profiles().into_iter().find(|p| p.app_id == "wecom").expect("wecom profile");
        let base = crate::safety::home_dir().join("Library/Containers/com.tencent.WeWorkMac/Data/Documents");
        let mut out: Vec<SocialItem> = Vec::new();
        // 不同父目录下同名 Publishsys（title 不同、最后一级目录名相同），id 必须不同
        let p1 = base.join("fxc_test_prof_a/Publishsys");
        let p2 = base.join("fxc_test_prof_b/Publishsys");
        push_if_safe(&guard, &mut out, &prof, SocialTier::PureCache, "账号档案 #1 资源包", "测试", &p1.to_string_lossy(), vec![]);
        push_if_safe(&guard, &mut out, &prof, SocialTier::PureCache, "账号档案 #2 资源包", "测试", &p2.to_string_lossy(), vec![]);
        assert_eq!(out.len(), 2, "两个不同路径都应被收录（未被误判父子嵌套）");
        assert_ne!(out[0].id, out[1].id, "不同路径的社交条目 id 绝不能因末级目录同名而碰撞");
    }
}

/// 执行非数据库类社交缓存清理（强制走保险箱或废纸篓，绝不对数据库目录做非保险箱永久删）
pub fn plan_non_db_items(items: &[SocialItem]) -> Vec<crate::models::PlannedItem> {
    let mut out = Vec::new();
    for it in items {
        if it.tier == SocialTier::ChatTextDatabase {
            continue; // L5 走专用整组接口
        }
        out.push(crate::models::PlannedItem {
            label: format!("{} — {}", it.app_name, it.title),
            action: crate::models::RemovalAction::Path(it.path.clone()),
            size_bytes: it.size_bytes,
        });
    }
    out
}

/// 聊天文字数据库「整组打包移入保险箱」：
/// 硬性安全门：1) 必须 RemovalMode::Vault 2) 必须先确认软件已完全退出（在调用方或内部再次确认进程未运行）3) 整目录原子 rename（同目录内 db/wal/shm 全部一起搬，绝不拆散单个文件）
pub fn execute_chatdb_vault_reset(
    prof: &SocialAppProfile,
    target_dirs: &[String],
) -> Result<String, String> {
    if target_dirs.is_empty() {
        return Err("未选择要清理的聊天数据库目录".into());
    }
    if is_social_app_running(prof) {
        return Err(format!("{} 当前仍在运行！为保护数据库完整性，本工具拒绝在软件运行时操作聊天数据库。请先点击「先安全退出软件」或手动退出后再试。", prof.app_name));
    }

    // 严格校验每个目录必须真的是聊天数据库目录（含 .db 文件且目录名在预期白名单中），拒绝任意路径传入！
    for d in target_dirs {
        let std = lexical_standardize(d);
        let ps = std.to_string_lossy();
        let is_expected_name = prof.db_dirs_names.iter().any(|dn| std.file_name().map(|n| n.to_string_lossy() == *dn).unwrap_or(false));
        if !is_expected_name {
            return Err(format!("安全拦截：目录 {} 不是受识别的 {} 聊天数据库目录名，拒绝操作", ps, prof.app_name));
        }
        if !std.is_dir() {
            return Err(format!("数据库目录不存在：{}", ps));
        }
        // 确认父目录位于该软件的容器目录或数据目录内，防止指向伪造同名目录
        let in_container = ps.contains("Library/Containers/") || ps.contains("Application Support/");
        if !in_container {
            return Err(format!("安全拦截：目录 {} 不在受信任的软件数据容器路径下，拒绝操作", ps));
        }
        let has_db = fs::read_dir(&std).ok().map(|rd| {
            rd.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".db"))
        }).unwrap_or(false);
        if !has_db {
            return Err(format!("目录 {} 中未发现数据库文件，拒绝操作", ps));
        }
    }

    // 构造整目录 PlannedItem（整个 Messages1 / message 目录作为单个原子单元移入 Vault 的 items 子目录，内部全部 db/wal/shm 原封不动保持配对！）
    let mut planned = Vec::new();
    for d in target_dirs {
        planned.push(crate::models::PlannedItem {
            label: format!("{} 整组聊天数据库目录", prof.app_name),
            action: crate::models::RemovalAction::Path(d.clone()),
            size_bytes: fsutil::total_size(d, &AtomicBool::new(false)),
        });
    }

    let cancel = Arc::new(AtomicBool::new(false));
    // 强制保险箱模式（即使清理也保证 100% 可一键还原，绝不直接 rm）
    let rep = crate::removal::execute_removal(&planned, crate::models::RemovalMode::Vault, None, cancel, |_, _, _| {});

    if rep.failed_count > 0 {
        return Err(format!("部分数据库目录移入保险箱失败（未删文件仍在原处）：{}", rep.failures.join("；")));
    }

    Ok(format!(
        "已将 {} 个整组聊天数据库目录原子搬入保险箱（目录内所有 .db / .db-wal / .db-shm 文件完整配对未拆散）。\n\n下次打开{}时，软件会自动创建全新的空白聊天数据库（相当于清空本机聊天记录）；如果后悔了，去「清理记录 → 时光机保险箱」点「一键全部放回原处」即可完整恢复聊天记录！",
        rep.deleted_count + rep.trashed_count,
        prof.app_name
    ))
}
