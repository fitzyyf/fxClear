use crate::models::AppTarget;
use crate::safety::normalize;

#[derive(Debug, Clone)]
pub struct SpecialRule {
    pub id: &'static str,
    pub include_keywords: Vec<String>,
    pub exclude_keywords: Vec<String>,
    pub include_force_paths: Vec<String>,
    pub exclude_force_paths: Vec<String>,
    pub extra_tokens: Vec<String>,
}

impl SpecialRule {
    fn new(
        id: &'static str,
        include_keywords: &[&str],
        exclude_keywords: &[&str],
        include_force_paths: &[&str],
        exclude_force_paths: &[&str],
        extra_tokens: &[&str],
    ) -> Self {
        Self {
            id,
            include_keywords: include_keywords.iter().map(|s| normalize(s)).filter(|s| !s.is_empty()).collect(),
            exclude_keywords: exclude_keywords.iter().map(|s| normalize(s)).filter(|s| !s.is_empty()).collect(),
            include_force_paths: include_force_paths.iter().map(|s| s.to_string()).collect(),
            exclude_force_paths: exclude_force_paths.iter().map(|s| s.to_string()).collect(),
            extra_tokens: extra_tokens.iter().map(|s| s.to_string()).collect(),
        }
    }
}

pub fn all_rules() -> Vec<SpecialRule> {
    vec![
        SpecialRule::new(
            "com.apple.dt.xcode",
            &["com.apple.dt", "xcode"],
            &["xcodesapp", "xcodecleaner", "xcodesorg", "availablexcodes", "xcodes.json"],
            &["~/Library/Caches/com.apple.dt.Xcode", "~/Library/Preferences/com.apple.dt.Xcode.plist"],
            &[],
            &[],
        ),
        SpecialRule::new(
            "com.microsoft.vscode",
            &[],
            &["vscodeinsiders", "code - insiders"],
            &[
                "~/Library/Application Support/Code",
                "~/.vscode",
                "~/Library/Saved Application State/com.microsoft.VSCode.savedState",
                "~/Library/Caches/com.microsoft.VSCode",
                "~/Library/Caches/com.microsoft.VSCode.ShipIt",
            ],
            &[],
            &["vscode"],
        ),
        SpecialRule::new(
            "com.microsoft.vscodeinsiders",
            &["vscodeinsiders", "code - insiders"],
            &[],
            &["~/Library/Application Support/Code - Insiders", "~/.vscode-insiders"],
            &[],
            &["vscodeinsiders"],
        ),
        SpecialRule::new(
            "com.microsoft.edgemac",
            &[],
            &["vscode", "rdc", "appcenter", "office", "oneauth", "teams"],
            &[],
            &[],
            &[],
        ),
        SpecialRule::new("com.microsoft.teams", &[], &["office", "vscode"], &[], &[], &[]),
        SpecialRule::new("org.mozilla.firefox", &["firefox"], &["thunderbird"], &[], &[], &[]),
        SpecialRule::new("org.mozilla.thunderbird", &["thunderbird"], &["firefox"], &[], &[], &[]),
        SpecialRule::new(
            "com.google.chrome",
            &["chrome"],
            &["chromefeaturestate", "monochrome", "chromium", "chromeos"],
            &[],
            &[],
            &[],
        ),
        SpecialRule::new("com.brave.browser", &["brave"], &["chromium"], &[], &[], &[]),
        SpecialRule::new("company.thebrowser.browser", &["arc"], &["archive", "research"], &[], &[], &[]),
        SpecialRule::new("us.zoom.xos", &["zoom"], &[], &[], &[], &[]),
        SpecialRule::new("com.jetbrains.", &["jcef"], &[], &[], &[], &[]),
        SpecialRule::new("com.logi.optionsplus", &["logioptionsplus", "logiplugin"], &["login", "logic"], &[], &[], &[]),
        SpecialRule::new("com.electron.sdm", &["strongdm"], &[], &[], &[], &[]),
        SpecialRule::new("com.github.githubclient", &["githubdesktop"], &[], &["~/.github-desktop"], &[], &["githubdesktop"]),
    ]
}

pub fn rules_for(target: &AppTarget) -> Vec<SpecialRule> {
    let bid = target.bundle_id.to_lowercase();
    all_rules().into_iter().filter(|r| bid.contains(r.id)).collect()
}

pub fn extra_tokens_for(target: &AppTarget) -> Vec<String> {
    let bid = target.bundle_id.to_lowercase();
    let name = target.name.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    let pairs: [(&str, &[&str]); 14] = [
        ("intellij", &["intellijidea"]),
        ("pycharm", &["pycharm"]),
        ("webstorm", &["webstorm"]),
        ("goland", &["goland"]),
        ("clion", &["clion"]),
        ("phpstorm", &["phpstorm"]),
        ("rubymine", &["rubymine"]),
        ("rider", &["rider"]),
        ("datagrip", &["datagrip"]),
        ("appcode", &["appcode"]),
        ("dataspell", &["dataspell"]),
        ("rustrover", &["rustrover"]),
        ("toolbox", &[]),
        ("androidstudio", &["androidstudio"]),
    ];
    for (key, toks) in pairs {
        let name_hit = if key == "androidstudio" { name.contains("android studio") } else { name.contains(key) };
        if bid.contains(key) || name_hit {
            for t in toks {
                out.push((*t).to_string());
            }
        }
    }
    if bid.contains("com.docker.docker") || name == "docker" {
        out.push("docker".to_string());
    }
    for r in rules_for(target) {
        out.extend(r.extra_tokens);
    }
    out.sort();
    out.dedup();
    out
}
