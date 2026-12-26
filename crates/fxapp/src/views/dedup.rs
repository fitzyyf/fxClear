use std::collections::HashSet;

use cpui::{IconName, Ui};
use fxcore::dedup_cleaner::{self, DuplicateGroup, KeepPolicy};
use fxcore::models::{format_bytes, PlannedItem, RemovalAction, RemovalMode};

use crate::state::FxClearApp;
use crate::views::common::shorten_home;
use crate::views::kit::{self, RowSpec};
use crate::worker::{ExecKind, PendingExec};

fn mode_from_idx(i: usize) -> RemovalMode {
    match i {
        1 => RemovalMode::Trash,
        2 => RemovalMode::Permanent,
        _ => RemovalMode::Vault,
    }
}

pub fn render_dedup_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.dedup.started && !app.dedup.loading {
        app.start_dup_scan();
    }

    let mut do_rescan = false;
    let mut do_cancel = false;
    let mut pick_defaults = false;
    let mut pick_none = false;
    let mut submit_clean = false;
    let mut recompute_keep = false;

    let group_n = app.dedup.groups.len();
    let total_files: usize = app.dedup.groups.iter().map(|g| g.files.len()).sum();
    let checked_n = app.dedup.checked.len();
    let reclaim_total: u64 = app.dedup.groups.iter().map(|g| g.reclaimable_bytes()).sum();
    let selected_bytes: u64 = app.dedup.groups.iter().flat_map(|g| g.files.iter()).filter(|f| app.dedup.checked.contains(&f.path)).map(|f| f.size_bytes).sum();
    let keep_exact_bytes: u64 = app.dedup.groups.iter().map(|g| g.files.get(g.keep_index).map(|f| f.size_bytes).unwrap_or(g.size_bytes)).sum();
    let surface = ui.theme().surface;

    ui.column().w_fill().h_fill().gap(0).children(|ui| {
        ui.row().w_fill().px(22).pt(14).pb(6).justify_between().items_center().children(|ui| {
            ui.row().items_center().gap(12).children(|ui| {
                ui.text("重复文件").font_bold().text_size(20).line_height(26);
                ui.badge("只留一份").success();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.dedup.loading {
                    ui.spinner();
                    if ui.button("停止").small().outline().clicked() { do_cancel = true; }
                } else if ui.button("重新扫描").icon(IconName::Refresh).small().outline().disabled(app.exec_running).clicked() {
                    do_rescan = true;
                }
            });
        });

        // 图形：原件保留 vs 可回收副本占比堆叠条
        ui.column().w_fill().px(22).pb(4).children(|ui| {
            kit::stacked_bar(ui, &[(keep_exact_bytes, kit::hue_on(0x34C79A, surface)), (reclaim_total, kit::hue_on(0xE09138, surface))], 8.0);
        });
        kit::stat_rail(ui, &[
            ("重复组数", format!("{group_n} 组/{total_files} 份"), IconName::Layers),
            ("可去重释放", format_bytes(reclaim_total), IconName::Eraser),
            ("当前已选副本", format!("{checked_n} 份 · {}", format_bytes(selected_bytes)), IconName::Check),
        ]);

        ui.column().w_fill().px(22).gap(6).py(4).children(|ui| {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.row().gap(8).items_center().children(|ui| {
                    let mut kidx = app.dedup.keep_idx;
                    ui.tabs(&mut kidx, &[(0usize, "留原名"), (1, "留最新"), (2, "留最早")]);
                    if kidx != app.dedup.keep_idx {
                        app.dedup.keep_idx = kidx;
                        recompute_keep = true;
                    }
                    let mut midx = app.dedup.min_size_idx;
                    ui.tabs(&mut midx, &[(0usize, "≥1MB"), (1, "≥10MB"), (2, "≥50MB"), (3, "≥100KB")]);
                    if midx != app.dedup.min_size_idx {
                        app.dedup.min_size_idx = midx;
                        do_rescan = true;
                    }
                });
                ui.row().gap(6).children(|ui| {
                    if ui.button("推荐勾选").small().outline().disabled(app.dedup.groups.is_empty()).clicked() { pick_defaults = true; }
                    if ui.button("全不选").small().ghost().disabled(app.dedup.checked.is_empty()).clicked() { pick_none = true; }
                });
            });
            // min_size 变化单独检测（用固定快照比较避免上面的自比较失效）
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text_input(&mut app.dedup.search).placeholder("搜索文件名或目录…").icon(IconName::Search).w(220);
                ui.text_input(&mut app.dedup.dirs_input).placeholder("扫描目录（默认下载/桌面/文稿）").w_fill();
                if ui.button("选目录").small().ghost().disabled(app.dedup.loading).clicked() {
                    ui.show_file_dialog("fxclear_dup_dir_pick", cpui::FileDialog::open_folder().title("选择要查重的目录"));
                }
            });
        });

        crate::views::shell::foundation_beam(ui, |ui| {
            ui.text(format!("已选 {} 份 · 可省 {}", checked_n, format_bytes(selected_bytes))).text_size(14).font_medium().w_fill();
            let mut mv = app.dedup.mode_idx;
            ui.tabs(&mut mv, &[(0usize, "保险箱暂存"), (1, "废纸篓"), (2, "彻底删除")]);
            app.dedup.mode_idx = mv;
            if ui.button(format!("清理所选副本 ({})", checked_n)).primary().disabled(checked_n == 0 || app.exec_running).clicked() {
                submit_clean = true;
            }
        });

        if app.dedup.loading {
            ui.row().w_fill().px(24).py(4).gap(8).items_center().children(|ui| {
                ui.spinner();
                let mc = ui.theme().muted_foreground;
                ui.text(&app.dedup.stage).text_size(12).text_color(mc).w_fill().truncate();
            });
        }

        let q = app.dedup.search.trim().to_lowercase();
        let shown_groups: Vec<DuplicateGroup> = app.dedup.groups.iter().filter(|g| {
            if q.is_empty() { return true; }
            g.files.iter().any(|f| f.name.to_lowercase().contains(&q) || f.path.to_lowercase().contains(&q))
        }).cloned().collect();

        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().px(20).pt(4).pb(20).gap(10).children(|ui| {
                if shown_groups.is_empty() && !app.dedup.loading {
                    ui.column().w_fill().py(28).items_center().children(|ui| {
                        let ac = ui.theme().accent;
                        ui.icon(IconName::Sparkle).size(26).text_color(ac);
                        ui.text(if app.dedup.groups.is_empty() { "这些目录里没有重复文件" } else { "没有匹配搜索词的文件" }).text_size(14).mt(8);
                    });
                }
                for g in shown_groups {
                    draw_dup_group_clean(ui, &g, &mut app.dedup.checked, &mut app.expanded_rows);
                }
            });
        });
    });

    // 安全红线：确保 checked 绝不包含任何保留原件，每组至少留 1 份存活文件
    app.dedup.checked = dedup_cleaner::enforce_at_least_one_survivor(&app.dedup.groups, &app.dedup.checked);

    if do_cancel {
        app.dedup.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if do_rescan {
        app.dedup.loading = false;
        app.start_dup_scan();
    }
    if recompute_keep {
        let policy = KeepPolicy::from_index(app.dedup.keep_idx);
        dedup_cleaner::reapply_keep_policy(&mut app.dedup.groups, policy);
        app.dedup.checked = dedup_cleaner::default_selected_dup_paths(&app.dedup.groups);
        app.dedup.keep_policy_applied = app.dedup.keep_idx;
        app.toasts.push(("已按新保留策略重新分配保留原件".into(), 0));
    }
    if pick_defaults {
        app.dedup.checked = dedup_cleaner::default_selected_dup_paths(&app.dedup.groups);
    }
    if pick_none {
        app.dedup.checked.clear();
    }
    if let Some(paths) = ui.file_dialog_result("fxclear_dup_dir_pick") {
        if let Some(first) = paths.first() {
            let ps = first.to_string_lossy().to_string();
            if app.dedup.dirs_input.trim().is_empty() {
                app.dedup.dirs_input = ps;
            } else if !app.dedup.dirs_input.contains(&ps) {
                app.dedup.dirs_input = format!("{}, {}", app.dedup.dirs_input, ps);
            }
            app.dedup.loading = false;
            app.start_dup_scan();
        }
    }
    if submit_clean {
        submit_dup_clean(app);
    }
}

fn draw_dup_group_clean(ui: &mut Ui<'_>, g: &DuplicateGroup, checked: &mut HashSet<String>, expanded: &mut HashSet<String>) {
    let surface = ui.theme().surface;
    let sel_in_g = g.files.iter().filter(|f| checked.contains(&f.path)).count();
    let mut clear_grp = false;
    let mut toggles: Vec<(String, bool)> = Vec::new();

    ui.column().w_fill().bg(surface).rounded(14.0).px(12).py(8).gap(4).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().items_center().gap(8).children(|ui| {
                ui.badge(format!("{} 份相同", g.files.len()));
                ui.text(format!("单份 {}", format_bytes(g.size_bytes))).text_size(13).font_medium();
                if sel_in_g > 0 {
                    let mc = ui.theme().muted_foreground;
                    ui.text(format!("已选 {} 份 · 省 {}", sel_in_g, format_bytes(sel_in_g as u64 * g.size_bytes))).text_size(12).text_color(mc);
                }
            });
            if ui.button("只留原件").small().ghost().tooltip("取消勾选本组其他副本").clicked() {
                clear_grp = true;
            }
        });

        for (i, f) in g.files.iter().enumerate() {
            let is_keep = i == g.keep_index;
            let mut chk = checked.contains(&f.path);
            let row_key = format!("dedup:{}", f.path);
            let detail_txt = format!("目录：{}\n修改时间：{}", shorten_home(&f.parent_dir), dedup_cleaner::format_ts_date(f.modified_unix));
            let spec = if is_keep {
                RowSpec::new(IconName::Check, kit::hue_on(0x2FBF8F, surface), &f.name)
                    .badge("保留原件", 0)
                    .size(format_bytes(f.size_bytes))
                    .detail(&detail_txt, Some(&f.path))
            } else {
                RowSpec::new(IconName::FileSearch, kit::hue_on(0xE09138, surface), &f.name)
                    .size(format_bytes(f.size_bytes))
                    .detail(&detail_txt, Some(&f.path))
            };
            kit::info_row(ui, &row_key, expanded, &mut chk, !is_keep, &spec);
            if !is_keep && chk != checked.contains(&f.path) {
                toggles.push((f.path.clone(), chk));
            }
        }
    });

    if clear_grp {
        for f in &g.files { checked.remove(&f.path); }
    }
    for (p, on) in toggles {
        if on { checked.insert(p); } else { checked.remove(&p); }
    }
}

fn submit_dup_clean(app: &mut FxClearApp) {
    let safe_checked = dedup_cleaner::enforce_at_least_one_survivor(&app.dedup.groups, &app.dedup.checked);
    app.dedup.checked = safe_checked.clone();

    let mut paths: Vec<String> = app.dedup.checked.iter()
        .filter(|p| !std::path::Path::new(p.as_str()).is_dir() && fxcore::models::path_exists(p))
        .cloned().collect();
    paths.sort();
    if paths.is_empty() { return; }

    let mut planned = Vec::new();
    let mut est = 0u64;
    let size_map: std::collections::HashMap<String, u64> = app.dedup.groups.iter()
        .flat_map(|g| g.files.iter().map(|f| (f.path.clone(), f.size_bytes))).collect();

    for p in &paths {
        let sz = size_map.get(p).copied().unwrap_or(0);
        est = est.saturating_add(sz);
        let label = std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
        planned.push(PlannedItem { label, action: RemovalAction::Path(p.clone()), size_bytes: sz });
    }

    let n = paths.len();
    let mode = mode_from_idx(app.dedup.mode_idx);
    let warn = if app.dedup.mode_idx == 2 {
        Some("「彻底删除」模式下副本直接永久删除（每组保留原件不动），不可恢复。".to_string())
    } else if app.dedup.mode_idx == 1 {
        Some("副本移入废纸篓，清倒废纸篓后才真正释放空间；保留的原件不动。".to_string())
    } else {
        Some("默认采用最安全的「保险箱暂存」：文件先放进保险箱可一键还原，确认原件完好后释放才腾出空间。".to_string())
    };

    app.pending_exec = Some(PendingExec {
        kind: ExecKind::CleanDedup,
        history_title: format!("重复文件副本清理（{} 个文件）", n),
        dialog_title: format!("确认清理这 {} 个重复文件副本吗？", n),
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
