use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// 归一化名称：去掉已知扩展名、小写、只保留字母数字（含中文汉字）
pub fn normalize(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw.to_string());
    let mut s = base.to_lowercase();
    const EXTS: [&str; 22] = [
        ".plist", ".savedstate", ".binarycookies", ".sfl3", ".sfl2", ".sfl", ".prefpane",
        ".qlgenerator", ".mdimporter", ".bundle", ".kext", ".appex", ".framework", ".xpc",
        ".pkg", ".bom", ".app", ".lck", ".lock", ".json", ".log", ".ips",
    ];
    for _ in 0..3 {
        let mut changed = false;
        for ext in EXTS {
            if s.ends_with(ext) {
                s.truncate(s.len() - ext.len());
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

pub fn strip_trailing_version(name: &str) -> String {
    // 匹配结尾的 " 6" / " 1.2.3" / "2024.3"
    let bytes = name.as_bytes();
    let mut end = bytes.len();
    while end > 0 && (bytes[end - 1] as char).is_whitespace() {
        end -= 1;
    }
    let mut i = end;
    while i > 0 {
        let ch = bytes[i - 1] as char;
        if ch.is_ascii_digit() || ch == '.' {
            i -= 1;
        } else {
            break;
        }
    }
    if i < end && i > 0 && (bytes[i - 1] as char).is_whitespace() {
        // 确认 i..end 含数字
        if name[i..end].chars().any(|c| c.is_ascii_digit()) {
            return name[..i].trim_end().to_string();
        }
    }
    name.to_string()
}

pub fn generic_tokens() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        [
            "app", "code", "helper", "agent", "service", "daemon", "updater", "update", "updates",
            "core", "base", "common", "data", "file", "files", "test", "tests", "tools", "tool",
            "sync", "cloud", "mail", "chat", "note", "notes", "music", "video", "photo", "photos",
            "player", "studio", "terminal", "term", "box", "hub", "lab", "labs", "pro", "plus",
            "max", "mini", "lite", "one", "go", "dev", "run", "time", "home", "desk", "dock",
            "work", "list", "open", "quick", "fast", "smart", "clean", "cleaner", "manager",
            "center", "desktop", "client", "server", "proxy", "vpn", "browser", "editor",
            "finder", "safari", "store", "tv", "news", "books", "maps", "weather", "stocks",
            "wallet", "health", "freeform", "clock", "calculator", "calendar", "contacts",
            "reminders", "textedit", "preview", "automator", "script",
        ]
        .into_iter()
        .collect()
    })
}

pub fn shared_vendors() -> &'static HashSet<&'static str> {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    SET.get_or_init(|| {
        [
            "microsoft", "google", "apple", "adobe", "jetbrains", "oracle", "mozilla", "tencent",
            "alibaba", "baidu", "netease", "sentry", "crashlytics", "fabric", "firebase", "sparkle",
            "electron", "chromium", "webkit", "keystone", "logitech", "logi", "intel", "nvidia",
            "amd", "canon", "brother", "epson", "hp", "dell", "samsung", "lenovo", "xiaomi",
            "huawei", "amazon", "aws", "azure", "cloudflare", "github", "gitlab",
            "openai", "anthropic", "facebook", "meta", "netflix", "spotify", "valve", "steam",
            "blizzard", "epicgames", "unity", "autodesk", "sketch",
        ]
        .into_iter()
        .collect()
    })
}

pub fn is_usable_token(norm: &str, min_len: usize) -> bool {
    if norm.chars().count() < min_len {
        return false;
    }
    if generic_tokens().contains(norm) || shared_vendors().contains(norm) {
        return false;
    }
    true
}

/// 词法路径规范化：展开 ~、折叠 . 与 ..，绝不解析软链接（保证删软链接时不会误伤目标）
pub fn lexical_standardize(path: &str) -> PathBuf {
    let expanded = if let Some(rest) = path.strip_prefix("~/") {
        home_dir().join(rest)
    } else if path == "~" {
        home_dir()
    } else {
        PathBuf::from(path)
    };
    let mut out = PathBuf::new();
    for comp in expanded.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/Users/Shared"))
}

pub struct SafetyGuard {
    pub home: PathBuf,
}

impl SafetyGuard {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn system_default() -> Self {
        Self { home: home_dir() }
    }

    pub fn h(&self, rel: &str) -> String {
        self.home.join(rel).to_string_lossy().into_owned()
    }

    pub fn protected_roots(&self) -> HashSet<String> {
        let h = |rel: &str| self.h(rel);
        [
            "/".to_string(), "/System".into(), "/Library".into(), "/usr".into(),
            "/bin".into(), "/sbin".into(), "/etc".into(), "/var".into(), "/private".into(),
            "/private/var".into(), "/private/tmp".into(), "/usr/local".into(), "/Users".into(),
            "/Applications".into(), "/Users/Shared".into(), h(""),
            h("Library"), h("Applications"), h(".config"), h(".local"), h(".local/share"),
            h(".local/state"), h(".cache"), h(".local/bin"),
            h("Library/Application Support"),
            h("Library/Application Support/CrashReporter"),
            h("Library/Application Scripts"), h("Library/Caches"), h("Library/HTTPStorages"),
            h("Library/Logs"), h("Library/Logs/DiagnosticReports"), h("Library/Preferences"),
            h("Library/Preferences/ByHost"), h("Library/Containers"), h("Library/Group Containers"),
            h("Library/LaunchAgents"), h("Library/Saved Application State"), h("Library/WebKit"),
            h("Library/Services"), h("Library/Internet Plug-Ins"), h("Library/QuickLook"),
            h("Library/Spotlight"), h("Library/PreferencePanes"), h("Library/Input Methods"),
            h("Library/Application Support/com.apple.sharedfilelist/com.apple.LSSharedFileList.ApplicationRecentDocuments"),
            "/Library/Application Support".into(), "/Library/Caches".into(),
            "/Library/LaunchAgents".into(), "/Library/LaunchDaemons".into(),
            "/Library/PrivilegedHelperTools".into(), "/Library/Logs".into(),
            "/Library/Logs/DiagnosticReports".into(), "/Library/Preferences".into(),
            "/Library/Extensions".into(), "/Library/PreferencePanes".into(),
            "/Library/Internet Plug-Ins".into(), "/Library/QuickLook".into(),
            "/Library/Spotlight".into(), "/Library/Services".into(), "/Library/Input Methods".into(),
            "/usr/local/bin".into(), "/usr/local/sbin".into(), "/usr/local/share".into(),
            "/usr/local/etc".into(), "/usr/local/lib".into(), "/usr/local/var".into(),
            "/usr/local/opt".into(), "/opt/homebrew/bin".into(),
        ]
        .into_iter()
        .collect()
    }

    pub fn protected_exact(&self) -> HashSet<String> {
        let h = |rel: &str| self.h(rel);
        [
            h(".ssh"), h(".gnupg"), h("Library/Keychains"),
            h(".gradle/gradle.properties"), h(".gradle/init.gradle"), h(".gradle/init.gradle.kts"),
            h(".npmrc"), h(".pypirc"), h(".gitconfig"), h(".git-credentials"),
            h(".zshrc"), h(".zprofile"), h(".zshenv"), h(".bashrc"), h(".bash_profile"),
            h(".profile"), h(".kube/config"), h(".aws/credentials"), h(".aws/config"),
            h(".docker/config.json"), h(".config/gh/hosts.yml"), h(".config/git/credentials"),
            h("Documents"), h("Desktop"),
        ]
        .into_iter()
        .collect()
    }

    pub fn protected_prefixes(&self) -> Vec<String> {
        let h = |rel: &str| self.h(rel);
        vec![
            "/System/".into(), "/System/Volumes/".into(), "/usr/bin/".into(), "/usr/sbin/".into(),
            "/usr/lib/".into(), "/usr/libexec/".into(), "/usr/share/".into(), "/bin/".into(),
            "/sbin/".into(), "/dev/".into(), "/Library/Apple/".into(),
            "/Library/SystemExtensions/".into(), "/Library/KernelCollections/".into(),
            "/Library/Receipts/".into(), "/private/var/db/".into(),
            h(".ssh/"), h(".gnupg/"), h("Library/Keychains/"), h("Library/Mail/"),
            h("Library/Messages/"), h("Library/Mobile Documents/"), h("Library/Photos/"),
            h("Library/Application Support/com.apple.TCC/"), h(".Trash/"),
            // ===== Coding Agent 凭证、规则、钩子、插件目录硬保护 =====
            h(".claude/hooks/"), h(".claude/skills/"), h(".claude/agents/"), h(".claude/plugins/"),
            h(".claude/commands/"), h(".claude/rules/"),
            h(".codex/rules/"), h(".codex/instructions/"), h(".codex/prompts/"),
            h(".qoder/.auth/"), h(".pi/agent/bin/"), h(".pi/agent/npm/"),
            h(".local/share/opencode/repos/"),
        ]
    }

    /// 判断普通路径是否允许删除（防误删的核心闸门）
    pub fn is_path_protected(&self, path: &str) -> bool {
        let std = lexical_standardize(path);
        let p = std.to_string_lossy();
        if p.is_empty() || p == "/" || std == self.home || p == "/Users" {
            return true;
        }
        if self.protected_roots().contains(p.as_ref()) || self.protected_exact().contains(p.as_ref()) {
            return true;
        }
        for pre in self.protected_prefixes() {
            if p.starts_with(&pre) {
                return true;
            }
        }
        let comps = std.components().count();
        if comps < 3 {
            // 至少需要 /a/b 两级深度，杜绝传 /Library 这类路径
            return true;
        }
        false
    }

    pub fn is_valid_pkg_identifier(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 255
            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    }

    pub fn is_valid_label(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 255
            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    }
}

/// 严格限制只能对 /Library、/usr/local、/opt、/Users 下的非保护目录执行管理员 rm
pub fn is_admin_removal_allowed(path: &str, guard: &SafetyGuard) -> bool {
    if guard.is_path_protected(path) {
        return false;
    }
    let std = lexical_standardize(path);
    let p = std.to_string_lossy();
    p.starts_with("/Library/")
        || p.starts_with("/usr/local/")
        || p.starts_with("/opt/")
        || p.starts_with("/Users/")
        || crate::engine_residue::is_valid_engine_resolver_file(p.as_ref())
}

pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_preserves_cjk_and_strips_known_exts() {
        assert_eq!(normalize("com.foo.Bar.plist"), "comfoobar");
        assert_eq!(normalize("企业微信"), "企业微信");
        assert_eq!(normalize("com.foo.Bar.savedState"), "comfoobar");
        assert_eq!(normalize("App.sfl3"), "app");
    }

    #[test]
    fn strip_version_works() {
        assert_eq!(strip_trailing_version("Bartender 6"), "Bartender");
        assert_eq!(strip_trailing_version("Foo 1.2.3"), "Foo");
        assert_eq!(strip_trailing_version("iTerm"), "iTerm");
    }

    #[test]
    fn guard_blocks_system_and_credentials() {
        let g = SafetyGuard::new("/Users/tester");
        assert!(g.is_path_protected("/"));
        assert!(g.is_path_protected("/System/Library"));
        assert!(g.is_path_protected("/Library"));
        assert!(g.is_path_protected("/Users/tester/Library/Caches"));
        assert!(g.is_path_protected("/Users/tester/.ssh/id_rsa"));
        assert!(g.is_path_protected("/Users/tester/.aws/credentials"));
        assert!(g.is_path_protected("/Users/tester/.gradle/gradle.properties"));
        assert!(g.is_path_protected("/Users/tester/.npmrc"));
        assert!(g.is_path_protected("/Users/tester"));
        assert!(g.is_path_protected("/Users/tester/Library/Mail/INBOX"));
        assert!(!g.is_path_protected("/Users/tester/Library/Caches/com.foo.app"));
        assert!(is_admin_removal_allowed("/Library/LaunchDaemons/com.foo.daemon.plist", &g));
        assert!(!is_admin_removal_allowed("/usr/bin/ls", &g));
    }

    #[test]
    fn shell_quote_handles_injection() {
        let q = shell_quote("/tmp/a'; rm -rf /; echo 'b");
        assert_eq!(q, "'/tmp/a'\\''; rm -rf /; echo '\\''b'");
        assert!(SafetyGuard::is_valid_pkg_identifier("com.docker.pkg"));
        assert!(!SafetyGuard::is_valid_pkg_identifier("com.a; rm -rf /"));
    }
}
