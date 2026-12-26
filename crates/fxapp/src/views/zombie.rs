use std::collections::HashSet;

use cpui::{Color, IconName, Ui};
use fxcore::models::{format_bytes, PlannedItem, RemovalAction, RemovalMode};
use fxcore::zombie_projects::ZombieBuildDir;

use crate::state::FxClearApp;
use crate::views::kit::{self, RowSpec};
use crate::views::shell::bay_container;
use crate::worker::{ExecKind, PendingExec};

pub fn mode_from_idx(i: usize) -> RemovalMode {
    match i {
        1 => RemovalMode::Trash,
        2 => RemovalMode::Permanent,
        _ => RemovalMode::Vault,
    }
}

/// 纯函数：计算在指定筛选下「推荐闲置项」的勾选集合（排除一切被进程占用的目录）
pub fn pick_recommended_zombies(items: &[ZombieBuildDir], min_idle_days: u64) -> HashSet<String> {
    items.iter()
        .filter(|it| !it.protected_busy && it.idle_days >= min_idle_days)
        .map(|it| it.id.clone())
        .collect()
}

fn kind_color(kind: &fxcore::zombie_projects::BuildKind, surface: Color) -> Color {
    use fxcore::zombie_projects::BuildKind as K;
    let hex = match kind {
        K::NodeModules => 0x34C79A,
        K::CargoTarget => 0xF28078,
        K::PythonVenv => 0x4E9AF5,
        K::JavaMavenTarget | K::JavaGradleBuild => 0xE09138,
        K::NextBuild => 0xA78BFA,
        K::GenericDist => 0x9CA3AF,
    };
    kit::hue_on(hex, surface)
}

pub fn render_zombie_panel(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.zombie_started && !app.zombie_loading {
        app.start_zombie_scan();
    }

    let mut do_rescan = false;
    let mut do_cancel_scan = false;
    let mut pick_rec = false;
    let mut pick_none = false;
    let mut submit_clean = false;

    let total_bytes: u64 = app.zombie_items.iter().map(|i| i.size_bytes).sum();
    let rec_items = pick_recommended_zombies(&app.zombie_items, app.zombie_min_idle_days as u64);
    let rec_bytes: u64 = app.zombie_items.iter().filter(|i| rec_items.contains(&i.id)).map(|i| i.size_bytes).sum();
    let selected_bytes: u64 = app.zombie_items.iter().filter(|i| app.zombie_checked.contains(&i.id)).map(|i| i.size_bytes).sum();
    let busy_bytes: u64 = app.zombie_items.iter().filter(|i| i.protected_busy).map(|i| i.size_bytes).sum();
    let idle_free_bytes = total_bytes.saturating_sub(busy_bytes);
    let surface = ui.theme().surface;

    ui.column().w_fill().h_fill().px(20).pt(4).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().items_center().gap(8).children(|ui| {
                ui.badge("只清构建目录").success();
                let mc = ui.theme().muted_foreground;
                ui.text("不动源码与 Git · 占用中的项目自动加锁").text_size(13).text_color(mc);
            });
            ui.row().gap(6).items_center().children(|ui| {
                if app.zombie_loading {
                    ui.spinner();
                    if ui.button("停止").small().outline().clicked() { do_cancel_scan = true; }
                } else if ui.button("重新扫描").icon(IconName::Refresh).small().outline().disabled(app.exec_running).clicked() {
                    do_rescan = true;
                }
            });
        });

        // 图形：可清闲置 vs 占用保护体积占比条
        ui.column().w_fill().pt(10).pb(4).children(|ui| {
            kit::stacked_bar(ui, &[(idle_free_bytes, kit::hue_on(0x34C79A, surface)), (busy_bytes, kit::hue_on(0x9CA3AF, surface))], 7.0);
        });
        kit::stat_rail(ui, &[
            ("闲置构建总数", format_bytes(total_bytes), IconName::Package),
            ("推荐可清", format_bytes(rec_bytes), IconName::Check),
            ("当前已选", format_bytes(selected_bytes), IconName::Layers),
        ]);

        ui.row().w_fill().justify_between().items_center().py(4).children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                let mut t_idx = match app.zombie_min_idle_days {
                    0..=30 => 0usize, 31..=60 => 1, 61..=90 => 2, _ => 3,
                };
                ui.tabs(&mut t_idx, &[(0usize, "≥30天"), (1, "≥60天"), (2, "≥90天"), (3, "≥180天")]);
                app.zombie_min_idle_days = match t_idx { 0 => 30, 1 => 60, 2 => 90, _ => 180 };
                ui.checkbox(&mut app.zombie_only_recommended, "只看推荐");
            });
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("勾选推荐").small().outline().disabled(app.zombie_items.is_empty()).clicked() { pick_rec = true; }
                if ui.button("全不选").small().ghost().disabled(app.zombie_checked.is_empty()).clicked() { pick_none = true; }
            });
        });

        ui.row().w_fill().gap(8).items_center().py(2).children(|ui| {
            ui.text_input(&mut app.zombie_search).placeholder("搜项目名…").icon(IconName::Search).w(170);
            ui.text_input(&mut app.zombie_roots_input).placeholder("自定义代码目录（留空自动找常见目录）").w_fill();
            if ui.button("选择").small().ghost().disabled(app.zombie_loading).clicked() {
                ui.show_file_dialog("fxclear_zombie_dir_pick", cpui::FileDialog::open_folder().title("选择要查找闲置工程的项目目录"));
            }
        });

        let n_checked = app.zombie_checked.iter().filter(|id| app.zombie_items.iter().any(|i| &i.id == *id && !i.protected_busy)).count();
        crate::views::shell::foundation_beam(ui, |ui| {
            ui.text(format!("已选 {} 项 · {}", n_checked, format_bytes(selected_bytes))).text_size(14).font_medium().w_fill();
            let mut mv = app.zombie_mode_idx;
            ui.tabs(&mut mv, &[(0usize, "保险箱暂存"), (1, "废纸篓"), (2, "彻底删除")]);
            app.zombie_mode_idx = mv;
            if ui.button(format!("清理所选 ({})", n_checked)).primary().disabled(n_checked == 0 || app.exec_running).clicked() {
                submit_clean = true;
            }
        });

        if app.zombie_loading {
            ui.row().w_fill().gap(8).items_center().py(4).children(|ui| {
                ui.spinner();
                let mc = ui.theme().muted_foreground;
                ui.text(&app.zombie_stage).text_size(12).text_color(mc).w_fill().truncate();
            });
        }

        let q = app.zombie_search.trim().to_lowercase();
        let only_rec = app.zombie_only_recommended;
        let min_idle = app.zombie_min_idle_days as u64;
        let mut filtered: Vec<ZombieBuildDir> = app.zombie_items.iter().filter(|it| {
            if only_rec && (it.protected_busy || it.idle_days < min_idle) { return false; }
            if q.is_empty() { return true; }
            it.project_name.to_lowercase().contains(&q) || it.build_path.to_lowercase().contains(&q) || it.kind.label().to_lowercase().contains(&q)
        }).cloned().collect();
        filtered.sort_by(|a, b| a.protected_busy.cmp(&b.protected_busy).then(b.size_bytes.cmp(&a.size_bytes)));

        bay_container(ui, |ui| {
            ui.column().w_fill().px(0).pt(0).gap(3).children(|ui| {
                if filtered.is_empty() && !app.zombie_loading {
                    let mc = ui.theme().muted_foreground;
                    ui.text(if app.zombie_items.is_empty() { "没有发现闲置构建目录" } else { "没有匹配当前筛选的项目" }).text_size(13).text_color(mc);
                }
                for it in filtered.iter().take(300) {
                    let id = it.id.clone();
                    let mut chk = app.zombie_checked.contains(&id);
                    let disabled = it.protected_busy || app.exec_running;
                    let row_key = format!("zom:{}", it.id);
                    let dir_short = it.build_path.rsplit('/').next().unwrap_or("build");
                    let title = format!("{} · {}", it.project_name, dir_short);
                    let idle_txt = if it.idle_days == 0 { "近期活跃".to_string() } else { format!("闲置 {} 天", it.idle_days) };
                    let detail_full = if is_busy_text(&it) {
                        format!("{}（{}）", it.busy_reason, it.kind.rebuild_hint())
                    } else {
                        format!("{} · 下次进入项目可重建。", it.kind.rebuild_hint())
                    };
                    let (badge_txt, badge_tone): (String, u8) = if it.protected_busy {
                        ("使用中·加锁".to_string(), 2)
                    } else {
                        (idle_txt, if it.idle_days >= 90 { 2 } else { 1 })
                    };
                    let spec = RowSpec::new(IconName::Package, kind_color(&it.kind, surface), &title)
                        .badge(&badge_txt, badge_tone)
                        .size(format_bytes(it.size_bytes))
                        .detail(&detail_full, Some(&it.build_path));

                    ui.column().w_fill().disabled(disabled).children(|ui| {
                        kit::info_row(ui, &row_key, &mut app.expanded_rows, &mut chk, true, &spec);
                    });
                    if !disabled {
                        if chk { app.zombie_checked.insert(id); } else { app.zombie_checked.remove(&id); }
                    }
                }
            });
        });
    });

    if do_cancel_scan {
        app.zombie_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if do_rescan {
        app.zombie_loading = false;
        app.start_zombie_scan();
    }
    if pick_rec {
        app.zombie_checked = pick_recommended_zombies(&app.zombie_items, app.zombie_min_idle_days as u64);
    }
    if pick_none {
        app.zombie_checked.clear();
    }
    if let Some(paths) = ui.file_dialog_result("fxclear_zombie_dir_pick") {
        if let Some(first) = paths.first() {
            let ps = first.to_string_lossy().to_string();
            if app.zombie_roots_input.trim().is_empty() { app.zombie_roots_input = ps; }
            else if !app.zombie_roots_input.contains(&ps) { app.zombie_roots_input = format!("{}, {}", app.zombie_roots_input, ps); }
            app.zombie_loading = false;
            app.start_zombie_scan();
        }
    }
    if submit_clean {
        submit_zombie_clean(app);
    }
}

fn is_busy_text(it: &ZombieBuildDir) -> bool {
    it.protected_busy && !it.busy_reason.is_empty()
}

fn submit_zombie_clean(app: &mut FxClearApp) {
    let mut planned = Vec::new();
    let mut est = 0u64;
    for it in &app.zombie_items {
        if !it.protected_busy && app.zombie_checked.contains(&it.id) {
            est = est.saturating_add(it.size_bytes);
            planned.push(PlannedItem {
                label: format!("{} / {}", it.project_name, it.build_path.rsplit('/').next().unwrap_or("build")),
                action: RemovalAction::Path(it.build_path.clone()),
                size_bytes: it.size_bytes,
            });
        }
    }
    if planned.is_empty() { return; }
    let n = planned.len();
    let mode = mode_from_idx(app.zombie_mode_idx);
    let warn = if app.zombie_mode_idx == 2 {
        Some("「彻底删除」模式下构建目录将直接永久删除（源码保留，下次构建命令可重新生成但需等待）。".to_string())
    } else { None };
    app.pending_exec = Some(PendingExec {
        kind: ExecKind::CleanZombie,
        history_title: format!("闲置工程构建目录清理（{} 个构建目录）", n),
        dialog_title: format!("确认清理这 {} 个闲置工程构建目录吗？", n),
        mode,
        items: planned,
        terminate_app: None,
        target: None,
        admin_count: 0,
        has_command: false,
        est_bytes: est,
        extra_warning: warn,
    });
    app.open_confirm_now = true;
}
