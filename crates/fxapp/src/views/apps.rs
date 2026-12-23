use std::collections::BTreeMap;

use cpui::{Align, IconName, Ui};
use fxcore::models::{format_bytes, AppSource, AppTarget, LeftoverCategory, LeftoverItem, RemovalAction, RiskLevel};

use crate::state::FxClearApp;
use crate::views::common::{draw_risk_badge, fallback_icon_name, shorten_home};
use crate::worker::{ExecKind, PendingExec};

fn filtered_apps(app: &FxClearApp) -> Vec<AppTarget> {
    let q = app.app_search.trim().to_lowercase();
    app.apps
        .iter()
        .filter(|a| {
            if app.app_filter == 1 && (a.source == AppSource::HomebrewCask || a.source == AppSource::HomebrewFormula) {
                return false;
            }
            if app.app_filter == 2 && !(a.source == AppSource::HomebrewCask || a.source == AppSource::HomebrewFormula) {
                return false;
            }
            if app.app_filter == 3 && !a.is_running {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            a.name.to_lowercase().contains(&q) || a.bundle_id.to_lowercase().contains(&q) || a.path.to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

pub fn render_apps_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let mut list_w = app.config.apps_list_width.clamp(240, 560) as f32;
    ui.resizable(&mut list_w)
        .min(240)
        .max(560)
        .first(|ui| {
            draw_list_col(app, ui);
        })
        .second(|ui| {
            draw_detail_col(app, ui);
        });
    if (list_w.round() as u32) != app.config.apps_list_width {
        app.config.apps_list_width = list_w.round() as u32;
        app.save_cfg();
    }
}

fn draw_list_col(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    ui.column().w_fill().h_fill().px(10).py(10).gap(8).children(|ui| {
        ui.text_input(&mut app.app_search).placeholder("搜索名称 / Bundle ID…").icon(IconName::Search).w_fill();
        ui.tabs(&mut app.app_filter, &[(0usize, "全部"), (1, "普通应用"), (2, "Brew"), (3, "运行中")]);

        let mut refresh_clicked = false;
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("刷新列表").icon(IconName::Refresh).small().outline().clicked() {
                refresh_clicked = true;
            }
            ui.text("拖入任意 .app 即可卸载").text_sm().muted();
        });
        if refresh_clicked {
            if let Some(w) = app.waker.clone() {
                app.start_inventory(w);
            }
        }

        if app.apps_loading && app.apps.is_empty() {
            ui.row().gap(8).items_center().pt(12).children(|ui| {
                ui.spinner();
                ui.text("正在读取应用列表…").text_sm().muted();
            });
            return;
        }

        let filtered = filtered_apps(app);
        let sel_id = app.selected_app.as_ref().map(|s| s.id.clone());
        let icons = &mut app.icons;
        struct RowVM { target: AppTarget, bmp: Option<cpui::Bitmap>, title: String, sub: String, size_str: String, is_formula: bool, selected: bool }
        let rows: Vec<RowVM> = filtered.into_iter().map(|a| {
            let selected = sel_id.as_deref() == Some(a.id.as_str());
            let bmp = icons.get(&a.path);
            let title = if a.is_running { format!("{}  ●", a.name) } else { a.name.clone() };
            let sub = if a.is_brew_formula() { "Brew Formula".to_string() } else { format!("{} · {}", a.source.label(), a.version) };
            let size_str = if a.size_known { format_bytes(a.size_bytes) } else { "…".to_string() };
            let is_formula = a.is_brew_formula();
            RowVM { target: a, bmp, title, sub, size_str, is_formula, selected }
        }).collect();

        ui.column().w_fill().h_fill().bordered().rounded_md().children(|ui| {
            ui.column().w_fill().bg_muted().h(28).children(|ui| {
                ui.row().w_fill().h(28).px(10).items_center().children(|ui| {
                    ui.text("应用").text_sm().muted().w_fill();
                    ui.text("大小").text_sm().muted().w(82).text_align(Align::End);
                });
            });
            let bc = ui.theme().border;
            ui.row().w_fill().h(1).bg(bc).children(|_| {});
            let mut clicked_target: Option<AppTarget> = None;
            let shown_n = rows.len();
            ui.list(shown_n).row_height(56).h_fill().show(|ui, i| {
                let r = &rows[i];
                let t = ui.theme();
                let bg = if r.selected { t.secondary } else { t.background };
                let bmp = r.bmp.clone();
                let title = r.title.clone();
                let sub = r.sub.clone();
                let sz = r.size_str.clone();
                let formula = r.is_formula;
                let (_, resp) = ui.container(cpui::Style::row().w_fill().h(56).px(10).gap(10).items_center().bg(bg)).children_with_response(|ui| {
                    if let Some(b) = &bmp {
                        ui.image(b).size(30, 30);
                    } else {
                        ui.icon(fallback_icon_name(formula)).size(26);
                    }
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text(title).text_sm().font_medium().truncate();
                        ui.text(sub).text_sm().muted().truncate();
                    });
                    ui.text(sz).text_sm().mono().w(76).text_align(Align::End);
                });
                if resp.clicked() {
                    clicked_target = Some(r.target.clone());
                }
            });
            if let Some(t) = clicked_target {
                app.select_app(t);
            }
        });
    });
}

fn draw_detail_col(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let Some(target) = app.selected_app.clone() else {
        ui.column().w_fill().fill().p(32).justify_center().items_center().gap(10).children(|ui| {
            ui.empty("选择左侧任意应用，深度挖出它的全部残留").icon(IconName::Search).description("覆盖隐藏配置、UUID 沙盒容器、后台守护进程、特权助手、指向应用内的软链接与 pkg 安装回执");
            ui.text("也可以把任意 .app 拖进窗口，或点「选择 .app…」").text_sm().muted();
        });
        return;
    };

    ui.column().w_fill().fill().px(14).py(12).gap(10).children(|ui| {
        // 应用信息卡
        let bmp = app.icons.get(&target.path);
        ui.card().w_fill().p(12).children(|ui| {
            ui.row().w_fill().gap(12).items_center().children(|ui| {
                if let Some(b) = &bmp {
                    ui.image(b).size(46, 46);
                } else {
                    ui.icon(fallback_icon_name(target.is_brew_formula())).size(40);
                }
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(&target.name).font_bold().text_size(16).w_fill().truncate();
                        if !target.version.is_empty() {
                            ui.text(format!("v{}", target.version)).text_sm().muted();
                        }
                        if target.is_running {
                            ui.badge("运行中·卸载时退出").warning();
                        }
                        if target.source == AppSource::HomebrewCask {
                            ui.badge("Brew Cask").primary();
                        } else if target.is_brew_formula() {
                            ui.badge("Brew Formula").primary();
                        }
                    });
                    ui.text(format!("{} · 本体 {}", if target.bundle_id.is_empty() { "（无 Bundle ID）" } else { &target.bundle_id }, format_bytes(target.size_bytes))).text_sm().muted().mono();
                    ui.text(&target.path).text_sm().muted().mono().truncate().selectable();
                });
            });
        });

        if target.is_system {
            ui.alert("这是 macOS 系统应用（受系统完整性保护 SIP 保护），不提供卸载。").warning();
            return;
        }

        // 状态与快捷勾选工具栏
        let mut select_all = false;
        let mut select_clean = false;
        let mut select_none = false;
        let mut rescan = false;
        let total_sum: u64 = app.leftovers.iter().map(|i| i.size_bytes).sum();
        let sel_bytes: u64 = app.leftovers.iter().filter(|i| app.checked.contains(&i.id)).map(|i| i.size_bytes).sum();

        ui.row().w_fill().justify_between().items_center().gap(8).children(|ui| {
            ui.row().gap(8).items_center().w_fill().children(|ui| {
                if app.scanning {
                    ui.spinner();
                    ui.text(&app.scan_stage).text_sm().muted().w_fill().truncate();
                } else if !app.leftovers.is_empty() || app.selected_app.is_some() {
                    ui.text(format!("共 {} 项（{}）· 已选 {} 项（约 {}）", app.leftovers.len(), format_bytes(total_sum), app.checked.len(), format_bytes(sel_bytes))).text_sm();
                }
            });
            ui.row().gap(4).items_center().children(|ui| {
                if ui.button("全选").small().ghost().clicked() { select_all = true; }
                if ui.button("仅安全+常规").small().ghost().tooltip("只保留纯缓存与常规残留，保留橙标个人数据").clicked() { select_clean = true; }
                if ui.button("全不选").small().ghost().clicked() { select_none = true; }
                if ui.button("重扫").small().outline().clicked() { rescan = true; }
            });
        });

        if select_all {
            app.checked = app.leftovers.iter().map(|i| i.id.clone()).collect();
            app.unchecked_manual.clear();
        } else if select_clean {
            app.checked = app.leftovers.iter().filter(|i| matches!(i.risk, RiskLevel::Safe | RiskLevel::Standard)).map(|i| i.id.clone()).collect();
            app.unchecked_manual = app.leftovers.iter().filter(|i| !app.checked.contains(&i.id)).map(|i| i.id.clone()).collect();
        } else if select_none {
            app.checked.clear();
            app.unchecked_manual = app.leftovers.iter().map(|i| i.id.clone()).collect();
        }
        if rescan {
            let w = app.waker.clone();
            if let Some(w) = w {
                app.start_leftover_scan(target.clone(), w);
            }
        }

        // 残留分组列表
        let items_snapshot = app.leftovers.clone();
        if items_snapshot.is_empty() && !app.scanning {
            ui.column().w_fill().py(24).items_center().children(|ui| {
                ui.text("没有发现更多残留（或已全部清理干净）").muted();
            });
        }

        let mut groups: BTreeMap<u32, (LeftoverCategory, Vec<LeftoverItem>)> = BTreeMap::new();
        for it in items_snapshot {
            groups.entry(it.category.order()).or_insert_with(|| (it.category, Vec::new())).1.push(it);
        }

        ui.scroll().w_fill().h_fill().children(|ui| {
            for (order, (cat, gitems)) in groups {
                let gsum: u64 = gitems.iter().map(|i| i.size_bytes).sum();
                let title = format!("{}（{} 项 · {}）", cat.title(), gitems.len(), format_bytes(gsum));
                let mut open = app.group_open.get(&order).copied().unwrap_or(order <= 3);
                let mut group_sel: Option<bool> = None;
                let mut reveal: Option<String> = None;
                let mut toggle_ids: Vec<(String, bool)> = Vec::new();
                let checked_snapshot = app.checked.clone();

                ui.collapsible(title).open(&mut open).children(|ui| {
                    ui.column().w_fill().px(4).py(4).gap(6).children(|ui| {
                        ui.row().gap(4).children(|ui| {
                            if ui.button("本组全选").small().ghost().clicked() { group_sel = Some(true); }
                            if ui.button("本组不选").small().ghost().clicked() { group_sel = Some(false); }
                        });
                        for it in &gitems {
                            let mut cval = checked_snapshot.contains(&it.id);
                            let iid = it.id.clone();
                            let path_to_reveal = it.path.clone();
                            ui.row().w_fill().px(6).py(4).gap(8).items_center().children(|ui| {
                                ui.checkbox(&mut cval, "");
                                ui.column().w_fill().gap(2).children(|ui| {
                                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                                        ui.text(&it.name).font_medium().truncate();
                                        draw_risk_badge(ui, it.risk);
                                        if it.needs_admin {
                                            ui.badge("需管理员").warning();
                                        }
                                        match &it.action {
                                            RemovalAction::Command(_) => { ui.badge("官方命令").primary(); }
                                            RemovalAction::PkgutilForget(_) => { ui.badge("pkg注销").primary(); }
                                            _ => {}
                                        }
                                    });
                                    ui.text(shorten_home(&it.path)).text_sm().muted().mono().truncate();
                                    ui.text(&it.reason).text_sm().muted().truncate();
                                });
                                ui.column().gap(4).items_end().children(|ui| {
                                    ui.text(format_bytes(it.size_bytes)).text_sm().mono();
                                    if ui.button("Finder").small().ghost().tooltip("在 Finder 中显示以核对").clicked() {
                                        reveal = Some(path_to_reveal.clone());
                                    }
                                });
                            });
                            if cval != checked_snapshot.contains(&iid) {
                                toggle_ids.push((iid, cval));
                            }
                        }
                    });
                });

                app.group_open.insert(order, open);
                if let Some(v) = group_sel {
                    for it in &gitems {
                        if v {
                            app.checked.insert(it.id.clone());
                            app.unchecked_manual.remove(&it.id);
                        } else {
                            app.checked.remove(&it.id);
                            app.unchecked_manual.insert(it.id.clone());
                        }
                    }
                }
                for (id, v) in toggle_ids {
                    if v {
                        app.checked.insert(id.clone());
                        app.unchecked_manual.remove(&id);
                    } else {
                        app.checked.remove(&id);
                        app.unchecked_manual.insert(id);
                    }
                }
                if let Some(p) = reveal {
                    fxcore::macos::reveal_in_finder(&p);
                }
            }
        });

        // 底部吸底操作栏
        ui.separator();
        let checked_items: Vec<&LeftoverItem> = app.leftovers.iter().filter(|i| app.checked.contains(&i.id)).collect();
        let sel_n = checked_items.len();
        let admin_n = checked_items.iter().filter(|i| i.needs_admin).count();
        let has_cmd = checked_items.iter().any(|i| matches!(it_action(i), RemovalAction::Command(_)));
        let est: u64 = checked_items.iter().map(|i| i.size_bytes).sum();

        ui.column().w_fill().gap(8).pt(4).children(|ui| {
            ui.row().w_fill().justify_between().items_center().gap(12).children(|ui| {
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(format!("已选 {sel_n} 项 · 合计约 {}", format_bytes(est))).font_semibold();
                    let m = crate::views::common::mode_from_index(app.app_mode_idx);
                    let hint = match m {
                        fxcore::models::RemovalMode::Vault => "默认推荐：移入 fxClear 保险箱（原路径记账，可在清理记录一键还原，不进废纸篓不受 513 限制）".to_string(),
                        fxcore::models::RemovalMode::Trash => if admin_n > 0 { format!("用户项进废纸篓；含 {admin_n} 个系统项弹 1 次密码框删除") } else { "用户项移入系统废纸篓（沙盒容器需改用保险箱模式）".into() },
                        fxcore::models::RemovalMode::Permanent => "警告：所选项目将直接永久删除，不可恢复！".to_string(),
                    };
                    ui.text(hint).text_sm().muted().line_clamp(1);
                });

                let mut mode_val = app.app_mode_idx;
                ui.tabs(&mut mode_val, &[(0usize, "保险箱暂存"), (1, "移废纸篓"), (2, "彻底删除")]);
                if mode_val != app.app_mode_idx {
                    app.app_mode_idx = mode_val;
                }

                if ui.button("卸载并清理…").danger().disabled(sel_n == 0 || app.exec_running || app.scanning).clicked() {
                    let planned: Vec<_> = checked_items.iter().map(|i| fxcore::removal::planned_from_leftover(i)).collect();
                    app.pending_exec = Some(PendingExec {
                        kind: ExecKind::UninstallApp,
                        history_title: format!("卸载 {}", target.name),
                        dialog_title: format!("确认卸载并清理 {}？", target.name),
                        mode: crate::views::common::mode_from_index(app.app_mode_idx),
                        items: planned,
                        terminate_app: if target.path.ends_with(".app") { Some((target.bundle_id.clone(), target.path.clone())) } else { None },
                        target: Some(target.clone()),
                        admin_count: admin_n,
                        has_command: has_cmd,
                        est_bytes: est,
                        extra_warning: None,
                    });
                    app.open_confirm_now = true;
                }
            });
        });
    });
}

fn it_action(it: &LeftoverItem) -> &RemovalAction { &it.action }
