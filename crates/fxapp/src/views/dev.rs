use std::collections::BTreeMap;

use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, DevCleanItem, DevGroup};

use crate::state::FxClearApp;
use crate::views::common::{draw_risk_badge, shorten_home};
use crate::worker::{ExecKind, PendingExec};

pub fn render_dev_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    ui.column().w_fill().fill().px(16).py(14).gap(10).children(|ui| {
        if app.page == 16 { app.dev.sub_tab = 1; }
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(14).items_center().children(|ui| {
                ui.text("开发清理").font_bold().text_size(22);
                crate::views::modern_ui::segmented_switch(ui, &mut app.dev.sub_tab, &[(0usize, "缓存与工具链", cpui::IconName::Hammer), (1, "闲置工程", cpui::IconName::Containers), (2, "依赖瘦身", cpui::IconName::Search)]);
            });
            if app.dev.sub_tab == 0 {
            ui.row().gap(8).items_center().children(|ui| {
                if app.dev.loading {
                    ui.spinner();
                    ui.text("正在统计…").text_sm().muted();
                }
                if ui.button("重新扫描").icon(IconName::Refresh).small().outline().disabled(app.exec_running || app.dev.loading).clicked() {
                    app.start_dev_load();
                }
            });
            }
        });

        if app.dev.sub_tab == 1 {
            ui.column().w_fill().h_fill().children(|ui| {
                crate::views::zombie::render_zombie_panel(app, ui);
            });
            return;
        }
        if app.dev.sub_tab == 2 {
            ui.column().w_fill().h_fill().children(|ui| {
                crate::views::dep_slim::render_dep_slim_panel(app, ui);
            });
            return;
        }

        // ===== 进化 3：磁盘水位自洁守护（仅在磁盘真不够时自动清理纯下载缓存，平时绝不动手） =====
        {
            let mut enabled = app.config.auto_guard_enabled;
            let mut gb = app.config.auto_guard_min_free_gb;
            let mut changed = false;
            ui.row().w_fill().bg_muted().rounded_md().px(12).py(7).gap(10).items_center().children(|ui| {
                ui.checkbox(&mut enabled, "磁盘自洁守护").tooltip("平时绝不自动清理。只有当电脑可用空间低于你设的门槛时，才自动清理纯下载缓存（npm/pip 等可随时重新下载的包缓存），绝不碰依赖仓库、个人文件或运行任何外部命令");
                ui.text("可用空间低于").text_sm().muted();
                let mut gidx = match gb {
                    0..=30 => 0usize, 31..=50 => 1, 51..=80 => 2, _ => 3,
                };
                let prev_g = gidx;
                ui.tabs(&mut gidx, &[(0usize, "30 GB"), (1, "50 GB"), (2, "80 GB"), (3, "120 GB")]);
                if gidx != prev_g { changed = true; }
                gb = match gidx { 0 => 30, 1 => 50, 2 => 80, _ => 120 };
                let free_b = fxcore::auto_guard::total_disk_free_bytes();
                ui.text(format!("当前可用 {}", format_bytes(free_b))).text_sm().muted();
                if enabled && free_b < (gb as u64) * 1024 * 1024 * 1024 {
                    ui.badge("低于水位·将自动清理").warning();
                }
            });
            if enabled != app.config.auto_guard_enabled || changed {
                app.config.auto_guard_enabled = enabled;
                app.config.auto_guard_min_free_gb = gb;
                app.save_cfg();
                if enabled {
                    app.toasts.push((format!("磁盘自洁守护已开启：可用空间低于 {} GB 时自动清理纯下载缓存", gb), 0));
                } else {
                    app.toasts.push(("磁盘自洁守护已关闭".into(), 0));
                }
            }
        }

        ui.text("绿标缓存默认勾选 · 橙标依赖与模型按需勾选 · 密钥与凭证永不清理").text_sm().muted()
            .tooltip("绿标为纯缓存可直接清理；橙标为依赖仓库、SDK 或模型（重下较慢）默认不勾选；.npmrc、.ssh、密钥与 Token 永不列出。官方命令项直接调用工具自身命令清理，立即生效。");

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.dev.search).placeholder("搜索清理项，如 npm、gradle、Node…").icon(IconName::Search).w_fill();
            ui.checkbox(&mut app.dev.only_recommended, "只看推荐");
        });
        ui.tabs(&mut app.dev.group_filter, &[
            (0usize, "全部分组"), (1, "包管理器"), (2, "语言仓库"), (3, "IDE构建"), (4, "SDK与版本"), (5, "容器虚拟化"), (6, "AI模型"),
        ]);

        let mut pick_rec = false;
        let mut none = false;
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(6).children(|ui| {
                if ui.button("勾选推荐").small().outline().clicked() { pick_rec = true; }
                if ui.button("全不选").small().ghost().clicked() { none = true; }
            });
            ui.text(format!("当前筛选显示 {} 项", count_filtered(app))).text_sm().muted();
        });

        if pick_rec {
            app.dev.checked = app.dev.items.iter().filter(|i| i.default_selected && i.enabled).map(|i| i.id.clone()).collect();
        } else if none {
            app.dev.checked.clear();
        }

        let groups = DevGroup::all();
        let filter_group: Option<DevGroup> = if app.dev.group_filter == 0 { None } else { groups.get(app.dev.group_filter - 1).copied() };
        let q = app.dev.search.trim().to_lowercase();
        let only_rec = app.dev.only_recommended;
        let mut grouped: BTreeMap<u32, (DevGroup, Vec<DevCleanItem>)> = BTreeMap::new();
        for it in app.dev.items.iter().cloned() {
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
            if grouped.is_empty() && !app.dev.loading {
                ui.text("当前筛选条件下没有可清理的开发项目").muted().mt(12);
            }
            for (_, (group, gitems)) in grouped {
                let sel_bytes: u64 = gitems.iter().filter(|i| app.dev.checked.contains(&i.id)).map(|i| i.size_bytes).sum();
                ui.text(format!("{}（组内已选大小约 {}）", group.title(), format_bytes(sel_bytes))).font_semibold().mt(6);
                ui.card().w_fill().p(10).gap(8).children(|ui| {
                    for (idx, it) in gitems.iter().enumerate() {
                        if idx > 0 {
                            ui.separator();
                        }
                        let mut c = app.dev.checked.contains(&it.id) && it.enabled;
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
                        if c { app.dev.checked.insert(iid); } else { app.dev.checked.remove(&iid); }
                    }
                });
            }
        });

        ui.separator();
        let selected: Vec<DevCleanItem> = app.dev.items.iter().filter(|i| app.dev.checked.contains(&i.id) && i.enabled).cloned().collect();
        let est: u64 = selected.iter().map(|i| i.size_bytes).sum();
        let has_cmd = selected.iter().any(|i| i.command.is_some() && (i.use_owner_command || i.paths.is_empty()));
        let admin_paths_count = selected.iter().flat_map(|i| i.paths.iter()).filter(|p| !fxcore::fsutil::can_remove_without_admin(p)).count();

        ui.row().w_fill().justify_between().items_center().gap(12).children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(format!("已选 {} 项（约 {}）", selected.len(), format_bytes(est))).font_semibold();
                let note = if has_cmd { "官方命令项立即生效，释放量以命令实际清理为准" } else if app.dev.mode_idx == 0 { "目录项将移入保险箱暂存（可在清理记录一键还原）" } else if app.dev.mode_idx == 1 { "目录项将移入废纸篓（清倒后释放空间）" } else { "目录项将直接永久删除" };
                ui.text(note).text_sm().muted();
            });
            let mut mode_val = app.dev.mode_idx;
            ui.tabs(&mut mode_val, &[(0usize, "保险箱暂存"), (1, "移废纸篓"), (2, "彻底删除")]);
            if mode_val != app.dev.mode_idx {
                app.dev.mode_idx = mode_val;
            }
            if ui.button("清理所选…").primary().disabled(selected.is_empty() || app.exec_running || app.dev.loading).clicked() {
                let mode = crate::views::common::mode_from_index(app.dev.mode_idx);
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
    let q = app.dev.search.trim().to_lowercase();
    let groups = DevGroup::all();
    let filter_group: Option<DevGroup> = if app.dev.group_filter == 0 { None } else { groups.get(app.dev.group_filter - 1).copied() };
    app.dev.items.iter().filter(|it| {
        if let Some(fg) = filter_group {
            if it.group != fg { return false; }
        }
        if app.dev.only_recommended && (!it.default_selected || !it.enabled) { return false; }
        if q.is_empty() { return true; }
        it.title.to_lowercase().contains(&q) || it.detail.to_lowercase().contains(&q) || it.paths.iter().any(|p| p.to_lowercase().contains(&q))
    }).count()
}
