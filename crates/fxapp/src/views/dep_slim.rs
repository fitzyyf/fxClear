//! 开发依赖仓库精细瘦身（开发清理的子模块）：只清闲置 N 天以上的依赖包，活跃项目依赖零误伤。

use cpui::Ui;
use fxcore::idle_dep_slim::IdleDepDir;
use fxcore::models::{format_bytes, path_exists, PlannedItem, RemovalAction, RemovalMode};

use crate::state::FxClearApp;
use crate::views::common::shorten_home;
use crate::worker::{ExecKind, PendingExec};

pub fn render_dep_slim_panel(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.dep_slim.started && !app.dep_slim.loading {
        app.start_dep_slim_scan();
    }

    let mut do_rescan = false;
    let mut do_cancel = false;
    let mut pick_rec = false;
    let mut pick_none = false;
    let mut do_clean = false;

    let total_bytes: u64 = app.dep_slim.items.iter().map(|i| i.size_bytes).sum();
    let selected_bytes: u64 = app.dep_slim.items.iter().filter(|i| app.dep_slim.checked.contains(&i.path)).map(|i| i.size_bytes).sum();

    ui.column().w_fill().h_fill().gap(10).children(|ui| {
        // 摘要 + 扫描控制
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(12).items_center().children(|ui| {
                ui.text(format!("共 {} 个闲置依赖版本目录 · {}", app.dep_slim.items.len(), format_bytes(total_bytes))).text_sm().font_semibold();
                ui.text("同一依赖有新版本在用就不会误删").text_sm().muted();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.dep_slim.loading {
                    ui.spinner();
                    if ui.button("停止").small().outline().clicked() { do_cancel = true; }
                } else if ui.button("重新扫描").small().outline().icon(cpui::IconName::Refresh).clicked() {
                    do_rescan = true;
                }
            });
        });

        // 筛选与控制栏
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                let mut k_idx = app.dep_slim.kind_idx;
                ui.tabs(&mut k_idx, &[(0usize, "全部仓库"), (1, "Maven"), (2, "Cargo")]);
                if k_idx != app.dep_slim.kind_idx {
                    app.dep_slim.kind_idx = k_idx;
                    do_rescan = true;
                }
                ui.text("闲置超").text_sm().muted();
                let mut d_idx = app.dep_slim.days_idx;
                ui.tabs(&mut d_idx, &[(0usize, "30 天"), (1, "90 天"), (2, "180 天")]);
                if d_idx != app.dep_slim.days_idx {
                    app.dep_slim.days_idx = d_idx;
                    do_rescan = true;
                }
            });
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("全选").small().outline().disabled(app.dep_slim.items.is_empty()).clicked() { pick_rec = true; }
                if ui.button("全不选").small().ghost().disabled(app.dep_slim.checked.is_empty()).clicked() { pick_none = true; }
            });
        });

        ui.text("按每个依赖包文件的最后读取/修改时间判定：只挑超过设定天数没被编译使用过的旧依赖；正在写的项目用到的依赖一个不动。默认先进保险箱可还原。").text_sm().muted();

        // 底部执行条
        let checked_existing: usize = app.dep_slim.checked.iter().filter(|p| path_exists(p)).count();
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text("方式").text_sm().muted();
                let mut mv = app.dep_slim.mode_idx;
                ui.tabs(&mut mv, &[(0usize, "保险箱"), (1, "废纸篓"), (2, "彻底删")]);
                app.dep_slim.mode_idx = mv;
                ui.text(format!("已选 {} 项 · {}", checked_existing, format_bytes(selected_bytes))).text_sm().font_semibold();
            });
            if app.exec_running {
                ui.row().gap(6).items_center().children(|ui| { ui.spinner(); ui.text(&app.exec_stage).text_sm().muted(); });
            } else if ui.button(format!("清理闲置依赖 ({})", checked_existing)).primary().small().disabled(checked_existing == 0).clicked() {
                do_clean = true;
            }
        });

        if app.dep_slim.loading {
            ui.row().w_fill().gap(8).items_center().children(|ui| { ui.spinner(); ui.text(&app.dep_slim.stage).text_sm().muted().w_fill(); });
        }

        let shown: Vec<IdleDepDir> = app.dep_slim.items.clone();
        ui.column().w_fill().h_fill().children(|ui| {
            if shown.is_empty() && !app.dep_slim.loading {
                ui.row().w_fill().py(24).justify_center().items_center().children(|ui| {
                    ui.text("在这个闲置天数门槛下没有发现闲置依赖——你的依赖仓库很精简！").text_sm().muted();
                });
            }
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(6).children(|ui| {
                    for d in shown.iter().take(400) {
                        let id = d.path.clone();
                        let mut chk = app.dep_slim.checked.contains(&id);
                        let gl = d.group_label.clone();
                        let age_s = format!("闲置 {} 天", d.idle_days);
                        let sz_s = format_bytes(d.size_bytes);
                        let path_short = shorten_home(&d.path);
                        let full_p = d.path.clone();
                        let mut open_dir = false;
                        ui.card().w_fill().px(12).py(7).children(|ui| {
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.row().w_fill().gap(8).items_center().children(|ui| {
                                    ui.checkbox(&mut chk, "");
                                    ui.text(gl).font_semibold().text_sm().w_fill().truncate();
                                    ui.text(age_s).text_sm().muted();
                                    ui.text(sz_s).font_bold().text_sm().mono();
                                    if ui.button("打开").small().ghost().clicked() { open_dir = true; }
                                });
                                ui.text(path_short).text_sm().mono().muted().w_fill().truncate().tooltip(&full_p);
                            });
                        });
                        if chk != app.dep_slim.checked.contains(&id) {
                            if chk { app.dep_slim.checked.insert(id); } else { app.dep_slim.checked.remove(&id); }
                        }
                        if open_dir {
                            let _ = std::process::Command::new("/usr/bin/open").args(["-R", &d.path]).spawn();
                        }
                    }
                });
            });
        });
    });

    if do_cancel {
        app.dep_slim.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if do_rescan {
        app.dep_slim.loading = false;
        app.start_dep_slim_scan();
    }
    if pick_rec {
        app.dep_slim.checked = app.dep_slim.items.iter().map(|i| i.path.clone()).collect();
    }
    if pick_none {
        app.dep_slim.checked.clear();
    }
    if do_clean {
        let mut planned = Vec::new();
        let mut est = 0u64;
        for d in &app.dep_slim.items {
            if app.dep_slim.checked.contains(&d.path) && path_exists(&d.path) {
                est = est.saturating_add(d.size_bytes);
                planned.push(PlannedItem { label: d.group_label.clone(), action: RemovalAction::Path(d.path.clone()), size_bytes: d.size_bytes });
            }
        }
        if !planned.is_empty() {
            let n = planned.len();
            let mode = match app.dep_slim.mode_idx { 1 => RemovalMode::Trash, 2 => RemovalMode::Permanent, _ => RemovalMode::Vault };
            app.pending_exec = Some(PendingExec {
                kind: ExecKind::CleanDev,
                history_title: format!("开发依赖精细瘦身（{} 个闲置依赖目录）", n),
                dialog_title: format!("确认清理这 {} 个闲置依赖版本目录吗？", n),
                mode,
                items: planned,
                terminate_app: None, target: None, admin_count: 0, has_command: false, est_bytes: est,
                extra_warning: Some("只清理了长期未被编译使用的旧依赖版本，你正在写的项目的依赖完整保留；以后若需要旧版本，执行一次 mvn / cargo build 会自动下载。".into()),
            });
            app.open_confirm_now = true;
        }
    }
}
