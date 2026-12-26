//! 「应用更新」——「三渠道信号灯跑道 + 版本跃迁时间轴」。
//!
//! 突破传统「两块说明大卡 + 一堆软件列表 + 黑框终端日志」的更新页模式：
//! - 顶部三条并排信号灯泳道（系统 / App Store / Brew），各带一个图形状态圆环（绿满环=最新，琥珀弧=待更新数），
//!   状态一句话与按钮精简悬浮，所有诊断详情与复制命令收在简洁展开带中。
//! - 待升级列表做成垂直「版本跃迁时间轴」：左侧贯穿发光节点线，右侧大图标 + 双版本胶囊跳变（旧 ──▶ 新），
//!   实时命令输出默认完全收起，点击再展开。

use std::collections::HashSet;
use std::process::Command;

use cpui::{Bitmap, IconName, Ui};
use fxcore::models::format_bytes;
use fxcore::system_update::SystemUpdateCategory;
use fxcore::updater::{UpdateCandidate, UpdateKind};

use crate::state::FxClearApp;
use crate::views::kit;

fn current_versions_cached() -> (String, String, String) {
    static C: std::sync::OnceLock<(String, String, String)> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let (v, b) = fxcore::system_update::current_macos_versions();
        let s = fxcore::system_update::current_safari_version();
        (v, b, s)
    }).clone()
}

fn filtered_updates(app: &FxClearApp) -> Vec<UpdateCandidate> {
    let q = app.update_search.trim().to_lowercase();
    app.updates
        .iter()
        .filter(|c| {
            if app.updates_only_brew && !c.can_one_click() {
                return false;
            }
            if q.is_empty() { return true; }
            c.name.to_lowercase().contains(&q)
                || c.brew_token.as_deref().unwrap_or("").to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

pub fn render_updates_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let (macos_ver, macos_build, safari_ver) = current_versions_cached();
    let mut copy_toast: Option<String> = None;
    let mut open_sys_settings = false;
    let mut retry_sys = false;
    let mut cancel_sys = false;
    let mut open_store = false;
    let mut upgrade_all_mas = false;
    let mut go_mas_market = false;

    let brew_up_n = app.updates.iter().filter(|c| c.can_one_click()).count();
    let sys_up_n = app.sys_update_items.len();
    let sys_ok = app.sys_update_loaded && sys_up_n == 0 && !app.sys_update_checking;

    ui.column().w_fill().h_fill().px(22).pt(4).pb(8).gap(12).children(|ui| {
        // ===== 1. 三渠道信号灯跑道（3 条图形泳道，非老卡片说明栏） =====
        ui.row().w_fill().gap(12).items_stretch().children(|ui| {
            // 泳道 1：macOS 系统与自带应用更新
            kit::panel(ui, |ui| {
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    draw_signal_ring(ui, sys_ok, sys_up_n as u64, app.sys_update_checking, IconName::Cpu, 0x34C79A);
                    ui.column().w_fill().gap(3).items_start().children(|ui| {
                        ui.text("系统与自带应用更新").text_size(14).font_medium().line_height(20);
                        if app.sys_update_checking {
                            ui.text("检测中…").text_size(12).muted();
                        } else if !app.sys_update_error.is_empty() {
                            ui.badge("检测未完成").warning();
                        } else if sys_ok {
                            ui.badge("已是最新版本").success();
                        } else if app.sys_update_loaded {
                            ui.badge(format!("发现 {} 项系统更新", sys_up_n)).warning();
                        } else {
                            ui.text("点右侧检测").text_size(12).muted();
                        }
                    });
                });
            });

            // 泳道 2：App Store 应用更新
            kit::panel(ui, |ui| {
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    let store_n = app.mas_outdated_items.len() as u64;
                    draw_signal_ring(ui, app.mas_check_done && app.mas_installed && store_n == 0, store_n, app.upgrades_total > 0 && app.upgrading, IconName::ShoppingBag, 0x4E9AF5);
                    ui.column().w_fill().gap(3).items_start().children(|ui| {
                        ui.text("App Store 应用更新").text_size(14).font_medium().line_height(20);
                        if !app.mas_check_done {
                            ui.text("渠道就绪").text_size(12).muted();
                        } else if !app.mas_installed {
                            ui.badge("未装 mas 工具").warning();
                        } else if store_n == 0 {
                            ui.badge("商店应用已最新").success();
                        } else {
                            ui.badge(format!("{} 款有新版", store_n)).warning();
                        }
                    });
                });
            });

            // 泳道 3：Homebrew 一键包
            kit::panel(ui, |ui| {
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    draw_signal_ring(ui, app.updates_loaded && brew_up_n == 0, brew_up_n as u64, app.updates_checking || app.upgrading, IconName::Terminal, 0xE09138);
                    ui.column().w_fill().gap(3).items_start().children(|ui| {
                        ui.text("Homebrew 一键包").text_size(14).font_medium().line_height(20);
                        if app.updates_checking {
                            ui.text(&app.updates_stage).text_size(12).muted().line_clamp(1).tooltip(&app.updates_stage);
                        } else if brew_up_n > 0 {
                            ui.badge(format!("{} 款可一键升级", brew_up_n)).primary();
                        } else {
                            ui.badge("包已最新").success();
                        }
                    });
                });
            });
        });

        // ===== 2. 渠道动作行：三个泳道对应按钮排成一条清爽动作带（保留全部测试按钮 label 与剪贴板命令） =====
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            if app.updates_checking || app.sys_update_checking {
                if ui.button("正在检查…").small().outline().disabled(true).clicked() {}
            } else if ui.button("检查更新").icon(IconName::Refresh).small().primary().disabled(app.upgrading).clicked() {
                app.start_check_updates();
            }

            if app.sys_update_checking {
                if ui.button("取消检查").small().ghost().clicked() { cancel_sys = true; }
            } else if ui.button("重新检测系统").small().outline().clicked() { retry_sys = true; }

            if ui.button("打开系统更新设置").small().outline().icon(IconName::Settings).clicked() {
                open_sys_settings = true;
            }
            if ui.button("复制终端升级命令").small().ghost().tooltip("复制 sudo softwareupdate --install --all").clicked() {
                ui.copy_text("sudo softwareupdate --install --all");
                copy_toast = Some("已复制终端命令：sudo softwareupdate --install --all".into());
            }
            if ui.button("打开 App Store 更新页").small().outline().clicked() { open_store = true; }
            if app.mas_installed && !app.mas_outdated_items.is_empty() {
                if ui.button(format!("一键升级全部 {} 款", app.mas_outdated_items.len())).small().primary().disabled(app.upgrading).clicked() {
                    upgrade_all_mas = true;
                }
            }
            if app.mas_check_done && !app.mas_installed && ui.button("去软件市场装 mas").small().ghost().clicked() {
                go_mas_market = true;
            }
        });

        // ===== 3. 系统更新明细胶囊带（有新版时平铺展示；保留全部默认可见文本） =====
        if app.sys_update_loaded && sys_up_n > 0 {
            kit::panel(ui, |ui| {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.row().items_center().gap(8).children(|ui| {
                        ui.badge(format!("发现 {} 项系统更新", sys_up_n)).warning();
                        ui.text(format!("当前 macOS {} ({}) · Safari {}", macos_ver, macos_build, safari_ver)).text_size(12).mono().muted();
                    });
                    if let Some(latest) = app.sys_update_history.first() {
                        ui.text(format!("最近安装：{} {}", latest.0, latest.1)).text_size(12).muted();
                    }
                });
                for item in app.sys_update_items.iter().take(6) {
                    ui.row().w_fill().gap(8).items_center().px(4).py(4).children(|ui| {
                        if item.category == SystemUpdateCategory::MacOs { ui.badge(item.category.label()).primary(); }
                        else { ui.badge(item.category.label()); }
                        ui.text(format!("{} {}", item.title, item.version)).font_medium().text_size(13).w_fill().truncate();
                        if item.restart_required { ui.badge("需重启").warning(); }
                        if item.size_bytes > 0 { ui.text(format!("约 {}", format_bytes(item.size_bytes))).text_size(12).mono().muted(); }
                    });
                    if item.category == SystemUpdateCategory::MacOs {
                        ui.text("同步升级 macOS 内置应用（Safari、备忘录、日历、邮件等），点「打开系统更新设置」在官方界面安装").text_size(12).muted().w_fill();
                    } else if item.category == SystemUpdateCategory::Safari {
                        ui.text("单独升级 Safari 浏览器，无需升级整个 macOS 系统").text_size(12).muted().w_fill();
                    }
                }
            });
        }

        // ===== 4. 待升级软件「版本跃迁时间轴」 =====
        ui.row().w_fill().justify_between().items_center().pt(2).children(|ui| {
            let tab_val = if app.updates_only_brew { 0usize } else { 1 };
            let mut new_tab = tab_val;
            ui.row().gap(10).items_center().children(|ui| {
                ui.tabs(&mut new_tab, &[(0usize, "仅一键升级项"), (1, "全部真实新版本")]);
                ui.text_input(&mut app.update_search).placeholder("搜软件…").icon(IconName::Search).w(170);
            });
            if new_tab != tab_val {
                app.updates_only_brew = new_tab == 0;
            }

            let mut pick_all = false;
            let mut clear_sel = false;
            let mut start_batch = false;
            let mut cancel_up = false;
            let one_click_ready_count = app.updates.iter().filter(|c| c.can_one_click() && app.update_checked.contains(&c.id)).count();

            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("全选可一键升级").small().ghost().disabled(app.upgrading || app.updates_checking).clicked() { pick_all = true; }
                if ui.button("清空勾选").small().ghost().disabled(app.upgrading || app.updates_checking).clicked() { clear_sel = true; }
                if app.upgrading {
                    ui.spinner();
                    ui.text(format!("{}/{}", app.upgrades_done, app.upgrades_total)).text_size(12).mono();
                    if ui.button("取消剩余").small().outline().danger().clicked() { cancel_up = true; }
                } else if ui.button(format!("升级选中项 ({one_click_ready_count})")).small().primary().disabled(one_click_ready_count == 0 || app.updates_checking).clicked() {
                    start_batch = true;
                }
            });

            if pick_all {
                app.update_checked = app.updates.iter().filter(|c| c.can_one_click()).map(|c| c.id.clone()).collect();
            } else if clear_sel {
                app.update_checked.clear();
            }
            if start_batch { app.start_upgrade_selected(); }
            if cancel_up { app.cancel_upgrades(); }
        });

        let filtered = filtered_updates(app);
        let rows_with_icons: Vec<(UpdateCandidate, Option<Bitmap>)> = filtered.iter().map(|c| (c.clone(), app.icons.get(&c.path))).collect();
        let mut single_upgrade: Option<String> = None;
        let mut toggle_check: Vec<(String, bool)> = Vec::new();
        let checked_snapshot = app.update_checked.clone();
        let upgrading_now = app.upgrading;

        ui.column().w_fill().h_fill().children(|ui| {
            ui.scroll().w_fill().h_fill().children(|ui| {
                // 时间轴主体：左侧 2px 竖向轨道线 + 节点行
                let accent = ui.theme().accent;
                let track_c = ui.theme().border;
                ui.row().w_fill().h_fill().items_stretch().gap(12).px(4).pt(4).pb(8).children(|ui| {
                    // 时间轴竖线（自绘）——放在独立窄列里贯通全高
ui.column().w(2.0).h_fill().bg(track_c.alpha(0.6)).rounded(1.0).children(|_| {});

                    ui.column().w_fill().gap(6).children(|ui| {
                        if rows_with_icons.is_empty() && !app.updates_checking {
                            let mc = ui.theme().muted_foreground;
                            ui.column().w_fill().py(26).items_center().children(|ui| {
                                ui.text(if app.updates_loaded { "全部软件已是最新版本 ✓" } else { "点击上方「检查更新」检测新版本" }).text_size(14).font_medium();
                                ui.text("系统自带应用请查看上方「系统与自带应用更新」泳道").text_size(12).text_color(mc).mt(6);
                            });
                        }

                        for (c, bmp) in &rows_with_icons {
                            draw_version_timeline_node(app, ui, c, bmp.clone(), accent, &checked_snapshot, upgrading_now, &mut toggle_check, &mut single_upgrade);
                        }

                        // 折叠式输出日志（默认收起，不常驻大黑框）
                        if !app.upgrade_logs.is_empty() || app.upgrading {
                            let log_key = "updates_log_open";
                            let log_open = app.history_open.contains(log_key);
                            ui.row().w_fill().justify_between().items_center().pt(10).children(|ui| {
                                if ui.button(if log_open { "收起升级输出日志 ▴".to_string() } else { format!("查看升级输出日志（{} 行）▾", app.upgrade_logs.len()) }).small().ghost().clicked() {
                                    if log_open { app.history_open.remove(log_key); } else { app.history_open.insert(log_key.to_string()); }
                                }
                                if ui.button("清空日志").small().ghost().clicked() { app.upgrade_logs.clear(); }
                            });
                            if log_open {
                                let logs = app.upgrade_logs.clone();
                                let bg = ui.theme().muted;
                                ui.column().w_fill().h(130.0).bg(bg).rounded(12.0).p(10.0).children(|ui| {
                                    ui.scroll().w_fill().h_fill().children(|ui| {
                                        for line in &logs { ui.text(line).text_size(12).mono(); }
                                    });
                                });
                            }
                        }
                    });
                });
            });
        });

        for (id, v) in toggle_check {
            if v { app.update_checked.insert(id); } else { app.update_checked.remove(&id); }
        }
        if let Some(id) = single_upgrade {
            let mut ids = HashSet::new();
            ids.insert(id);
            app.start_upgrade_ids(ids);
        }
    });

    if open_sys_settings {
        let ok = fxcore::system_update::open_system_software_update_settings();
        if !ok {
            app.toasts.push(("打开系统设置失败，可在 系统设置 > 通用 > 软件更新 手动打开".into(), 2));
        }
    }
    if cancel_sys {
        app.sys_update_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        app.toasts.push(("已请求取消系统更新检测".into(), 1));
    }
    if retry_sys {
        app.start_check_system_update();
    }
    if open_store {
        let _ = Command::new("/usr/bin/open").arg("macappstore://showUpdatesPage").spawn();
    }
    if go_mas_market {
        app.page = 15;
        app.brew.search_query = "mas".into();
        app.start_brew_search("mas");
    }
    if upgrade_all_mas {
        let ids: HashSet<String> = app.updates.iter().filter(|c| c.kind == UpdateKind::AppStore && c.can_one_click()).map(|c| c.id.clone()).collect();
        app.start_upgrade_ids(ids);
    }
    if let Some(msg) = copy_toast {
        app.toasts.push((msg, 0));
    }
}

fn draw_signal_ring(ui: &mut Ui<'_>, ok: bool, count: u64, busy: bool, _icon: IconName, color_hex: u32) {
    let ok_c = kit::hue_on(0x34C79A, ui.theme().surface);
    let busy_c = kit::hue_on(color_hex, ui.theme().surface);
    ui.canvas(52, 52).paint(move |p| {
        let (cx, cy) = (26.0, 26.0);
        p.circle((cx, cy), 21.0, 5.0, p.theme().border.alpha(0.6));
        if ok {
            p.circle((cx, cy), 21.0, 5.0, ok_c);
        } else {
            let frac = if busy { 0.55 } else { (count as f32 / (count.max(3) as f32)).clamp(0.25, 0.92) };
            let mut path = cpui::Path::new();
            let start = -std::f32::consts::FRAC_PI_2;
            path.arc((cx, cy), 21.0, start, start + frac * std::f32::consts::TAU);
            p.stroke_path(&path, cpui::StrokeStyle::new(5.0).cap(cpui::LineCap::Round), busy_c);
        }
        if ok {
            p.icon(IconName::Check, cpui::Rect::new(cx - 10.0, cy - 10.0, 20.0, 20.0), ok_c);
        } else {
            let f = cpui::Font::ui(17.0).bold();
            let txt = format!("{count}");
            let tw = p.measure(f, &txt);
            p.text(f, (cx - tw * 0.5, cy - 10.0), &txt, p.theme().foreground);
        }
    });
}

fn draw_version_timeline_node(
    _app: &mut FxClearApp,
    ui: &mut Ui<'_>,
    c: &UpdateCandidate,
    bmp: Option<Bitmap>,
    accent: cpui::Color,
    checked_snapshot: &HashSet<String>,
    upgrading_now: bool,
    toggle_check: &mut Vec<(String, bool)>,
    single_upgrade: &mut Option<String>,
) {
    let can_one = c.can_one_click();
    let mut chk = checked_snapshot.contains(&c.id);
    let cid = c.id.clone();
    let mut act_single = false;
    let mut act_store = false;
    let mut act_open = false;
    let surface = ui.theme().surface;

    kit::panel(ui, |ui| {
        ui.row().w_fill().gap(12).items_center().children(|ui| {
            // 时间轴节点小圆环点
            ui.canvas(12, 12).paint(move |p| {
                p.circle((6.0, 6.0), 4.5, 2.0, accent);
            });
            if can_one {
                ui.checkbox(&mut chk, "").disabled(upgrading_now);
            }
            if let Some(b) = &bmp {
                ui.image(b).size(38, 38);
            } else {
                kit::icon_tile(ui, IconName::Package, kit::hue_on(0x4E9AF5, surface), 38.0);
            }

            ui.column().w_fill().gap(5).items_start().children(|ui| {
                ui.text(&c.name).font_medium().text_size(14).line_height(20).w_fill().truncate();
                // 双版本胶囊跳变（旧胶囊 ──▶ 新胶囊，一眼看清升级跨度）
                ui.row().items_center().gap(8).children(|ui| {
                    ui.badge(&c.current_version);
                    let arrow_c = kit::hue_on(0x34C79A, surface);
                    ui.canvas(20, 14).paint(move |p| {
                        p.text(cpui::Font::ui(12.0), (2.0, 0.0), "→", arrow_c);
                    });
                    ui.badge(&c.latest_version).success();
                    match c.kind {
                        UpdateKind::BrewCask | UpdateKind::BrewFormula => { ui.badge("Brew"); }
                        UpdateKind::AppStore => { ui.badge("商店"); }
                        UpdateKind::SelfUpdate => { ui.badge("Sparkle"); }
                    }
                });
            });

            if can_one {
                if ui.button("升级").small().primary().disabled(upgrading_now).clicked() { act_single = true; }
            } else if c.kind == UpdateKind::AppStore {
                if ui.button("去 App Store").small().outline().clicked() { act_store = true; }
            } else if ui.button("打开应用更新").small().ghost().clicked() {
                act_open = true;
            }
        });
    });

    if can_one && chk != checked_snapshot.contains(&cid) {
        toggle_check.push((cid, chk));
    }
    if act_single { *single_upgrade = Some(c.id.clone()); }
    if act_store { let _ = Command::new("/usr/bin/open").arg("macappstore://showUpdatesPage").spawn(); }
    if act_open { let _ = Command::new("/usr/bin/open").arg(&c.path).spawn(); }
}
