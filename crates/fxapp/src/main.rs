mod app;
mod feature_state;
mod view_states;
mod guard_service;
mod hot_state;
mod icons;
mod jobs;
mod state;
mod theme;
mod views;
mod warmth;
mod worker;
#[cfg(test)]
mod ui_smoke_tests;

use cpui::{Options};

fn main() -> Result<(), cpui::Error> {
    let args: Vec<String> = std::env::args().collect();
    let mut page = 20usize;
    let mut select_query: Option<String> = None;
    let mut git_init_path: Option<String> = None;
    let mut restore_state: Option<std::path::PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--page" if i + 1 < args.len() => {
                page = match args[i + 1].as_str() {
                    "home" | "dashboard" => 20,
                    "scan" | "scan-hub" => 19,
                    "apps" => 0,
                    "updates" => 1,
                    "dev" => 2,
                    "docker" => 3,
                    "procs" => 4,
                    "orphans" => 5,
                    "history" | "vault" => 6,
                    "settings" => 7,
                    "ports" => 8,
                    "upload" => 14,
                    "market" | "brew-market" => 15,
                    "zombie" | "idle" => 16,
                    "dep-slim" | "slim" => 18,
                    "dedup" | "dup" => 17,
                    "git" => 9,
                    "agents" => 10,
                    "launch" => 11,
                    "privacy" => 12,
                    "social" => 13,
                    n => n.parse::<usize>().unwrap_or(20).min(20),
                };
                i += 1;
            }
            "--restore-state" if i + 1 < args.len() => {
                restore_state = Some(std::path::PathBuf::from(&args[i + 1]));
                i += 1;
            }
            "--git-path" if i + 1 < args.len() => {
                git_init_path = Some(args[i + 1].clone());
                i += 1;
            }
            "--select" if i + 1 < args.len() => {
                select_query = Some(args[i + 1].clone());
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    let cfg = fxcore::config::load_config();
    let fonts = theme::build_fontset(&cfg);
    let (light, dark) = theme::build_theme_pair(&cfg);
    let appearance = match cfg.theme_mode {
        1 => cpui::Appearance::Light,
        2 => cpui::Appearance::Dark,
        _ => cpui::Appearance::System,
    };

    let options = Options::new("澄净 — Mac 深度清理工具")
        .size(1380, 880)
        .min_size(1080, 700)
        .centered()
        .locale(cpui::Locale::zh_cn())
        .appearance(appearance)
        .themes(light, dark)
        .fonts(fonts);

    let mut app = state::FxClearApp::new_with_args(page, select_query);
    if let Some(rs) = &restore_state {
        app.apply_hot_restore(rs);
    }
    if let Some(gp) = git_init_path {
        app.git.path_input = gp.clone();
        app.page = 9;
        app.git.pending_auto_scan = Some(gp);
    }
    cpui::run(options, app)
}
