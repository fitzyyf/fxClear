//! 开发依赖仓库精细瘦身（开发清理的子模块）：只清闲置 N 天以上的依赖包，活跃项目依赖零误伤。

use cpui::{IconName, Ui};
use fxcore::idle_dep_slim::IdleDepDir;
use fxcore::models::{format_bytes, path_exists, PlannedItem, RemovalAction, RemovalMode};

use crate::state::FxClearApp;
use crate::views::kit::{self, RowSpec};
use crate::views::shell::{bay_container, top_beam};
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
    let maven_bytes: u64 = app.dep_slim.items.iter().filter(|i| i.path.contains("/.m2/")).map(|i| i.size_bytes).sum();
    let cargo_bytes = total_bytes.saturating_sub(maven_bytes);
    let surface = ui.theme().surface;

    ui.column().w_fill().h_fill().children(|ui| {
        top_beam(ui, "", "依赖瘦身", "只挑超过设定天数没被编译使用的旧依赖版本，正在写的项目依赖一个不动", |ui| {
            if app.dep_slim.loading {
                ui.spinner();
                if ui.button("停止").small().outline().clicked() { do_cancel = true; }
            } else if ui.button("重新扫描").small().outline().icon(IconName::Refresh).clicked() {
                do_rescan = true;
            }
        });

        // 图形：Maven 与 Cargo 闲置体积构成条
        ui.column().w_fill().px(22).pb(4).children(|ui| {
            kit::stacked_bar(ui, &[
                (maven_bytes, kit::hue_on(0xE09138, surface)),
                (cargo_bytes, kit::hue_on(0x4E9AF5, surface)),
            ], 8.0);
        });
        kit::stat_rail(ui, &[
            ("闲置目录数", format!("{}", app.dep_slim.items.len()), IconName::Database),
            ("闲置总大小", format_bytes(total_bytes), IconName::HardDrive),
            ("已勾选", format_bytes(selected_bytes), IconName::Check),
        ]);

        // 筛选与控制行
        ui.row().w_fill().px(22).py(4).justify_between().items_center().gap(12).children(|ui| {
            ui.row().gap(10).items_center().children(|ui| {
                let mut k_idx = app.dep_slim.kind_idx;
                ui.tabs(&mut k_idx, &[(0usize, "全部仓库"), (1, "Maven"), (2, "Cargo")]);
                if k_idx != app.dep_slim.kind_idx {
                    app.dep_slim.kind_idx = k_idx;
                    do_rescan = true;
                }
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

        if app.dep_slim.loading {
            ui.row().w_fill().px(22).py(4).gap(8).items_center().children(|ui| {
                ui.spinner();
                let mc = ui.theme().muted_foreground;
                ui.text(&app.dep_slim.stage).text_size(13).text_color(mc).w_fill();
            });
        }

        bay_container(ui, |ui| {
            if app.dep_slim.items.is_empty() && !app.dep_slim.loading {
                ui.column().w_fill().py(24).children(|ui| { ui.text("当前门槛下没有发现闲置依赖，仓库很精简 ✓").text_size(14); });
            }
            let items: Vec<IdleDepDir> = app.dep_slim.items.iter().take(600).cloned().collect();
            for d in items {
                let id = d.path.clone();
                let mut chk = app.dep_slim.checked.contains(&id);
                let row_key = format!("dep:{}", d.path);
                let age_s = format!("闲置 {} 天", d.idle_days);
                let meta = if d.path.contains("/.m2/") { "Maven" } else { "Cargo" };
                let detail_text = format!("超过 {} 天未被编译使用；如以后项目需要旧版本，执行一次 mvn / cargo 构建会自动下载。", d.idle_days);
                let spec = RowSpec::new(IconName::Database, kit::hue_on(0xE09138, surface), &d.group_label)
                    .badge(&age_s, 2)
                    .meta(meta)
                    .size(format_bytes(d.size_bytes))
                    .detail(&detail_text, Some(&d.path));
                kit::info_row(ui, &row_key, &mut app.expanded_rows, &mut chk, true, &spec);
                if chk { app.dep_slim.checked.insert(id); } else { app.dep_slim.checked.remove(&id); }
            }
        });

        // 底部清理条（固定在下方）
        let checked_existing: usize = app.dep_slim.checked.iter().filter(|p| path_exists(p)).count();
        crate::views::shell::foundation_beam(ui, |ui| {
            ui.text(format!("已选 {} 项 · {}", checked_existing, format_bytes(selected_bytes))).text_size(14).font_medium().w_fill();
            let mut mv = app.dep_slim.mode_idx;
            ui.tabs(&mut mv, &[(0usize, "保险箱暂存"), (1, "废纸篓"), (2, "彻底删除")]);
            app.dep_slim.mode_idx = mv;
            if ui.button(format!("清理闲置依赖 ({})", checked_existing)).primary().disabled(checked_existing == 0 || app.exec_running).clicked() {
                do_clean = true;
            }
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
                extra_warning: Some("只清理长期未被编译使用的旧依赖版本，正在写的项目依赖完整保留；以后如需旧版本，构建时会自动下载。".into()),
            });
            app.open_confirm_now = true;
        }
    }
}
