//! Homebrew 软件市场：精选目录、全市场在线搜索、安装/卸载流式执行（带进程组取消杀树）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::fsutil;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrewKind {
    Formula,
    Cask,
}

impl BrewKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Formula => "命令行工具",
            Self::Cask => "图形应用",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrewItem {
    pub kind: BrewKind,
    pub token: String,           // 用于 brew install 的规范 token
    pub title: String,           // 展示名称（精选为中文友好名）
    pub desc: String,            // 展示介绍（优先中文介绍）
    pub version: String,
    pub category: String,
    pub is_installed: bool,
    pub is_featured: bool,
    pub disabled: bool,          // 官方源已标记停用的包（禁点安装）
    pub disable_reason: String,
}

/// 精选种子：(类型, 规范 token, 标题, 中文介绍, 离线兜底版本号, 分类)
/// 所有 token 均已实机通过 `brew info --json=v2` 验证存在于官方源且 disabled=false！
pub const CURATED_SEEDS: &[(BrewKind, &str, &str, &str, &str, &str)] = &[
    (BrewKind::Cask, "google-chrome", "Chrome 浏览器", "谷歌 Chrome 稳定快速网页浏览器", "159.0.8154.113", "browsers"),
    (BrewKind::Cask, "firefox", "Firefox 火狐", "Mozilla 隐私优先的开源浏览器", "162.0.2", "browsers"),
    (BrewKind::Cask, "brave-browser", "Brave 浏览器", "内置去广告追踪的极速浏览器", "1.101.68.0,201.68", "browsers"),
    (BrewKind::Cask, "microsoft-edge", "Edge 浏览器", "微软 Chromium 内核浏览器", "159.0.4402.72,4a9e0f88-49ce-4355-8c11-c6c0d56cc807", "browsers"),
    (BrewKind::Cask, "visual-studio-code", "VS Code", "微软开源代码编辑器，插件生态最丰富", "1.151.1", "editors"),
    (BrewKind::Cask, "zed", "Zed 编辑器", "主打极速与协作的新一代代码编辑器", "1.33.0", "editors"),
    (BrewKind::Cask, "sublime-text", "Sublime Text", "轻量顺滑的文本与代码编辑器", "4215", "editors"),
    (BrewKind::Cask, "trae", "Trae AI 编辑器", "字节跳动推出的 AI 编程编辑器", "2.3.119966", "editors"),
    (BrewKind::Cask, "iterm2", "iTerm2 终端", "macOS 经典好用的终端增强工具", "3.7.10", "editors"),
    (BrewKind::Cask, "warp", "Warp 终端", "现代交互式块状命令行终端", "0.2026.12.16.08.18.stable_00", "editors"),
    (BrewKind::Cask, "ghostty", "Ghostty 终端", "兼顾速度与原生体验的 GPU 终端", "1.4.0", "editors"),
    (BrewKind::Cask, "wechat", "微信 Mac 版", "腾讯微信桌面客户端", "4.2.1.100,270692", "social"),
    (BrewKind::Cask, "dingtalk", "钉钉", "阿里钉钉办公协作客户端", "9.0.18,61232200", "social"),
    (BrewKind::Cask, "feishu", "飞书", "字节跳动飞书办公协作平台", "8.12.7,efd8a17e", "social"),
    (BrewKind::Cask, "telegram", "Telegram", "Telegram 官方桌面客户端", "13.5.0,283726", "social"),
    (BrewKind::Cask, "slack", "Slack", "团队即时沟通与协作工具", "4.53.304", "social"),
    (BrewKind::Cask, "raycast", "Raycast 启动器", "高效键盘启动器与工作效率神器", "2.18.1.0", "efficiency"),
    (BrewKind::Cask, "rectangle", "Rectangle 分屏", "免费开源的窗口快捷键分屏工具", "2.0.7", "efficiency"),
    (BrewKind::Cask, "alt-tab", "AltTab 窗口切换", "在 Mac 上复刻 Windows 风格 Alt+Tab 切换", "11.12.0", "efficiency"),
    (BrewKind::Cask, "maccy", "Maccy 剪贴板", "轻量干净的剪贴板历史管理工具", "2.8.0", "efficiency"),
    (BrewKind::Cask, "stats", "Stats 状态栏", "在菜单栏实时显示 CPU/内存/网络/温度", "3.1.5", "efficiency"),
    (BrewKind::Cask, "keka", "Keka 压缩解压", "macOS 简洁好用的压缩与解压工具", "1.6.8", "efficiency"),
    (BrewKind::Cask, "the-unarchiver", "解压专家 The Unarchiver", "支持 RAR/7z 等格式的经典免费解压工具", "4.3.9,147,1742287964", "efficiency"),
    (BrewKind::Cask, "appcleaner", "AppCleaner", "卸载软件时顺带清理关联残留文件", "3.7", "efficiency"),
    (BrewKind::Cask, "iina", "IINA 播放器", "专为 macOS 设计的现代视频播放器", "1.5.2", "media"),
    (BrewKind::Cask, "vlc", "VLC 播放器", "支持全格式播放的开源老牌播放器", "3.0.24", "media"),
    (BrewKind::Cask, "obs", "OBS Studio 录屏直播", "开源免费的专业录屏与直播推流工具", "33.0.3", "media"),
    (BrewKind::Cask, "spotify", "Spotify 音乐", "Spotify 音乐流媒体桌面客户端", "1.3.14.3042", "media"),
    (BrewKind::Cask, "neteasemusic", "网易云音乐", "网易云音乐 Mac 客户端", "3.1.15,3480", "media"),
    (BrewKind::Cask, "qqmusic", "QQ音乐", "腾讯 QQ 音乐桌面客户端", "11.12.0,01,1-0c58d5cc333cbb8768a0b6329cf28434a3ea19671274a416d1f3e64a8f27d73f-6b24d923", "media"),
    (BrewKind::Cask, "snipaste", "Snipaste 截图", "好用的截图、贴图与标注工具", "2.11.3", "media"),
    (BrewKind::Cask, "orbstack", "OrbStack 容器", "轻量快速的 Docker / Linux 容器与虚拟机引擎", "2.2.5,21124", "dev_desktop"),
    (BrewKind::Cask, "postman", "Postman", "API 接口调试、测试与文档协作工具", "12.42.3", "dev_desktop"),
    (BrewKind::Cask, "insomnia", "Insomnia API 工具", "简洁优雅的 REST / GraphQL 调试客户端", "13.5.0", "dev_desktop"),
    (BrewKind::Cask, "tableplus", "TablePlus 数据库", "现代漂亮的多数据库图形管理客户端", "27.5.0,862", "dev_desktop"),
    (BrewKind::Cask, "fork", "Fork Git 客户端", "好用的 Git 图形化提交与分支管理工具", "2.70.2", "dev_desktop"),
    (BrewKind::Cask, "github", "GitHub Desktop", "GitHub 官方桌面客户端", "4.0.1-53be01da", "dev_desktop"),
    (BrewKind::Cask, "tailscale-app", "Tailscale 组网", "基于 WireGuard 的零配置异地组网工具", "1.106.7", "dev_desktop"),
    (BrewKind::Cask, "bitwarden", "Bitwarden 密码库", "开源免费的跨平台密码管理器", "2026.11.2", "dev_desktop"),
    (BrewKind::Formula, "git", "Git 版本控制", "分布式版本控制核心工具", "2.98.0", "git_tools"),
    (BrewKind::Formula, "gh", "GitHub CLI (gh)", "在终端里直接操作 GitHub PR / Issue / Release", "2.108.0", "git_tools"),
    (BrewKind::Formula, "git-delta", "Delta 差异高亮", "让 git diff 输出更美观易读的语法高亮分页器", "0.25.0", "git_tools"),
    (BrewKind::Formula, "lazygit", "Lazygit 界面", "在终端里点点键盘轻松操作 Git 分支与提交", "0.68.0", "git_tools"),
    (BrewKind::Formula, "ripgrep", "Ripgrep (rg)", "比 grep 快得多的代码全文搜索工具", "16.0.0", "search_shell"),
    (BrewKind::Formula, "fd", "fd 文件查找", "比 find 更顺手易用的文件查找工具", "10.5.2", "search_shell"),
    (BrewKind::Formula, "fzf", "fzf 模糊搜索", "命令行交互式模糊查找历史命令与文件", "0.76.0", "search_shell"),
    (BrewKind::Formula, "bat", "Bat 文件预览", "自带语法高亮和 Git 标记的 cat 替代品", "0.27.0", "search_shell"),
    (BrewKind::Formula, "eza", "eza 目录列表", "带图标与 Git 状态的现代 ls 替代命令", "0.23.5", "search_shell"),
    (BrewKind::Formula, "zoxide", "zoxide 目录跳转", "记住常用目录的智能 cd 跳转工具", "0.11.0", "search_shell"),
    (BrewKind::Formula, "starship", "Starship 提示符", "跨 shell 极速美观的命令行提示符", "1.28.1", "search_shell"),
    (BrewKind::Formula, "jq", "jq JSON 处理", "命令行里切分、过滤、格式化 JSON 的瑞士军刀", "1.8.2", "search_shell"),
    (BrewKind::Formula, "yq", "yq YAML 处理", "像 jq 处理 JSON 一样轻松处理 YAML 文件", "4.55.1", "search_shell"),
    (BrewKind::Formula, "btop", "btop 资源监控", "高颜值终端 CPU / 内存 / 磁盘 / 网络监控面板", "1.4.8", "system_term"),
    (BrewKind::Formula, "htop", "htop 进程查看", "交互式终端进程管理器", "3.5.3", "system_term"),
    (BrewKind::Formula, "tmux", "tmux 终端复用", "终端分屏与后台会话保持神器", "3.8a", "system_term"),
    (BrewKind::Formula, "wget", "wget 下载器", "经典的命令行文件下载工具", "1.25.0", "system_term"),
    (BrewKind::Formula, "tree", "tree 目录树", "以树形图清晰打印目录结构", "2.3.2", "system_term"),
    (BrewKind::Formula, "nmap", "nmap 端口扫描", "经典网络探测与端口扫描安全工具", "7.993", "system_term"),
    (BrewKind::Formula, "direnv", "direnv 环境变量", "进入目录自动加载项目专属环境变量", "2.38.2", "system_term"),
    (BrewKind::Formula, "python@3.13", "Python 3.13", "Python 3.13 官方发行版", "3.13.18", "languages"),
    (BrewKind::Formula, "uv", "uv Python 包管理", "Astral 出品的极速 Python 包与虚拟环境管理器", "0.14.0", "languages"),
    (BrewKind::Formula, "go", "Go 语言", "Google Go 编程语言编译器与工具链", "1.27.5", "languages"),
    (BrewKind::Formula, "rust", "Rust 语言", "Rust 编程语言官方编译器与 Cargo 工具链", "1.100.1", "languages"),
    (BrewKind::Formula, "node", "Node.js 运行时", "Node.js JavaScript 运行时（当前 LTS 分支）", "26.15.1", "languages"),
    (BrewKind::Formula, "pnpm", "pnpm 包管理", "高效节省磁盘空间的 Node.js 包管理器", "12.30.1", "languages"),
    (BrewKind::Formula, "openjdk@21", "OpenJDK 21 (Java)", "开源 Java 21 LTS 开发运行环境", "21.0.13.1", "languages"),
    (BrewKind::Formula, "maven", "Maven 构建工具", "Java 项目构建与依赖管理工具", "3.10.3", "languages"),
    (BrewKind::Formula, "kubernetes-cli", "kubectl 集群工具", "Kubernetes 官方命令行管理工具", "1.38.0", "devops_media"),
    (BrewKind::Formula, "helm", "Helm 包管理", "Kubernetes 应用包管理与部署工具", "4.3.3", "devops_media"),
    (BrewKind::Formula, "k9s", "K9s 集群面板", "在终端里直观管理 K8s 集群资源的 TUI 工具", "0.60.0", "devops_media"),
    (BrewKind::Formula, "docker", "Docker CLI 客户端", "Docker 命令行客户端（引擎需配 OrbStack 等）", "29.10.2", "devops_media"),
    (BrewKind::Formula, "docker-compose", "Docker Compose", "多容器应用编排定义与运行工具", "5.8.1", "devops_media"),
    (BrewKind::Formula, "ffmpeg", "FFmpeg 音视频处理", "音视频转码、剪辑、提取的终极瑞士军刀", "9.1", "devops_media"),
    (BrewKind::Formula, "imagemagick", "ImageMagick 图片处理", "命令行批量处理、转换、压缩图片", "7.1.2-38", "devops_media"),
    (BrewKind::Formula, "pandoc", "Pandoc 文档转换", "Markdown / Word / PDF / HTML 万能文档格式转换", "3.15", "devops_media"),
    (BrewKind::Formula, "yt-dlp", "yt-dlp 视频下载", "开源命令行音视频下载工具", "2026.12.12", "devops_media"),
    (BrewKind::Formula, "shellcheck", "ShellCheck 脚本检查", "自动检查 Shell 脚本里的语法坑与坏味道", "0.12.0", "devops_media"),
    (BrewKind::Cask, "wechatwork", "企业微信", "腾讯企业微信桌面客户端", "5.0.16.95149", "social"),
    (BrewKind::Cask, "grok-build-app", "Cursor 编辑器", "深度集成 AI 的代码编辑器（官网 cursor.com 官方包）", "3.36.4,5bc9968f8fd296fb222e9752a5194c9ae05aa76c", "editors"),
    (BrewKind::Cask, "docker-desktop", "Docker Desktop", "Docker 官方桌面容器管理应用", "4.103.0,249122", "dev_desktop"),
    (BrewKind::Cask, "obsidian", "Obsidian 笔记", "本地 Markdown 双向链接知识管理利器", "1.16.2", "efficiency"),
    (BrewKind::Cask, "notion", "Notion 笔记", "一体化文档、笔记与团队协作空间", "7.48.0", "efficiency"),
    (BrewKind::Formula, "p7zip", "7-Zip 压缩 (p7zip)", "命令行 7z 高压缩比压缩解压工具", "17.06", "system_term"),
    (BrewKind::Formula, "sevenzip", "7-Zip 官方版", "7-Zip 官方命令行压缩解压工具", "26.06", "system_term"),
    (BrewKind::Formula, "zsh", "Zsh Shell", "强大的交互式命令行 Shell", "5.9.3", "search_shell"),
    (BrewKind::Formula, "neovim", "Neovim 编辑器", "现代高性能 Vim 分支终端编辑器", "0.13.0", "editors_f"),
    (BrewKind::Formula, "rust-analyzer", "rust-analyzer", "Rust 官方 IDE 语言分析后端", "2026-12-21", "languages"),
    (BrewKind::Formula, "protobuf", "Protocol Buffers (protoc)", "Google Protobuf 编译器工具", "37.0", "devops_media"),
    (BrewKind::Formula, "pre-commit", "pre-commit 钩子", "Git 提交前代码格式化与检查框架", "4.7.0", "git_tools"),
    (BrewKind::Formula, "golangci-lint", "golangci-lint", "Go 语言代码静态检查聚合工具", "2.16.0", "languages"),
    (BrewKind::Formula, "ansible", "Ansible 自动化", "无代理 IT 自动化部署与配置工具", "15.1.0", "devops_media"),
    (BrewKind::Formula, "mas", "Mas 商店命令行", "Mac App Store 命令行工具，精准比对与升级商店应用", "", "devops_media"),
    (BrewKind::Formula, "podman", "Podman 容器 CLI", "无守护进程容器管理工具", "6.2.1", "devops_media"),
    (BrewKind::Formula, "nvm", "nvm Node 版本管理", "多版本 Node.js 切换管理工具", "0.42.0", "languages"),
];

/// 严格校验 brew token：只允许字母数字开头的安全字符，杜绝 `-` 开头的参数注入与 shell 元字符
pub fn validate_brew_token(token: &str) -> bool {
    let t = token.trim();
    if t.is_empty() || t.len() > 80 { return false; }
    if t != token { return false; } // 不允许首尾空白
    let first = t.chars().next().unwrap();
    if !first.is_ascii_alphanumeric() { return false; }
    t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '+' | '-'))
}

pub fn find_brew_executable() -> Option<String> {
    fsutil::find_executable("brew")
}

fn apply_brew_cmd_env(cmd: &mut Command) {
    cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    cmd.env("HOMEBREW_NO_ENV_HINTS", "1");
    if let Some(p) = crate::self_update::detect_system_proxy() {
        for k in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
            cmd.env(k, &p);
        }
    }
}

/// 获取已安装 formula 与 cask 的 token 集合（纯本地 `brew list -1`，不访问网络）
pub fn installed_brew_sets() -> (HashSet<String>, HashSet<String>) {
    let mut f_set = HashSet::new();
    let mut c_set = HashSet::new();
    if let Some(brew) = find_brew_executable() {
        let rf = fsutil::run_process(&brew, &["list", "--formula", "-1"], 15);
        if rf.ok() {
            for l in rf.stdout.lines() {
                let t = l.trim();
                if !t.is_empty() { f_set.insert(t.to_string()); }
            }
        }
        let rc = fsutil::run_process(&brew, &["list", "--cask", "-1"], 15);
        if rc.ok() {
            for l in rc.stdout.lines() {
                let t = l.trim();
                if !t.is_empty() { c_set.insert(t.to_string()); }
            }
        }
    }
    (f_set, c_set)
}

#[derive(Debug, Deserialize)]
struct RawInfoJson {
    #[serde(default)]
    formulae: Vec<RawPkg>,
    #[serde(default)]
    casks: Vec<RawPkg>,
}

#[derive(Debug, Deserialize)]
struct RawPkg {
    #[serde(default)]
    name: serde_json::Value,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    desc: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    versions: Option<RawVersions>,
    #[serde(default)]
    installed: Option<serde_json::Value>,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    disable_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawVersions {
    #[serde(default)]
    stable: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BrewInfoMeta {
    pub desc: String,
    pub version: String,
    pub is_installed: bool,
    pub disabled: bool,
    pub disable_reason: String,
}

fn parse_pkg_meta(p: &RawPkg) -> BrewInfoMeta {
    let mut installed_v = false;
    if let Some(inst) = &p.installed {
        if let Some(arr) = inst.as_array() {
            installed_v = !arr.is_empty();
        }
    }
    BrewInfoMeta {
        desc: p.desc.clone().unwrap_or_default(),
        version: p.version.clone().or_else(|| p.versions.as_ref().and_then(|v| v.stable.clone())).unwrap_or_default(),
        is_installed: installed_v,
        disabled: p.disabled,
        disable_reason: p.disable_reason.clone().unwrap_or_default(),
    }
}

pub fn parse_brew_info_json(text: &str) -> HashMap<String, BrewInfoMeta> {
    let mut out = HashMap::new();
    let Ok(parsed) = serde_json::from_str::<RawInfoJson>(text) else { return out };
    for f in &parsed.formulae {
        if let Some(name) = f.name.as_str() {
            out.insert(name.to_string(), parse_pkg_meta(f));
        }
    }
    for c in &parsed.casks {
        if let Some(tok) = &c.token {
            out.insert(tok.clone(), parse_pkg_meta(c));
        }
    }
    out
}

/// 批量查询 brew info（自动分桶类型；若因个别无效包整批失败则拆小批重试）
fn fetch_info_batch(tokens: &[String], kind: BrewKind) -> HashMap<String, BrewInfoMeta> {
    let mut out = HashMap::new();
    if tokens.is_empty() { return out; }
    let Some(brew) = find_brew_executable() else { return out };
    let flag = if kind == BrewKind::Cask { "--cask" } else { "--formula" };

    let valid_tokens: Vec<String> = tokens.iter().filter(|t| validate_brew_token(t)).cloned().collect();
    for chunk in valid_tokens.chunks(35) {
        let mut args: Vec<&str> = vec!["info", "--json=v2", flag];
        let s_chunk: Vec<&str> = chunk.iter().map(|s| s.as_str()).collect();
        args.extend(s_chunk);
        let r = fsutil::run_process(&brew, &args, 30);
        if r.ok() && r.stdout.trim_start().starts_with('{') {
            out.extend(parse_brew_info_json(&r.stdout));
        } else {
            // 小批重试隔离无效包
            for sub in chunk.chunks(8) {
                let mut a2: Vec<&str> = vec!["info", "--json=v2", flag];
                let s2: Vec<&str> = sub.iter().map(|s| s.as_str()).collect();
                a2.extend(s2);
                let r2 = fsutil::run_process(&brew, &a2, 20);
                if r2.ok() && r2.stdout.trim_start().starts_with('{') {
                    out.extend(parse_brew_info_json(&r2.stdout));
                }
            }
        }
    }
    out
}

/// 获取精选目录并合并本机安装状态（版本优先取实时 brew info，失败用精选内置版本兜底，不联网也能秒出列表）
pub fn load_curated_packages() -> Vec<BrewItem> {
    let (f_inst, c_inst) = installed_brew_sets();
    let mut items: Vec<BrewItem> = CURATED_SEEDS.iter().map(|(k, tok, title, zh, ver, cat)| {
        let installed = match k {
            BrewKind::Cask => c_inst.contains(*tok),
            BrewKind::Formula => f_inst.contains(*tok),
        };
        BrewItem {
            kind: *k,
            token: tok.to_string(),
            title: title.to_string(),
            desc: zh.to_string(),
            version: ver.to_string(),
            category: cat.to_string(),
            is_installed: installed,
            is_featured: true,
            disabled: false,
            disable_reason: String::new(),
        }
    }).collect();

    // 后台一次性拉实时版本与停用状态增强展示
    let f_tokens: Vec<String> = items.iter().filter(|i| i.kind == BrewKind::Formula).map(|i| i.token.clone()).collect();
    let c_tokens: Vec<String> = items.iter().filter(|i| i.kind == BrewKind::Cask).map(|i| i.token.clone()).collect();
    let mut meta = fetch_info_batch(&f_tokens, BrewKind::Formula);
    meta.extend(fetch_info_batch(&c_tokens, BrewKind::Cask));

    for it in &mut items {
        if let Some(m) = meta.get(&it.token) {
            if !m.version.is_empty() { it.version = m.version.split(',').next().unwrap_or(&m.version).trim().to_string(); }
            it.disabled = m.disabled;
            it.disable_reason = m.disable_reason.clone();
            it.is_installed = m.is_installed || it.is_installed;
        }
    }
    items
}

/// 解析 `brew search --desc` 输出（==> Formulae / ==> Casks 两节，形如 `token: 描述` 或 `token`）
pub fn parse_brew_search_desc(text: &str) -> Vec<(BrewKind, String, String)> {
    let mut out = Vec::new();
    let mut cur_kind: Option<BrewKind> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() { continue; }
        if t.starts_with("==>") {
            if t.contains("Cask") || t.contains("cask") {
                cur_kind = Some(BrewKind::Cask);
            } else {
                cur_kind = Some(BrewKind::Formula);
            }
            continue;
        }
        // 若 brew 未输出分段标题（兼容少数版本行为），默认按 Formula 兜底
        let Some(kind) = cur_kind else {
            if let Some((k, tok, d)) = parse_single_search_line(t, BrewKind::Formula) {
                out.push((k, tok, d));
            }
            continue;
        };
        if let Some((k, tok, d)) = parse_single_search_line(t, kind) {
            out.push((k, tok, d));
        }
    }
    out
}

/// 解析 `brew search <query>`（按名称搜索）输出：==> Formulae / ==> Casks 分段下的 token 列表
pub fn parse_brew_search_names(text: &str) -> Vec<(BrewKind, String)> {
    let mut out = Vec::new();
    let mut cur: Option<BrewKind> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() { continue; }
        if t.starts_with("==>") {
            cur = Some(if t.contains("Cask") || t.contains("cask") { BrewKind::Cask } else { BrewKind::Formula });
            continue;
        }
        if t.starts_with("Warning:") || t.starts_with("Error:") { continue; }
        let kind = cur.unwrap_or(BrewKind::Formula);
        for tok in t.split_whitespace() {
            if validate_brew_token(tok) {
                out.push((kind, tok.to_string()));
            }
        }
    }
    out
}

fn parse_single_search_line(line: &str, kind: BrewKind) -> Option<(BrewKind, String, String)> {
    if line.starts_with("Warning:") || line.starts_with("Error:") { return None; }
    let (tok, desc) = match line.split_once(':') {
        Some((k, d)) => (k.trim(), d.trim()),
        None => (line.trim(), ""),
    };
    if !validate_brew_token(tok) { return None; }
    Some((kind, tok.to_string(), desc.to_string()))
}

/// 在线搜索 Homebrew 全市场：合并「名称搜索 brew search <q>」与「简介搜索 brew search --desc <q>」，
/// 按 精确同名 > 前缀匹配 > 包名命中 > 简介命中 排序，并合并实时版本与已安装/停用状态。
pub fn search_brew_market(query: &str) -> Result<Vec<BrewItem>, String> {
    let q = query.trim();
    if q.is_empty() { return Err("请输入要搜索的关键词（如 ffmpeg、python、chrome）".into()); }
    if q.starts_with('-') || q.len() > 100 || q.contains('\0') {
        return Err("搜索关键词包含不允许的字符".into());
    }
    let Some(brew) = find_brew_executable() else {
        return Err("未找到 Homebrew（brew）。请先安装 Homebrew（https://brew.sh）".into());
    };

    // 1) 按名称搜索（并发）
    // 2) 按简介搜索（含 desc 标志；部分旧版 brew 不支持则自动回退普通 search）
    let q_name = q.to_string();
    let q_desc = q.to_string();
    let brew_n = brew.clone();
    let brew_d = brew.clone();
    let (name_res, desc_res) = std::thread::scope(|sc| {
        let h1 = sc.spawn(move || {
            let r = fsutil::run_process(&brew_n, &["search", &q_name], 40);
            if r.ok() { (r.stdout, r.stderr, true) } else { (r.stdout, r.stderr, false) }
        });
        let h2 = sc.spawn(move || {
            let r = fsutil::run_process(&brew_d, &["search", "--desc", &q_desc], 40);
            if r.ok() { (r.stdout, r.stderr, true) } else { (r.stdout, r.stderr, false) }
        });
        (h1.join().unwrap_or_default(), h2.join().unwrap_or_default())
    });

    let name_hits = parse_brew_search_names(&name_res.0);
    let desc_hits = parse_brew_search_desc(&desc_res.0);

    // 精确同名探测：若关键词本身合法 token，直接查 info 确保本体一定排在结果里（即便简介没写名字）
    let exact_q_valid = validate_brew_token(q);
    let exact_meta_f = if exact_q_valid { fetch_info_batch(&[q.to_string()], BrewKind::Formula) } else { HashMap::new() };
    let exact_meta_c = if exact_q_valid { fetch_info_batch(&[q.to_string()], BrewKind::Cask) } else { HashMap::new() };

    // 建立有序候选队列（去重 key = (kind, token)）
    let mut ordered: Vec<(BrewKind, String, String)> = Vec::new(); // (kind, token, desc_hint)
    let mut seen: HashSet<(BrewKind, String)> = HashSet::new();

    // 精确同名插队最前（Formula 与 Cask 各最多一条）
    for (kind, meta_map) in [(BrewKind::Formula, &exact_meta_f), (BrewKind::Cask, &exact_meta_c)] {
        if let Some(m) = meta_map.get(q) {
            let key = (kind, q.to_string());
            if seen.insert(key) {
                ordered.push((kind, q.to_string(), m.desc.clone()));
            }
        }
    }
    // 其次名称搜索命中（保持 brew 相关度顺序）
    for (kind, tok) in &name_hits {
        if seen.insert((*kind, tok.clone())) {
            ordered.push((*kind, tok.clone(), String::new()));
        }
    }
    // 最后简介搜索补充
    for (kind, tok, d) in &desc_hits {
        if seen.insert((*kind, tok.clone())) {
            ordered.push((*kind, tok.clone(), d.clone()));
        }
    }

    if ordered.is_empty() {
        if !name_res.2 && !desc_res.2 {
            let err_tail = name_res.1.trim().chars().take(200).collect::<String>();
            return Err(format!("搜索失败（brew 未成功返回）：{}", err_tail));
        }
        return Ok(Vec::new());
    }

    let picked: Vec<_> = ordered.into_iter().take(80).collect();
    let f_tokens: Vec<String> = picked.iter().filter(|(k, _, _)| *k == BrewKind::Formula).map(|(_, t, _)| t.clone()).collect();
    let c_tokens: Vec<String> = picked.iter().filter(|(k, _, _)| *k == BrewKind::Cask).map(|(_, t, _)| t.clone()).collect();
    let mut meta = fetch_info_batch(&f_tokens, BrewKind::Formula);
    meta.extend(fetch_info_batch(&c_tokens, BrewKind::Cask));
    // 精确同名已查到的 info 也合并进去
    meta.extend(exact_meta_f);
    meta.extend(exact_meta_c);

    let (f_inst, c_inst) = installed_brew_sets();
    let ql = q.to_lowercase();
    let mut indexed: Vec<(usize, usize, BrewItem)> = Vec::new();
    for (idx, (kind, tok, s_desc)) in picked.into_iter().enumerate() {
        let m = meta.get(&tok);
        // 官方已停用的同名包若存在（如已废弃），优先展示可用替代，沉底处理 disabled
        let tl = tok.to_lowercase();
        let mut rank = if tl == ql { 0usize } else if tl.starts_with(&ql) { 1 } else { 2 };
        if !name_hits.iter().any(|(k, t)| *k == kind && t == &tok) && rank == 2 {
            rank = 3; // 仅简介命中的排在包名命中之后
        }
        if m.map(|x| x.disabled).unwrap_or(false) { rank += 100; }

        let is_inst = m.map(|x| x.is_installed).unwrap_or(false) || match kind {
            BrewKind::Formula => f_inst.contains(&tok),
            BrewKind::Cask => c_inst.contains(&tok),
        };
        let title = if tok == q && !s_desc.is_empty() { tok.clone() } else { tok.clone() };
        indexed.push((rank, idx, BrewItem {
            kind,
            token: tok.clone(),
            title,
            desc: m.map(|x| if x.desc.is_empty() { s_desc.clone() } else { x.desc.clone() }).unwrap_or(s_desc),
            version: m.map(|x| x.version.split(',').next().unwrap_or(&x.version).trim().to_string()).unwrap_or_default(),
            category: String::new(),
            is_installed: is_inst,
            is_featured: false,
            disabled: m.map(|x| x.disabled).unwrap_or(false),
            disable_reason: m.map(|x| x.disable_reason.clone()).unwrap_or_default(),
        }));
    }
    indexed.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    Ok(indexed.into_iter().map(|(_, _, it)| it).collect())
}

/// 流式执行 `brew install` / `brew uninstall`：实时回调日志，支持取消并对整个进程组发 SIGKILL 杀净孙进程
pub fn run_brew_action_stream(
    action: &str, // "install" | "uninstall"
    kind: BrewKind,
    token: &str,
    cancel: Arc<AtomicBool>,
    on_line: impl Fn(String) + Send + Sync + 'static,
) -> Result<String, String> {
    if action != "install" && action != "uninstall" {
        return Err(format!("不支持的 brew 操作：{action}"));
    }
    if !validate_brew_token(token) {
        return Err(format!("软件包名不合法（安全拦截）：{token}"));
    }
    let Some(brew) = find_brew_executable() else {
        return Err("未找到 Homebrew（brew），请先安装 Homebrew".into());
    };
    run_brew_stream_with_bin(&brew, action, kind, token, cancel, on_line)
}

fn run_brew_stream_with_bin(
    brew: &str,
    action: &str,
    kind: BrewKind,
    token: &str,
    cancel: Arc<AtomicBool>,
    on_line: impl Fn(String) + Send + Sync + 'static,
) -> Result<String, String> {
    let mut cmd = Command::new(&brew);
    cmd.arg(action);
    if kind == BrewKind::Cask { cmd.arg("--cask"); }
    cmd.arg(token);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    apply_brew_cmd_env(&mut cmd);
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|e| format!("启动 brew {action} 失败：{e}"))?;
    let pgid = child.id() as i32;

    let (tx, rx) = mpsc::channel::<String>();
    let spawn_reader = |pipe: Box<dyn std::io::Read + Send>| {
        let t = tx.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(pipe);
            for line in reader.lines() {
                match line {
                    Ok(l) => { if t.send(l).is_err() { break; } }
                    Err(_) => break,
                }
            }
        });
    };
    if let Some(out) = child.stdout.take() { spawn_reader(Box::new(out)); }
    if let Some(err) = child.stderr.take() { spawn_reader(Box::new(err)); }
    drop(tx);

    let mut recent_lines: VecDeque<String> = VecDeque::with_capacity(25);
    loop {
        for line in rx.try_iter() {
            if !line.trim().is_empty() {
                if recent_lines.len() >= 25 { recent_lines.pop_front(); }
                recent_lines.push_back(line.clone());
                on_line(line);
            }
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                // 再排空残留日志最多 1.5 秒
                let drain_end = Instant::now() + Duration::from_millis(1500);
                while Instant::now() < drain_end {
                    match rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(l) => {
                            if !l.trim().is_empty() {
                                if recent_lines.len() >= 25 { recent_lines.pop_front(); }
                                recent_lines.push_back(l.clone());
                                on_line(l);
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                let ok = st.success();
                if ok {
                    return Ok(format!("{} {} 成功", if action == "install" { "安装" } else { "卸载" }, token));
                } else {
                    let tail = recent_lines.iter().rev().take(8).rev().cloned().collect::<Vec<_>>().join("\n");
                    return Err(format!("brew {action} {} 失败（退出码 {:?}）：\n{}", token, st.code(), tail));
                }
            }
            Ok(None) => {
                if cancel.load(Ordering::Relaxed) {
                    unsafe { libc::kill(-pgid, libc::SIGKILL); }
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => {
                return Err(format!("等待 brew 进程状态出错：{e}"));
            }
        }
    }

    Err(format!("已取消或终止 {} {}（已清理全部子进程，不留后台残留下载）", action, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curated_seeds_are_all_valid_tokens_and_nonempty() {
        assert!(CURATED_SEEDS.len() >= 85, "精选目录应不少于 85 款");
        for (k, tok, title, zh, _v, _cat) in CURATED_SEEDS {
            assert!(validate_brew_token(tok), "精选 token 不合法: {}", tok);
            assert!(!title.is_empty() && !zh.is_empty(), "精选 {} 必须有标题与中文介绍", tok);
            let _ = k.label();
        }
    }

    #[test]
    fn validate_token_blocks_flag_and_injection() {
        assert!(validate_brew_token("ffmpeg"));
        assert!(validate_brew_token("python@3.13"));
        assert!(validate_brew_token("visual-studio-code"));
        assert!(!validate_brew_token("--help"));
        assert!(!validate_brew_token("-h"));
        assert!(!validate_brew_token("foo; touch /tmp/pwn"));
        assert!(!validate_brew_token("a b"));
        assert!(!validate_brew_token("$(id)"));
        assert!(!validate_brew_token(" a"));
        assert!(!validate_brew_token(""));
    }

    #[test]
    fn search_names_parser_reads_tokens_in_sections() {
        let s = "==> Formulae\nffmpeg\nffmpeg@4\n\n==> Casks\nffmpegx\n";
        let v = parse_brew_search_names(s);
        assert_eq!(v, vec![(BrewKind::Formula, "ffmpeg".into()), (BrewKind::Formula, "ffmpeg@4".into()), (BrewKind::Cask, "ffmpegx".into())]);
    }

    #[test]
    fn search_desc_parser_splits_formulae_and_casks() {
        let sample = "==> Formulae\nffmpeg: Play, record, convert, and stream audio and video\nlibavif: Library for encoding and decoding .avif files\n\n==> Casks\nsomeapp: Some GUI app description\nwarn-app:\n";
        let r = parse_brew_search_desc(sample);
        assert_eq!(r.len(), 4);
        assert_eq!(r[0], (BrewKind::Formula, "ffmpeg".into(), "Play, record, convert, and stream audio and video".into()));
        assert_eq!(r[3], (BrewKind::Cask, "warn-app".into(), "".into()));
    }

    #[test]
    fn info_json_parser_reads_formulae_casks_and_installed_state() {
        let j = r#"{
          "formulae": [{"name": "ffmpeg", "desc": "FFmpeg", "versions": {"stable": "7.1"}, "installed": []}],
          "casks": [{"token": "google-chrome", "name": ["Google Chrome"], "desc": "Browser", "version": "130.0", "installed": ["130.0"], "disabled": true, "disable_reason": "broken"}]
        }"#;
        let m = parse_brew_info_json(j);
        assert_eq!(m.len(), 2);
        let f = m.get("ffmpeg").unwrap();
        assert!(!f.is_installed);
        assert_eq!(f.version, "7.1");
        let c = m.get("google-chrome").unwrap();
        assert!(c.is_installed);
        assert!(c.disabled);
        assert_eq!(c.disable_reason, "broken");
    }

    #[test]
    fn run_action_rejects_invalid_token_before_spawning() {
        let cancel = Arc::new(AtomicBool::new(false));
        let r = run_brew_action_stream("install", BrewKind::Formula, "--help", cancel, |_| {});
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("安全拦截"));
    }

    #[test]
    fn cancel_brew_stream_kills_all_grandchildren_via_process_group() {
        let marker = format!("fxc_fake_brew_cancel_{}", std::process::id());
        let dir = std::env::temp_dir();
        let fake_brew = dir.join(format!("fake_brew_{}.sh", std::process::id()));
        // 假 brew 脚本：忽略参数，打印两行日志后启动两个孙 sleep 进程并等待
        let script = format!(
            "#!/bin/bash\necho '==> Downloading fake package...'\necho 'Progress 12%'\n(exec -a {}_c1 sleep 300) &\n(exec -a {}_c2 sleep 300) &\nwait\n",
            marker, marker
        );
        std::fs::write(&fake_brew, script).unwrap();
        let mut perm = std::fs::metadata(&fake_brew).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
        std::fs::set_permissions(&fake_brew, perm).unwrap();

        let cancel = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = mpsc::channel();
        let fake_path = fake_brew.to_string_lossy().to_string();
        let logs = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let logs_c = Arc::clone(&logs);

        let cancel_for_thread = cancel.clone();
        let handle = std::thread::spawn(move || {
            let r = run_brew_stream_with_bin(&fake_path, "install", BrewKind::Cask, "fakepkg", cancel_for_thread, move |l| {
                if let Ok(mut g) = logs_c.lock() { g.push(l); }
            });
            let _ = done_tx.send(r);
        });

        // 轮询等待假脚本确实输出日志且孙进程已启动（最多 8 秒），绝不依赖固定 sleep 猜机器负载
        let log_deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let has_log = logs.lock().map(|g| g.iter().any(|l| l.contains("Downloading fake package"))).unwrap_or(false);
            let pg = fsutil::run_process("/usr/bin/pgrep", &["-f", &format!("{}_c1", marker)], 2);
            let has_child = pg.status == 0 && !pg.stdout.trim().is_empty();
            if has_log && has_child { break; }
            assert!(Instant::now() < log_deadline, "8 秒内假 brew 脚本仍未输出日志并启动子进程");
            std::thread::sleep(Duration::from_millis(50));
        }
        cancel.store(true, Ordering::Relaxed);

        let res = done_rx.recv_timeout(Duration::from_secs(3)).expect("取消后 3 秒内必须返回，不得挂起！");
        let _ = handle.join();
        let _ = std::fs::remove_file(&fake_brew);

        assert!(res.is_err(), "取消后应返回错误说明");
        assert!(res.as_ref().unwrap_err().contains("已取消"), "错误文案应说明已取消: {:?}", res);
        let got_logs = logs.lock().unwrap().clone();
        assert!(got_logs.iter().any(|l| l.contains("Downloading fake package")), "实时日志回调应已收到脚本输出: {:?}", got_logs);

        std::thread::sleep(Duration::from_millis(250));
        let pg = fsutil::run_process("/usr/bin/pgrep", &["-f", &marker], 3);
        assert!(pg.stdout.trim().is_empty(), "取消后所有孙 sleep 进程都必须被进程组杀净: {}", pg.stdout);
    }
}

