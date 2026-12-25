use cpui::{Style, Ui};
use fxcore::brew_market::{BrewItem, BrewKind};

use crate::state::FxClearApp;

/// 分类筛选 (标签名, category key 列表；空数组表示全部)
const CATEGORIES: &[(&str, &[&str])] = &[
    ("全部", &[]),
    ("浏览器", &["browsers"]),
    ("编程编辑", &["editors", "editors_f"]),
    ("社交通讯", &["social"]),
    ("效率工具", &["efficiency"]),
    ("影音截图", &["media"]),
    ("开发桌面", &["dev_desktop"]),
    ("Git 工具", &["git_tools"]),
    ("搜索终端", &["search_shell", "system_term"]),
    ("语言环境", &["languages"]),
    ("运维媒体", &["devops_media"]),
];

pub fn filter_market_items(
    source: &[BrewItem],
    kind_filter: Option<BrewKind>,
    category_label: &str,
    only_uninstalled: bool,
    local_query: &str,
) -> Vec<BrewItem> {
    let cats: &[&str] = CATEGORIES.iter().find(|(n, _)| *n == category_label).map(|(_, c)| *c).unwrap_or(&[]);
    let q = local_query.trim().to_lowercase();
    source.iter().filter(|it| {
        if let Some(k) = kind_filter {
            if it.kind != k { return false; }
        }
        if !cats.is_empty() {
            if !cats.contains(&it.category.as_str()) { return false; }
        }
        if only_uninstalled && it.is_installed { return false; }
        if !q.is_empty() {
            let hay = format!("{} {} {} {}", it.title, it.token, it.desc, it.category).to_lowercase();
            if !hay.contains(&q) { return false; }
        }
        true
    }).cloned().collect()
}

pub fn render_brew_market_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.brew.market_loaded && !app.brew.market_loading {
        app.start_brew_market_load();
    }

    let brew_exe = fxcore::brew_market::find_brew_executable();
    let mut do_search = false;
    let mut refresh_badges = false;
    let mut cancel_action = false;
    let mut action_log_toggle = false;
    let mut pending_install: Option<(BrewKind, String, String)> = None;
    let mut pending_uninstall: Option<(BrewKind, String, String)> = None;
    let mut cat_idx: usize = CATEGORIES.iter().position(|(n, _)| n == &app.brew.category_filter.as_str()).unwrap_or(0);

    ui.column().w_fill().fill().px(20).py(8).gap(10).children(|ui| {
        // 子模块状态条（标题统一由上层「应用管理」提供）
        ui.row().w_fill().justify_end().gap(8).items_center().children(|ui| {
            match &brew_exe {
                Some(_) => { ui.badge("Homebrew 已就绪").success(); }
                None => { ui.badge("未安装 Homebrew").danger(); }
            }
            if ui.button("刷新状态").small().outline().disabled(app.brew.action_running).clicked() {
                refresh_badges = true;
            }
        });

        // 全市场搜索（与应用更新/应用卸载完全分离）
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.brew.search_query).placeholder("在 Brew 全市场搜索（如 chrome、ffmpeg、python），或在精选页输入关键字即时筛选…").icon(cpui::IconName::Search).w_fill();
            let can_search = !app.brew.search_loading && !app.brew.search_query.trim().is_empty() && brew_exe.is_some();
            if ui.button("全市场搜索").small().primary().icon(cpui::IconName::Search).disabled(!can_search).clicked() {
                do_search = true;
            }
            if ui.button("清空搜索").small().ghost().clicked() {
                app.brew.search_query.clear();
                app.brew.tab_idx = 0;
            }
        });

        // 类型 Tab + 已安装过滤
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.tabs(&mut app.brew.tab_idx, &[(0usize, "全部精选"), (1, "图形应用"), (2, "命令行工具"), (3, "搜索结果")]);
            if app.brew.tab_idx != 3 {
                ui.checkbox(&mut app.brew.only_uninstalled, "只显示未安装");
            }
            ui.spacer();
            if app.brew.tab_idx == 3 {
                let tip = if app.brew.last_searched_query.is_empty() { "输入关键词后点「全市场搜索」".into() } else { format!("「{}」· 找到 {} 项", app.brew.last_searched_query, app.brew.search_results.len()) };
                ui.text(tip).text_sm().muted();
            } else {
                ui.text(format!("精选 {} 款 · 已装 {} 款", app.brew.market_items.len(), app.brew.market_items.iter().filter(|i| i.is_installed).count())).text_sm().muted();
            }
        });

        // 分类标签（两行 tabs 自适应显示）
        if app.brew.tab_idx != 3 {
            ui.row().w_fill().items_center().children(|ui| {
                let row1: Vec<(usize, &str)> = (0..6).map(|i| (i, CATEGORIES[i].0)).collect();
                ui.tabs(&mut cat_idx, &row1);
            });
            ui.row().w_fill().items_center().children(|ui| {
                let row2: Vec<(usize, &str)> = (6..CATEGORIES.len()).map(|i| (i, CATEGORIES[i].0)).collect();
                let mut sub_idx = if cat_idx >= 6 { cat_idx } else { usize::MAX };
                ui.tabs(&mut sub_idx, &row2);
                if sub_idx != usize::MAX {
                    cat_idx = sub_idx;
                } else if cat_idx >= 6 && cat_idx < CATEGORIES.len() {
                    // 保持当前第二排选中
                }
            });
            // 同步第二排高亮状态（若选中了第二排项）
            app.brew.category_filter = if cat_idx < CATEGORIES.len() && cat_idx != usize::MAX { CATEGORIES[cat_idx].0.to_string() } else { String::new() };
        }

        // 安装/卸载实时进度横幅
        if app.brew.action_running {
            ui.row().w_fill().bg_muted().rounded_md().px(12).py(8).gap(8).items_center().children(|ui| {
                ui.spinner();
                ui.text(&app.brew.action_label).font_semibold().text_sm().w_fill().truncate();
                if ui.button("取消任务").small().outline().danger().clicked() {
                    cancel_action = true;
                }
            });
        }

        if app.brew.search_loading && app.brew.tab_idx == 3 {
            ui.row().w_fill().bg_muted().rounded_md().px(12).py(8).gap(8).items_center().children(|ui| {
                ui.spinner();
                ui.text(format!("正在从 Homebrew 全市场检索「{}」…", app.brew.search_query)).text_sm().muted();
            });
        }

        let (source, kind_filter): (Vec<BrewItem>, Option<BrewKind>) = match app.brew.tab_idx {
            1 => (app.brew.market_items.clone(), Some(BrewKind::Cask)),
            2 => (app.brew.market_items.clone(), Some(BrewKind::Formula)),
            3 => (app.brew.search_results.clone(), None),
            _ => (app.brew.market_items.clone(), None),
        };
        let local_q = if app.brew.tab_idx != 3 { app.brew.search_query.as_str() } else { "" };
        let items = filter_market_items(&source, kind_filter, &app.brew.category_filter, app.brew.only_uninstalled, local_q);

        if items.is_empty() {
            ui.column().w_fill().bg_muted().rounded_md().p(20).gap(8).items_center().children(|ui| {
                if app.brew.tab_idx == 3 && !app.brew.search_loading {
                    ui.text(if app.brew.last_searched_query.is_empty() { "还没有搜索过 Brew 全市场——在上方输入软件名或命令名后点击「全市场搜索」" } else { "没有找到匹配的软件，换个关键词试试（官方源以英文名为准）" }).font_semibold().text_sm();
                } else if app.brew.market_loading {
                    ui.text("正在整理精选软件目录…").font_semibold().text_sm();
                } else {
                    ui.text("当前筛选条件下没有软件，可切回「全部」或在上方进行全市场搜索。").font_semibold().text_sm();
                }
            });
        }

        // 双列卡片网格
        let action_running = app.brew.action_running;
        let brew_missing = brew_exe.is_none();
        ui.column().w_fill().h_fill().children(|ui| {
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    let mut idx = 0;
                    while idx < items.len() {
                        let pair_len = (items.len() - idx).min(2);
                        ui.row().w_fill().gap(10).items_start().children(|ui| {
                            for k in 0..2 {
                                ui.column().w_fill().children(|ui| {
                                    if k < pair_len {
                                        let it = &items[idx + k];
                                        if let Some(act) = draw_market_card(app, ui, it, action_running || brew_missing || it.disabled) {
                                            match act {
                                                MarketAction::Install(kd, tok, title) => pending_install = Some((kd, tok, title)),
                                                MarketAction::Uninstall(kd, tok, title) => pending_uninstall = Some((kd, tok, title)),
                                            }
                                        }
                                    }
                                });
                            }
                        });
                        idx += 2;
                    }
                });
            });
        });

        // 底部实时安装/卸载日志面板
        if !app.brew.action_logs.is_empty() || app.brew.action_running {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text(format!("命令输出（{} 行）", app.brew.action_logs.len())).text_sm().font_semibold();
                    if ui.button(if app.brew.log_expanded { "收起日志" } else { "展开日志" }).small().ghost().clicked() {
                        action_log_toggle = true;
                    }
                });
                if app.brew.log_expanded {
                    let logs: Vec<String> = app.brew.action_logs.iter().rev().take(80).rev().cloned().collect();
                    let log_bg = ui.theme().muted;
                    let log_border = ui.theme().border;
                    ui.container(Style::column().w_fill().h(140.0).bg(log_bg).border(1, log_border).rounded(4.0).p(8)).children(|ui| {
                        ui.scroll().w_fill().h_fill().children(|ui| {
                            for l in &logs { ui.text(l).text_sm().mono().w_fill(); }
                        });
                    });
                }
            });
        }
    });

    // 根级卸载二次确认弹窗
    if let Some((kind, tok, title)) = app.brew.pending_uninstall.clone() {
        if !ui.is_dialog_open("fxclear_brew_uninstall_confirm") {
            ui.open_dialog("fxclear_brew_uninstall_confirm");
        }
        if ui.alert_dialog("fxclear_brew_uninstall_confirm", format!("确认卸载 {}（{}）？", title, tok))
            .description(match kind {
                BrewKind::Cask => "将执行 brew uninstall --cask，移除该图形应用。其个人配置与数据通常保留，不影响以后重装。确认继续？",
                BrewKind::Formula => "将执行 brew uninstall，移除该命令行工具。请确认当前没有后台服务正在依赖它。确认继续？",
            })
            .cancel("取消")
            .confirm("确认卸载")
            .danger()
            .confirmed()
        {
            app.brew.pending_uninstall = None;
            app.start_brew_action("uninstall", kind, &tok, &title);
        }
        if ui.dialog_dismissed("fxclear_brew_uninstall_confirm") {
            app.brew.pending_uninstall = None;
        }
    }

    if do_search {
        let q = app.brew.search_query.clone();
        app.brew.tab_idx = 3;
        app.start_brew_search(&q);
    }
    if refresh_badges {
        app.refresh_brew_installed_badges();
        app.toasts.push(("已刷新本机安装状态".into(), 0));
    }
    if cancel_action {
        app.cancel_brew_action();
        app.toasts.push(("正在取消，将终止整个安装进程组…".into(), 1));
    }
    if action_log_toggle {
        app.brew.log_expanded = !app.brew.log_expanded;
    }
    if let Some((kind, tok, title)) = pending_install {
        app.start_brew_action("install", kind, &tok, &title);
    }
    if let Some((kind, tok, title)) = pending_uninstall {
        app.brew.pending_uninstall = Some((kind, tok, title));
    }
}

enum MarketAction {
    Install(BrewKind, String, String),
    Uninstall(BrewKind, String, String),
}

fn draw_market_card(app: &mut FxClearApp, ui: &mut Ui<'_>, it: &BrewItem, buttons_disabled: bool) -> Option<MarketAction> {
    let surface = ui.theme().surface;
    let border = ui.theme().border;

    // 查找本地已安装对应 App 的真实路径（优先 app.apps 已加载列表，其次 /Applications 目录匹配）
    let local_app_path: Option<String> = find_local_app_path(app, it);
    let real_bmp: Option<cpui::Bitmap> = local_app_path.as_deref().and_then(|p| app.icons.get(p));

    let mut action: Option<MarketAction> = None;
    ui.container(
        Style::column().w_fill().h(160.0).bg(surface).border(1, border).rounded(8.0).p(14)
    ).children(|ui| {
        ui.column().w_fill().h_fill().justify_between().gap(6).children(|ui| {
            ui.row().w_fill().gap(12).items_center().children(|ui| {
                if let Some(bmp) = &real_bmp {
                    ui.image(bmp).size(40, 40);
                } else {
                    crate::views::modern_ui::draw_brand_badge(ui, &it.token, &it.title, 40.0);
                }
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(&it.title).font_bold().text_size(15).truncate().w_fill();
                    ui.text(&it.token).text_sm().mono().muted().truncate().w_fill();
                });
                match it.kind {
                    BrewKind::Cask => { ui.badge("图形应用").primary(); }
                    BrewKind::Formula => { ui.badge("命令行"); }
                }
            });

            ui.text(&it.desc).text_sm().muted().line_clamp(2).w_fill();

            ui.row().w_fill().justify_between().items_center().children(|ui| {
                if !it.version.is_empty() {
                    ui.text(format!("v{}", it.version)).text_sm().mono().muted().truncate();
                } else {
                    ui.text("Homebrew 源").text_sm().muted();
                }
                ui.row().gap(6).items_center().children(|ui| {
                    if it.disabled {
                        ui.badge("官方已停用");
                    } else if it.is_installed {
                        ui.badge("已安装").success();
                        if ui.button("卸载").small().ghost().disabled(buttons_disabled).clicked() {
                            action = Some(MarketAction::Uninstall(it.kind, it.token.clone(), it.title.clone()));
                        }
                    } else if ui.button("安装").small().primary().icon(cpui::IconName::Download).disabled(buttons_disabled).clicked() {
                        action = Some(MarketAction::Install(it.kind, it.token.clone(), it.title.clone()));
                    }
                });
            });
        });
    });
    action
}


/// 为 Brew 项匹配本机已安装的真实 .app 路径（用于显示原生彩色 App 图标）
fn find_local_app_path(app: &mut FxClearApp, it: &BrewItem) -> Option<String> {
    // 只做 Cask 或明确对应 GUI App 的匹配；纯命令行 formula 不强行找 .app
    let norm = |s: &str| -> String { s.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(|c| c.to_lowercase()).collect() };
    let token_norm = norm(&it.token);
    let title_norm = norm(&it.title);
    if token_norm.is_empty() { return None; }

    // 常见 token 别名（官方改名/缩写）到本地 App 关键词映射
    let alias_keywords: &[&str] = match it.token.as_str() {
        "visual-studio-code" => &["visualstudiocode", "vscode"],
        "sublime-text" => &["sublimetext"],
        "google-chrome" => &["googlechrome"],
        "microsoft-edge" => &["microsoftedge"],
        "firefox" => &["firefox"],
        "brave-browser" => &["bravebrowser", "brave"],
        "zed" => &["zed"],
        "trae" => &["trae"],
        _ => &[],
    };

    // 先查 app.apps（应用管理已加载的全量列表）
    let mut hit: Option<String> = None;
    for a in &app.apps {
        if !a.path.ends_with(".app") { continue; }
        let an = norm(&a.name);
        let bn = norm(&a.bundle_id);
        let matched = alias_keywords.iter().any(|k| an == *k || bn.contains(*k))
            || an == token_norm || an == title_norm
            || (token_norm.len() >= 5 && an.contains(&token_norm));
        if matched { hit = Some(a.path.clone()); break; }
    }
    if hit.is_some() { return hit; }

    // 再直接扫 /Applications 下 .app 目录名（速度极快 <1ms）
    if let Ok(rd) = std::fs::read_dir("/Applications") {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.ends_with(".app") { continue; }
            let stem = name.trim_end_matches(".app");
            let sn = norm(stem);
            let matched = alias_keywords.iter().any(|k| sn == *k)
                || sn == token_norm || sn == title_norm
                || (token_norm.len() >= 5 && sn.contains(&token_norm));
            if matched {
                return Some(e.path().to_string_lossy().into_owned());
            }
        }
    }
    None
}
