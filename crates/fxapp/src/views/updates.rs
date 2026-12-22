use std::collections::HashSet;
use std::process::Command;

use cpui::{Bitmap, Ui};
use fxcore::updater::{UpdateCandidate, UpdateKind};

use crate::state::FxClearApp;

fn filtered_updates(app: &FxClearApp) -> Vec<UpdateCandidate> {
    let q = app.update_search.trim().to_lowercase();
    app.updates
        .iter()
        .filter(|c| {
            if app.updates_only_brew && !c.upgradable_via_brew() {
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
    ui.column().w_fill().fill().px(16).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("应用检测更新与升级").font_bold().text_size(18);
                ui.text("Brew 包直接调用官方 brew upgrade 升级；非 Brew 应用展示对应的 App Store 或自更新渠道").text_sm().muted();
            });
            if ui.button("检查更新").icon(cpui::IconName::Refresh).small().primary().disabled(app.updates_checking || app.upgrading).clicked() {
                app.start_check_updates();
            }
        });

        ui.alert("Brew 包会串行执行 brew upgrade --cask / brew upgrade（避免 brew 锁冲突），下方实时显示完整命令输出。正在运行的应用升级完成后请重启对应软件。").title("官方渠道升级");

        // 过滤与批量操作栏
        let mut tab_val = if app.updates_only_brew { 0usize } else { 1 };
        let mut pick_all = false;
        let mut clear_sel = false;
        let mut start_batch = false;
        let mut cancel_up = false;
        let brew_ready_count = app.updates.iter().filter(|c| c.upgradable_via_brew() && app.update_checked.contains(&c.id)).count();

        ui.row().w_fill().justify_between().items_center().gap(8).children(|ui| {
            ui.tabs(&mut tab_val, &[(0usize, "仅可一键升级 (Brew)"), (1, "全部应用更新渠道")]);
            ui.text_input(&mut app.update_search).placeholder("搜索软件名或 cask token…").w_fill();
        });
        if tab_val == 0 { app.updates_only_brew = true; } else { app.updates_only_brew = false; }

        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("全选可升级").small().ghost().disabled(app.upgrading || app.updates_checking).clicked() { pick_all = true; }
                if ui.button("清空勾选").small().ghost().disabled(app.upgrading || app.updates_checking).clicked() { clear_sel = true; }
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.upgrading {
                    ui.spinner();
                    ui.text(format!("升级进度 {}/{}", app.upgrades_done, app.upgrades_total)).text_sm().font_medium();
                    if ui.button("取消剩余").small().outline().danger().clicked() {
                        cancel_up = true;
                    }
                } else if ui.button(format!("升级选中项 ({brew_ready_count})")).small().primary().disabled(brew_ready_count == 0 || app.updates_checking).clicked() {
                    start_batch = true;
                }
            });
        });

        if pick_all {
            app.update_checked = app.updates.iter().filter(|c| c.upgradable_via_brew()).map(|c| c.id.clone()).collect();
        } else if clear_sel {
            app.update_checked.clear();
        }
        if start_batch {
            app.start_upgrade_selected();
        }
        if cancel_up {
            app.cancel_upgrades();
        }

        // 状态行
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if app.updates_checking {
                ui.spinner();
                ui.text(&app.updates_stage).text_sm().muted().w_fill().truncate();
            } else {
                let brew_n = app.updates.iter().filter(|c| c.upgradable_via_brew()).count();
                let other_n = app.updates.len() - brew_n;
                let txt = if app.updates_loaded {
                    format!("检查就绪：Brew 可一键升级 {} 个，App Store / 自更新软件 {} 个", brew_n, other_n)
                } else {
                    "尚未检查更新——点击右上角「检查更新」获取最新版本信息".to_string()
                };
                ui.text(txt).text_sm().muted();
            }
        });

        // 列表（预加载图标避免闭包借用冲突）
        let filtered = filtered_updates(app);
        let icons = &mut app.icons;
        let rows_with_icons: Vec<(UpdateCandidate, Option<Bitmap>)> = filtered
            .iter()
            .map(|c| (c.clone(), icons.get(&c.path)))
            .collect();

        let mut single_upgrade: Option<String> = None;
        let mut toggle_check: Vec<(String, bool)> = Vec::new();
        let checked_snapshot = app.update_checked.clone();
        let upgrading_now = app.upgrading;

        ui.scroll().w_fill().h_fill().gap(8).children(|ui| {
            if rows_with_icons.is_empty() {
                ui.column().w_fill().py(20).items_center().children(|ui| {
                    ui.text(if app.updates_checking { "正在查询更新…" } else { "当前列表为空。点击「检查更新」或切换上方 Tab 查看全部应用渠道。" }).text_sm().muted();
                });
            }
            for (c, bmp) in &rows_with_icons {
                let mut chk = checked_snapshot.contains(&c.id);
                let cid = c.id.clone();
                let cid_for_single = c.id.clone();
                let mut act_single = false;
                let mut act_store = false;
                let mut act_open = false;
                let can_brew = c.upgradable_via_brew();

                ui.card().w_fill().px(12).py(10).children(|ui| {
                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        if can_brew {
                            ui.checkbox(&mut chk, "").disabled(upgrading_now);
                        }
                        if let Some(b) = bmp {
                            ui.image(b).size(36, 36);
                        } else {
                            ui.icon(cpui::IconName::Package).size(28);
                        }
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(&c.name).font_semibold().truncate();
                                match c.kind {
                                    UpdateKind::BrewCask | UpdateKind::BrewFormula => { ui.badge(c.kind.label()).primary(); }
                                    UpdateKind::AppStore => { ui.badge("App Store").success(); }
                                    UpdateKind::SelfUpdate => { ui.badge("自更新软件"); }
                                }
                            });
                            if can_brew {
                                ui.text(format!("当前版本 {}  →  新版本 {}", c.current_version, c.latest_version)).text_sm().mono().muted();
                            } else {
                                let desc = if c.kind == UpdateKind::AppStore {
                                    format!("当前版本 {} · 通过 Mac App Store 商店升级", c.current_version)
                                } else {
                                    format!("当前版本 {} · 通过{}升级（可点击下方按钮打开应用）", c.current_version, c.latest_version)
                                };
                                ui.text(desc).text_sm().muted();
                            }
                        });
                        if can_brew {
                            if ui.button("升级").small().outline().disabled(upgrading_now).clicked() {
                                act_single = true;
                            }
                        } else if c.kind == UpdateKind::AppStore {
                            if ui.button("去 App Store").small().outline().clicked() {
                                act_store = true;
                            }
                        } else if ui.button("打开应用").small().ghost().clicked() {
                            act_open = true;
                        }
                    });
                });

                if can_brew && chk != checked_snapshot.contains(&cid) {
                    toggle_check.push((cid, chk));
                }
                if act_single { single_upgrade = Some(cid_for_single); }
                if act_store {
                    let _ = Command::new("/usr/bin/open").arg("macappstore://showUpdatesPage").spawn();
                }
                if act_open {
                    let _ = Command::new("/usr/bin/open").arg(&c.path).spawn();
                }
            }
        });

        for (id, v) in toggle_check {
            if v { app.update_checked.insert(id); } else { app.update_checked.remove(&id); }
        }
        if let Some(id) = single_upgrade {
            let mut ids = HashSet::new();
            ids.insert(id);
            app.start_upgrade_ids(ids);
        }

        // 底部实时日志控制台（winc 风格全局输出控制台）
        ui.column().w_fill().gap(4).children(|ui| {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.text("实时命令控制台").text_sm().font_semibold();
                ui.row().gap(8).items_center().children(|ui| {
                    ui.text(format!("{} 行", app.upgrade_logs.len())).text_sm().muted();
                    if ui.button("清空").small().ghost().clicked() {
                        app.upgrade_logs.clear();
                    }
                });
            });
            let logs = app.upgrade_logs.clone();
            let scroll_to_bottom = app.upgrade_scroll_bottom;
            let bg = ui.theme().muted;
            let border = ui.theme().border;
            let (_, area) = ui
                .container(cpui::Style::column().w_fill().h(165).bg(bg).rounded(6).border(1, border).p(8))
                .children_with_response(|ui| {
                    ui.scroll().w_fill().h_fill().children(|ui| {
                        if logs.is_empty() {
                            ui.text("尚未执行升级命令。升级输出会实时显示在这里。").text_sm().mono().muted();
                        }
                        for line in &logs {
                            ui.text(line).text_sm().mono();
                        }
                    });
                });
            if scroll_to_bottom {
                ui.scroll_to_end(&area);
                app.upgrade_scroll_bottom = false;
            }
        });
    });
}
