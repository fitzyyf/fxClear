use std::collections::BTreeMap;

use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, DevCleanItem, DevGroup};

use crate::state::FxClearApp;
use crate::views::common::{draw_risk_badge, shorten_home};
use crate::worker::{ExecKind, PendingExec};

pub fn render_dev_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    ui.column().w_fill().fill().px(16).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("开发包与开发环境清理").font_bold().text_size(18);
                ui.text("覆盖包管理器缓存、语言依赖仓库、IDE 构建产物、SDK/运行时版本、容器与 AI 模型").text_sm().muted();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.dev_loading {
                    ui.spinner();
                    ui.text("正在统计…").text_sm().muted();
                }
                if ui.button("重新扫描").icon(IconName::Refresh).small().outline().disabled(app.exec_running || app.dev_loading).clicked() {
                    app.start_dev_load();
                }
            });
        });

        ui.alert("绿标纯缓存默认勾选；橙标依赖仓库、模型与运行时版本默认不勾选（重下耗时）；密钥、Token、.npmrc、gradle.properties 永不列出。官方命令项由工具自身清理、立即生效。").title("三级安全默认策略");

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.dev_search).placeholder("搜索清理项，如 npm、gradle、Node…").icon(IconName::Search).w_fill();
            ui.checkbox(&mut app.dev_only_recommended, "只看默认推荐项");
        });
        ui.tabs(&mut app.dev_group_filter, &[
            (0usize, "全部分组"), (1, "包管理器"), (2, "语言仓库"), (3, "IDE构建"), (4, "SDK与版本"), (5, "容器虚拟化"), (6, "AI模型"),
        ]);

        let mut pick_rec = false;
        let mut none = false;
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(6).children(|ui| {
                if ui.button("勾选默认推荐项").small().outline().clicked() { pick_rec = true; }
                if ui.button("全不选").small().ghost().clicked() { none = true; }
            });
            ui.text(format!("当前筛选显示 {} 项", count_filtered(app))).text_sm().muted();
        });

        if pick_rec {
            app.dev_checked = app.dev_items.iter().filter(|i| i.default_selected && i.enabled).map(|i| i.id.clone()).collect();
        } else if none {
            app.dev_checked.clear();
        }

        let groups = DevGroup::all();
        let filter_group: Option<DevGroup> = if app.dev_group_filter == 0 { None } else { groups.get(app.dev_group_filter - 1).copied() };
        let q = app.dev_search.trim().to_lowercase();
        let only_rec = app.dev_only_recommended;
        let mut grouped: BTreeMap<u32, (DevGroup, Vec<DevCleanItem>)> = BTreeMap::new();
        for it in app.dev_items.iter().cloned() {
            if let Some(fg) = filter_group {
                if it.group != fg {
                    continue;
                }
            }
            if only_rec && (!it.default_selected || !it.enabled) {
                continue;
            }
            if !q.is_empty() {
                let hit = it.title.to_lowercase().contains(&q)
                    || it.detail.to_lowercase().contains(&q)
                    || it.paths.iter().any(|p| p.to_lowercase().contains(&q));
                if !hit {
                    continue;
                }
            }
            grouped.entry(it.group as u32).or_insert_with(|| (it.group, Vec::new())).1.push(it);
        }

        ui.scroll().w_fill().h_fill().gap(8).children(|ui| {
            if grouped.is_empty() && !app.dev_loading {
                ui.text("当前筛选条件下没有可清理的开发项目").muted().mt(12);
            }
            for (_, (group, gitems)) in grouped {
                let sel_bytes: u64 = gitems.iter().filter(|i| app.dev_checked.contains(&i.id)).map(|i| i.size_bytes).sum();
                ui.text(format!("{}（组内已选大小约 {}）", group.title(), format_bytes(sel_bytes))).font_semibold().mt(6);
                ui.card().w_fill().p(10).gap(8).children(|ui| {
                    for (idx, it) in gitems.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let mut c = app.dev_checked.contains(&it.id) && it.enabled;
                        let iid = it.id.clone();
                        let paths_line = if !it.paths.is_empty() {
                            let show: Vec<String> = it.paths.iter().take(2).map(|p| shorten_home(p)).collect();
                            let more = if it.paths.len() > 2 { format!(" 等 {} 个目录", it.paths.len()) } else { String::new() };
                            format!("{}{}", show.join("  ·  "), more)
                        } else if let Some(cmd) = &it.command {
                            format!("$ {}", cmd.join(" "))
                        } else {
                            String::new()
                        };
                        let cmd_badge = it.command.is_some() && it.use_owner_command;
                        let size_txt = if it.command.is_some() && it.paths.is_empty() {
                            "命令后释放".to_string()
                        } else if it.size_known {
                            format_bytes(it.size_bytes)
                        } else {
                            "计算中…".to_string()
                        };

                        ui.column().w_fill().gap(4).disabled(!it.enabled).children(|ui| {
                            ui.row().w_fill().gap(10).items_center().children(|ui| {
                                ui.checkbox(&mut c, "");
                                ui.row().w_fill().gap(6).items_center().children(|ui| {
                                    ui.text(&it.title).font_medium().truncate();
                                    draw_risk_badge(ui, it.risk);
                                    if cmd_badge {
                                        ui.badge("官方命令").primary();
                                    }
                                });
                                ui.text(size_txt).text_sm().mono().w(96).text_align(cpui::Align::End);
                            });
                            ui.row().w_fill().pl(28).children(|ui| {
                                ui.column().w_fill().gap(2).children(|ui| {
                                    ui.text(&it.detail).text_sm().muted().line_clamp(2);
                                    if !paths_line.is_empty() {
                                        ui.text(&paths_line).text_sm().muted().mono().truncate().selectable();
                                    }
                                    if let Some(r) = &it.disabled_reason {
                                        let warn = ui.theme().warning;
                                        ui.text(r).text_sm().text_color(warn);
                                    }
                                });
                            });
                        });
                        if c { app.dev_checked.insert(iid); } else { app.dev_checked.remove(&iid); }
                    }
                });
            }
        });

        ui.separator();
        let selected: Vec<DevCleanItem> = app.dev_items.iter().filter(|i| app.dev_checked.contains(&i.id) && i.enabled).cloned().collect();
        let est: u64 = selected.iter().map(|i| i.size_bytes).sum();
        let has_cmd = selected.iter().any(|i| i.command.is_some() && (i.use_owner_command || i.paths.is_empty()));
        let admin_paths_count = selected.iter().flat_map(|i| i.paths.iter()).filter(|p| !fxcore::fsutil::can_remove_without_admin(p)).count();

        ui.row().w_fill().justify_between().items_center().gap(12).children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(format!("已选 {} 项 · 已知目录合计约 {}", selected.len(), format_bytes(est))).font_semibold();
                let note = if has_cmd { "官方命令项立即生效，释放量以命令实际清理为准" } else if app.dev_mode_idx == 0 { "目录项将移入保险箱暂存（可在清理记录一键还原）" } else if app.dev_mode_idx == 1 { "目录项将移入废纸篓（清倒后释放空间）" } else { "目录项将直接永久删除" };
                ui.text(note).text_sm().muted();
            });
            let mut mode_val = app.dev_mode_idx;
            ui.tabs(&mut mode_val, &[(0usize, "保险箱暂存"), (1, "移废纸篓"), (2, "彻底删除")]);
            if mode_val != app.dev_mode_idx {
                app.dev_mode_idx = mode_val;
            }
            if ui.button("清理所选开发数据…").primary().disabled(selected.is_empty() || app.exec_running || app.dev_loading).clicked() {
                let mode = crate::views::common::mode_from_index(app.dev_mode_idx);
                let mut planned = Vec::new();
                for it in &selected {
                    planned.extend(fxcore::dev_cleaner::dev_item_to_planned(it));
                }
                app.pending_exec = Some(PendingExec {
                    kind: ExecKind::CleanDev,
                    history_title: format!("开发数据清理（{} 项）", selected.len()),
                    dialog_title: format!("确认清理这 {} 项开发数据？", selected.len()),
                    mode,
                    items: planned,
                    terminate_app: None,
                    target: None,
                    admin_count: admin_paths_count,
                    has_command: has_cmd,
                    est_bytes: est,
                        extra_warning: None,
                });
                app.open_confirm_now = true;
            }
        });
    });
}

fn count_filtered(app: &FxClearApp) -> usize {
    let q = app.dev_search.trim().to_lowercase();
    let groups = DevGroup::all();
    let filter_group: Option<DevGroup> = if app.dev_group_filter == 0 { None } else { groups.get(app.dev_group_filter - 1).copied() };
    app.dev_items.iter().filter(|it| {
        if let Some(fg) = filter_group {
            if it.group != fg { return false; }
        }
        if app.dev_only_recommended && (!it.default_selected || !it.enabled) { return false; }
        if q.is_empty() { return true; }
        it.title.to_lowercase().contains(&q) || it.detail.to_lowercase().contains(&q) || it.paths.iter().any(|p| p.to_lowercase().contains(&q))
    }).count()
}
