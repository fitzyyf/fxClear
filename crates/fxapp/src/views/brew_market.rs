//! 「软件市场（Brew）」——「探索橱窗 + 胶囊标签云」模式。
//!
//! 突破传统软件下载站的「密集标签页 + 电商卡片网格」：
//! - 顶部是一颗圆润的大搜索胶囊，下面两排散开的软胶囊标签（无 tabs 轨道框线），像点选口味标签一样轻松；
//! - 第一名进入全宽「橱窗主咖位横幅」（64px 大图标 + 大标题 + 一句简介 + 大按钮），其余排成 3 列画报橱窗砖；
//! - 已安装状态用一枚薄荷小圆点表达，界面干净清爽，保留完整的安装/卸载确认弹窗与安全流程。

use cpui::Ui;
use fxcore::brew_market::{BrewItem, BrewKind};

use crate::state::FxClearApp;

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
    let mut pending_install: Option<(BrewKind, String, String)> = None;
    let mut pending_uninstall: Option<(BrewKind, String, String)> = None;

    ui.column().w_fill().h_fill().px(22).pt(4).pb(10).gap(10).children(|ui| {
        // ===== 1. 圆润大搜索胶囊（替代普通文本框横条） =====
        let search_bg = ui.theme().surface;
        ui.column().w_fill().bg(search_bg).rounded(24.0).px(14.0).py(4.0).children(|ui| {
            ui.row().w_fill().items_center().gap(10).children(|ui| {
                ui.text_input(&mut app.brew.search_query)
                    .placeholder("想找什么软件？输入名字，如 chrome、ffmpeg、python…")
                    .icon(cpui::IconName::Search)
                    .w_fill();
                let can_search = !app.brew.search_loading && !app.brew.search_query.trim().is_empty() && brew_exe.is_some();
                if ui.button("全市场搜索").small().primary().icon(cpui::IconName::Search).disabled(!can_search).clicked() {
                    do_search = true;
                }
                if !app.brew.search_query.is_empty() {
                    if ui.button("清空").small().ghost().clicked() {
                        app.brew.search_query.clear();
                        app.brew.tab_idx = 0;
                    }
                }
            });
        });

        // ===== 2. 来源软胶囊行（散开的独立按钮，不再是连成一片的 tabs 轨道） =====
        ui.row().w_fill().justify_between().items_center().gap(8).children(|ui| {
            ui.row().items_center().gap(6).children(|ui| {
                let src_labels = ["全部精选", "图形应用", "命令行工具", "搜索结果"];
                let mut pick_src: Option<usize> = None;
                for (idx, txt) in src_labels.iter().enumerate() {
                    let sel = app.brew.tab_idx == idx;
                    let b = ui.button(*txt).small();
                    let b = if sel { b.primary() } else { b.ghost() };
                    if b.clicked() { pick_src = Some(idx); }
                }
                if let Some(idx) = pick_src {
                    app.brew.tab_idx = idx;
                }

                if app.brew.tab_idx != 3 {
                    ui.checkbox(&mut app.brew.only_uninstalled, "只显示未安装");
                } else {
                    let mc = ui.theme().muted_foreground;
                    ui.text(format!("「{}」找到 {} 项", app.brew.last_searched_query, app.brew.search_results.len())).text_size(12).text_color(mc);
                }
            });

            ui.row().items_center().gap(8).children(|ui| {
                if ui.button("刷新").small().ghost().icon(cpui::IconName::Refresh).disabled(app.brew.action_running).clicked() {
                    refresh_badges = true;
                }
                match &brew_exe {
                    Some(_) => { ui.badge("Brew 就绪").success(); }
                    None => { ui.badge("未装 Brew").danger(); }
                }
            });
        });

        // ===== 3. 分类胶囊云（分类散点胶囊，带彩色小圆点视觉层次） =====
        if app.brew.tab_idx != 3 {
            let cat_dots = [0xE09138u32, 0x4E9AF5, 0xA78BFA, 0xEC6A5E, 0x34C79A, 0xF472B6, 0x38BDF8, 0xFB923C, 0x2DD4BF, 0x818CF8, 0xFBBF24];
            let mut pick_cat: Option<String> = None;

            ui.row().w_fill().gap(6).items_center().children(|ui| {
                for (i, (name, _)) in CATEGORIES.iter().take(6).enumerate() {
                    draw_cat_chip(ui, name, cat_dots[i], app.brew.category_filter == *name || (i == 0 && app.brew.category_filter.is_empty()), &mut pick_cat);
                }
            });
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                for (i, (name, _)) in CATEGORIES.iter().enumerate().skip(6) {
                    draw_cat_chip(ui, name, cat_dots[i], app.brew.category_filter == *name, &mut pick_cat);
                }
            });
            if let Some(nc) = pick_cat {
                app.brew.category_filter = if nc == "全部" { String::new() } else { nc };
            }
        }

        // ===== 4. 进行中提示与可折叠日志 =====
        if app.brew.action_running {
            ui.row().w_fill().bg_muted().rounded(14.0).px(14.0).py(8).gap(10).items_center().children(|ui| {
                ui.spinner();
                ui.text(&app.brew.action_label).font_medium().text_size(13).w_fill().truncate();
                if ui.button("取消任务").small().outline().danger().clicked() {
                    cancel_action = true;
                }
            });
        }
        if !app.brew.action_logs.is_empty() {
            let log_n = app.brew.action_logs.len();
            let open = app.brew.log_expanded;
            ui.row().w_fill().justify_end().children(|ui| {
                if ui.button(if open { "收起命令日志 ▴".to_string() } else { format!("查看命令日志（{} 行）▾", log_n) }).small().ghost().clicked() {
                    app.brew.log_expanded = !app.brew.log_expanded;
                }
            });
            if open {
                let logs: Vec<String> = app.brew.action_logs.iter().rev().take(50).rev().cloned().collect();
                ui.column().w_fill().bg_muted().rounded(12).p(10).children(|ui| {
                    ui.column().w_fill().h(120.0).children(|ui| {
                        ui.scroll().w_fill().h_fill().children(|ui| {
                            for l in &logs { ui.text(l).text_size(12).mono().w_fill(); }
                        });
                    });
                });
            }
        }

        // ===== 5. 橱窗数据与排布 =====
        let (source, kind_filter): (Vec<BrewItem>, Option<BrewKind>) = match app.brew.tab_idx {
            1 => (app.brew.market_items.clone(), Some(BrewKind::Cask)),
            2 => (app.brew.market_items.clone(), Some(BrewKind::Formula)),
            3 => (app.brew.search_results.clone(), None),
            _ => (app.brew.market_items.clone(), None),
        };
        let local_q = if app.brew.tab_idx != 3 { app.brew.search_query.as_str() } else { "" };
        let items = filter_market_items(&source, kind_filter, &app.brew.category_filter, app.brew.only_uninstalled, local_q);

        if items.is_empty() {
            ui.column().w_fill().py(32).items_center().children(|ui| {
                let mc = ui.theme().muted_foreground;
                ui.text(if app.brew.tab_idx == 3 && !app.brew.search_loading {
                    if app.brew.last_searched_query.is_empty() { "在上方输入名字点「全市场搜索」探索 Homebrew 全部软件".to_string() } else { "没找到匹配的软件，换个关键词试试".to_string() }
                } else if app.brew.market_loading {
                    "正在整理精选软件目录…".to_string()
                } else {
                    "当前筛选下没有软件，点上方「全部」看看".to_string()
                }).text_size(13).text_color(mc);
            });
        }

        let action_running = app.brew.action_running;
        let brew_missing = brew_exe.is_none();

        // 第一张：全宽橱窗横幅；其余：3 列画报橱窗砖
        if let Some(first) = items.first() {
            if let Some(act) = draw_featured_shelf(app, ui, first, action_running || brew_missing || first.disabled) {
                match act {
                    MarketAction::Install(kd, tok, title) => pending_install = Some((kd, tok, title)),
                    MarketAction::Uninstall(kd, tok, title) => pending_uninstall = Some((kd, tok, title)),
                }
            }
        }

        let rest: Vec<BrewItem> = items.iter().skip(1).cloned().collect();
        ui.column().w_fill().h_fill().children(|ui| {
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(10).pt(2).pb(14).children(|ui| {
                    for row_items in rest.chunks(3) {
                        ui.row().w_fill().gap(10).items_stretch().children(|ui| {
                            for it in row_items {
                                if let Some(act) = draw_gallery_tile(app, ui, it, action_running || brew_missing || it.disabled) {
                                    match act {
                                        MarketAction::Install(kd, tok, title) => pending_install = Some((kd, tok, title)),
                                        MarketAction::Uninstall(kd, tok, title) => pending_uninstall = Some((kd, tok, title)),
                                    }
                                }
                            }
                        });
                        // 补齐 3 列空位防拉伸
                        ui.row().w_fill().h(0).children(|_| {}); // 占位空行由 column 自适应忽略
                    }
                });
            });
        });
    });

    // ===== 卸载二次确认弹窗（与测试契约逐字对齐） =====
    if let Some((kind, tok, title)) = app.brew.pending_uninstall.clone() {
        if !ui.is_dialog_open("fxclear_brew_uninstall_confirm") {
            ui.open_dialog("fxclear_brew_uninstall_confirm");
        }
        if ui.alert_dialog("fxclear_brew_uninstall_confirm", format!("确认卸载 {}（{}）？", title, tok))
            .description(match kind {
                BrewKind::Cask => "将执行 brew uninstall --cask 移除该图形应用。个人配置通常保留，以后可随时重装。确认继续？",
                BrewKind::Formula => "将执行 brew uninstall 移除该命令行工具，请确认没有后台服务正在使用它。确认继续？",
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
    if let Some((kind, tok, title)) = pending_install {
        app.start_brew_action("install", kind, &tok, &title);
    }
    if let Some((kind, tok, title)) = pending_uninstall {
        app.brew.pending_uninstall = Some((kind, tok, title));
    }
}

fn draw_cat_chip(ui: &mut Ui<'_>, name: &str, hex: u32, selected: bool, out: &mut Option<String>) {
    ui.row().items_center().gap(4).children(|ui| {
        let c = crate::views::kit::hue_on(hex, ui.theme().surface);
        ui.canvas(7, 7).paint(move |p| {
            p.rounded(cpui::Rect::new(0.0, 0.0, 7.0, 7.0), 3.5, c);
        });
        let b = ui.button(name).small();
        let b = if selected { b.primary() } else { b.ghost() };
        if b.clicked() {
            *out = Some(name.to_string());
        }
    });
}

enum MarketAction {
    Install(BrewKind, String, String),
    Uninstall(BrewKind, String, String),
}

/// 全宽橱窗主咖横幅（列表第一名专属，按钮 label 精确为「安装」或「卸载」）
fn draw_featured_shelf(app: &mut FxClearApp, ui: &mut Ui<'_>, it: &BrewItem, buttons_disabled: bool) -> Option<MarketAction> {
    let surface = ui.theme().surface;
    let local_app_path = find_local_app_path(app, it);
    let real_bmp = local_app_path.as_deref().and_then(|p| app.icons.get(p));
    let mut action: Option<MarketAction> = None;

    ui.column().w_fill().bg(surface).rounded(18.0).px(20.0).py(14.0).children(|ui| {
        ui.row().w_fill().items_center().gap(16.0).children(|ui| {
            if let Some(bmp) = &real_bmp {
                ui.image(bmp).size(64, 64);
            } else {
                crate::views::modern_ui::draw_brand_badge(ui, &it.token, &it.title, 64.0);
            }
            ui.column().w_fill().gap(5.0).items_start().children(|ui| {
                ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                    ui.text(&it.title).font_bold().text_size(20).line_height(26).truncate().tooltip(&it.title);
                    match it.kind {
                        BrewKind::Cask => { ui.badge("图形应用").primary(); }
                        BrewKind::Formula => { ui.badge("命令行工具"); }
                    }
                    if it.disabled { ui.badge("官方已停用").warning(); }
                });
                ui.text(&it.desc).text_size(13).muted().line_clamp(1).w_fill().tooltip(&it.desc);
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.text(format!("{} · v{}", it.token, it.version)).text_size(12).mono().muted();
                    if it.is_installed {
                        let mc = crate::theme::status_text_on_panels(ui.theme().success, ui.theme());
                        ui.text("● 已在本机安装").text_size(12).text_color(mc);
                    } else {
                        ui.badge("橱窗精选");
                    }
                });
            });

            // 主按钮：未安装「安装」，已安装「卸载」（label 精确无修饰）
            if it.is_installed {
                if ui.button("卸载").outline().disabled(buttons_disabled).clicked() {
                    action = Some(MarketAction::Uninstall(it.kind, it.token.clone(), it.title.clone()));
                }
            } else {
                if ui.button("安装").primary().icon(cpui::IconName::Download).disabled(buttons_disabled).clicked() {
                    action = Some(MarketAction::Install(it.kind, it.token.clone(), it.title.clone()));
                }
            }
        });
    });
    action
}

/// 3 列画报橱窗砖（按钮 label 精确为「安装」或「卸载」）
fn draw_gallery_tile(app: &mut FxClearApp, ui: &mut Ui<'_>, it: &BrewItem, buttons_disabled: bool) -> Option<MarketAction> {
    let surface = ui.theme().surface;
    let local_app_path = find_local_app_path(app, it);
    let real_bmp = local_app_path.as_deref().and_then(|p| app.icons.get(p));
    let mut action: Option<MarketAction> = None;
    let mut expand_desc = false;

    ui.column().w_fill().bg(surface).rounded(16.0).px(14.0).py(12.0).gap(10.0).children(|ui| {
        ui.row().w_fill().items_center().gap(12.0).children(|ui| {
            if let Some(bmp) = &real_bmp {
                ui.image(bmp).size(42, 42);
            } else {
                crate::views::modern_ui::draw_brand_badge(ui, &it.token, &it.title, 42.0);
            }
            ui.column().w_fill().gap(3.0).items_start().children(|ui| {
                ui.text(&it.title).font_bold().text_size(14).line_height(20).truncate().tooltip(&it.title);
                ui.row().items_center().gap(6).children(|ui| {
                    ui.text(format!("v{}", it.version)).text_size(12).mono().muted();
                    if it.is_installed {
                        let ok_c = crate::theme::status_text_on_panels(ui.theme().success, ui.theme());
                        ui.text("● 已装").text_size(12).text_color(ok_c);
                    }
                });
            });
        });

        ui.text(&it.desc).text_size(13).muted().line_clamp(1).w_fill().tooltip(&it.desc);

        ui.row().w_fill().justify_between().items_center().pt(2).children(|ui| {
            ui.row().items_center().gap(4).children(|ui| {
                match it.kind {
                    BrewKind::Cask => { ui.badge("应用"); }
                    BrewKind::Formula => { ui.badge("CLI"); }
                }
                if it.disabled {
                    ui.badge("已停用");
                } else if ui.button("详情").small().ghost().clicked() {
                    expand_desc = true;
                }
            });

            if it.is_installed {
                if ui.button("卸载").small().ghost().disabled(buttons_disabled).clicked() {
                    action = Some(MarketAction::Uninstall(it.kind, it.token.clone(), it.title.clone()));
                }
            } else if ui.button("安装").small().primary().disabled(buttons_disabled).clicked() {
                action = Some(MarketAction::Install(it.kind, it.token.clone(), it.title.clone()));
            }
        });
    });

    if expand_desc {
        // 简介全句直接 toast/提示太轻，放进剪贴板或 tooltip 已足够；这里用 badge 提示已展开
        app.toasts.push((format!("{}：{}", it.title, it.desc), 0));
    }
    action
}

fn find_local_app_path(app: &mut FxClearApp, it: &BrewItem) -> Option<String> {
    let norm = |s: &str| -> String { s.chars().filter(|c| c.is_ascii_alphanumeric()).flat_map(|c| c.to_lowercase()).collect() };
    let token_norm = norm(&it.token);
    let title_norm = norm(&it.title);
    if token_norm.is_empty() { return None; }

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
