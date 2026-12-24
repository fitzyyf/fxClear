use std::collections::HashSet;

use cpui::Ui;
use fxcore::dedup_cleaner::{self, DuplicateGroup, KeepPolicy};
use fxcore::models::{format_bytes, PlannedItem, RemovalAction, RemovalMode};

use crate::state::FxClearApp;
use crate::views::common::shorten_home;
use crate::worker::{ExecKind, PendingExec};

fn mode_from_idx(i: usize) -> RemovalMode {
    match i {
        1 => RemovalMode::Trash,
        2 => RemovalMode::Permanent,
        _ => RemovalMode::Vault, // 默认保险箱，可一键还原
    }
}

pub fn render_dedup_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.dup_started && !app.dup_loading {
        app.start_dup_scan();
    }

    let mut do_rescan = false;
    let mut do_cancel = false;
    let mut pick_defaults = false;
    let mut pick_none = false;
    let mut submit_clean = false;
    let mut open_in_finder: Option<String> = None;
    let mut recompute_keep = false;

    ui.column().w_fill().fill().px(20).py(14).gap(10).children(|ui| {
        // 顶栏
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("重复文件清理").font_bold().text_size(21);
                ui.text("按真实内容 SHA-256 找出完全一样的副本（如「文档.zip」和「文档(1).zip」）——每组永远替你留好原件").text_sm().muted();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.dup_loading {
                    ui.spinner();
                    if ui.button("停止扫描").small().outline().clicked() { do_cancel = true; }
                } else if ui.button("重新扫描").icon(cpui::IconName::Refresh).small().primary().disabled(app.exec_running).clicked() {
                    do_rescan = true;
                }
            });
        });

        // 顶部统计卡
        let group_n = app.dup_groups.len();
        let total_files: usize = app.dup_groups.iter().map(|g| g.files.len()).sum();
        let checked_n = app.dup_checked.len();
        let reclaim_total: u64 = app.dup_groups.iter().map(|g| g.reclaimable_bytes()).sum();
        let selected_bytes: u64 = app.dup_groups.iter().flat_map(|g| g.files.iter()).filter(|f| app.dup_checked.contains(&f.path)).map(|f| f.size_bytes).sum();

        ui.row().w_fill().gap(10).children(|ui| {
            dup_stat_card(ui, "重复组数", format!("{} 组", group_n), format!("涉及 {} 个文件", total_files));
            dup_stat_card(ui, "全部最多可省", format_bytes(reclaim_total), "每组至少保留 1 份");
            dup_stat_card(ui, "当前已选副本", format!("{} 个", checked_n), format!("预计省 {}", format_bytes(selected_bytes)));
        });

        ui.alert("判定依据是文件字节内容完全一致（SHA-256 全文终检），而非文件名。硬链接、符号链接、.app 应用包与系统 Library 库已自动跳过；每组保留原件那一份不带勾选框，绝不可能把某份资料的所有副本全删掉。默认先放进保险箱，确认无误再去「清理记录」释放空间。").title("内容级安全保证");

        // 控制栏 1：保留策略 + 最小体积
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text("保留谁").text_sm().font_semibold().muted();
            let mut kidx = app.dup_keep_idx;
            ui.tabs(&mut kidx, &[(0usize, "原版命名优先"), (1, "最新修改优先"), (2, "最早原件优先")]);
            if kidx != app.dup_keep_idx {
                app.dup_keep_idx = kidx;
                recompute_keep = true;
            }
            ui.spacer();
            ui.text("最小体积").text_sm().font_semibold().muted();
            let mut midx = app.dup_min_size_idx;
            ui.tabs(&mut midx, &[(0usize, "≥1MB"), (1, "≥10MB"), (2, "≥50MB"), (3, "≥100KB")]);
            if midx != app.dup_min_size_idx {
                app.dup_min_size_idx = midx;
                do_rescan = true;
            }
        });

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.dup_search).placeholder("搜索重复文件的名字或所在目录…").icon(cpui::IconName::Search).w_fill();
            if ui.button("按默认勾副本").small().outline().disabled(app.dup_groups.is_empty()).clicked() { pick_defaults = true; }
            if ui.button("全不选").small().ghost().disabled(app.dup_checked.is_empty()).clicked() { pick_none = true; }
        });

        // 自定义扫描目录
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.dup_dirs_input).placeholder("扫描范围：默认扫「下载、桌面、文稿」；可输入自定义目录（多个用逗号分隔）").w_fill();
            if ui.button("选择目录").small().ghost().disabled(app.dup_loading).clicked() {
                ui.show_file_dialog("fxclear_dup_dir_pick", cpui::FileDialog::open_folder().title("选择要查重的目录"));
            }
            if ui.button("按范围重扫").small().outline().disabled(app.dup_loading).clicked() { do_rescan = true; }
        });

        // 清理模式 + 按钮
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            let mut mv = app.dup_mode_idx;
            ui.tabs(&mut mv, &[(0usize, "保险箱暂存"), (1, "移到废纸篓"), (2, "彻底删除")]);
            app.dup_mode_idx = mv;
            if app.exec_running {
                ui.row().gap(8).items_center().children(|ui| {
                    ui.spinner();
                    ui.text(&app.exec_stage).text_sm().muted();
                });
            } else if ui.button(format!("清理所选副本 ({})", checked_n)).primary().small().disabled(checked_n == 0).clicked() {
                submit_clean = true;
            }
        });

        if app.dup_loading || !app.dup_stage.is_empty() {
            ui.row().w_fill().bg_muted().rounded_md().px(10).py(6).gap(8).items_center().children(|ui| {
                if app.dup_loading { ui.spinner(); }
                ui.text(&app.dup_stage).text_sm().muted().w_fill().truncate();
            });
        }

        let q = app.dup_search.trim().to_lowercase();
        let shown_groups: Vec<DuplicateGroup> = app.dup_groups.iter().filter(|g| {
            if q.is_empty() { return true; }
            g.files.iter().any(|f| f.name.to_lowercase().contains(&q) || f.path.to_lowercase().contains(&q))
        }).cloned().collect();

        ui.column().w_fill().h_fill().children(|ui| {
            if shown_groups.is_empty() && !app.dup_loading {
                ui.column().w_fill().bg_muted().rounded_md().p(22).gap(6).items_center().children(|ui| {
                    if app.dup_groups.is_empty() {
                        ui.text("在你扫描的目录里没有发现内容完全相同的重复文件，整理得很棒！").font_semibold().text_sm();
                    } else {
                        ui.text("搜索条件下没有匹配的重复文件组，清空搜索框即可看全部").font_semibold().text_sm();
                    }
                });
            }
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    for (g_idx, g) in shown_groups.iter().enumerate() {
                        let card_action = draw_dup_group_card(ui, g_idx, g, &app.dup_checked);
                        match card_action {
                            CardAction::None => {}
                            CardAction::ClearGroup(gid) => {
                                if let Some(grp) = app.dup_groups.iter().find(|x| x.id == gid) {
                                    for f in &grp.files { app.dup_checked.remove(&f.path); }
                                }
                            }
                            CardAction::ToggleFile(path, on) => {
                                if on { app.dup_checked.insert(path); } else { app.dup_checked.remove(&path); }
                            }
                            CardAction::OpenFinder(p) => { open_in_finder = Some(p); }
                        }
                    }
                });
            });
        });
    });

    // 统一兜底过滤：确保最终 checked 集合绝不包含任何保留原件，且每组至少留 1 个存活文件
    app.dup_checked = dedup_cleaner::enforce_at_least_one_survivor(&app.dup_groups, &app.dup_checked);

    if do_cancel {
        app.dup_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if do_rescan {
        app.dup_loading = false;
        app.start_dup_scan();
    }
    if recompute_keep {
        let policy = KeepPolicy::from_index(app.dup_keep_idx);
        dedup_cleaner::reapply_keep_policy(&mut app.dup_groups, policy);
        app.dup_checked = dedup_cleaner::default_selected_dup_paths(&app.dup_groups);
        app.dup_keep_policy_applied = app.dup_keep_idx;
        app.toasts.push(("已按新保留策略重新分配各组的保留原件（无需重新扫描）".into(), 0));
    }
    if pick_defaults {
        app.dup_checked = dedup_cleaner::default_selected_dup_paths(&app.dup_groups);
    }
    if pick_none {
        app.dup_checked.clear();
    }
    if let Some(p) = open_in_finder {
        let _ = std::process::Command::new("/usr/bin/open").args(["-R", &p]).spawn();
    }
    if let Some(paths) = ui.file_dialog_result("fxclear_dup_dir_pick") {
        if let Some(first) = paths.first() {
            let ps = first.to_string_lossy().to_string();
            if app.dup_dirs_input.trim().is_empty() {
                app.dup_dirs_input = ps;
            } else if !app.dup_dirs_input.contains(&ps) {
                app.dup_dirs_input = format!("{}, {}", app.dup_dirs_input, ps);
            }
            app.dup_loading = false;
            app.start_dup_scan();
        }
    }
    if submit_clean {
        submit_dup_clean(app);
    }
}

fn dup_stat_card(ui: &mut Ui<'_>, label: &str, val: String, sub: impl Into<String>) {
    let sub = sub.into();
    let surface = ui.theme().surface;
    let border = ui.theme().border;
    let accent = ui.theme().accent;
    ui.column().w_fill().children(|ui| {
        ui.container(cpui::Style::column().w_fill().bg(surface).border(1, border).rounded(12.0).p(12)).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text(label).text_sm().muted().w_fill();
                ui.text(val).font_bold().text_size(20).text_color(accent).mono().w_fill();
                ui.text(sub).text_sm().muted().w_fill();
            });
        });
    });
}

enum CardAction {
    None,
    ClearGroup(String),
    ToggleFile(String, bool),
    OpenFinder(String),
}

fn draw_dup_group_card(ui: &mut Ui<'_>, idx: usize, g: &DuplicateGroup, checked_set: &HashSet<String>) -> CardAction {
    let mut action = CardAction::None;

    ui.card().w_fill().p(12).gap(6).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text(format!("#{} 重复组", idx + 1)).font_bold().text_sm();
                ui.badge(format!("每份 {}", format_bytes(g.size_bytes))).primary();
                ui.badge(format!("{} 份相同", g.files.len()));
                let sel_in_g = g.files.iter().filter(|f| checked_set.contains(&f.path)).count();
                ui.text(format!("本组已选 {} 份 · 预计省 {}", sel_in_g, format_bytes(sel_in_g as u64 * g.size_bytes))).text_sm().muted();
            });
            if ui.button("本组只留原件").small().ghost().tooltip("取消勾选本组其他所有副本").clicked() {
                action = CardAction::ClearGroup(g.id.clone());
            }
        });

        for (i, f) in g.files.iter().enumerate() {
            ui.column().w_fill().gap(2).pt(4).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    if i == g.keep_index {
                        ui.container(cpui::Style::row().w(78.0).items_center()).children(|ui| {
                            ui.badge("保留原件").success();
                        });
                        ui.text(&f.name).font_semibold().text_sm().truncate().w_fill().tooltip(&f.path);
                    } else {
                        let mut chk = checked_set.contains(&f.path);
                        ui.container(cpui::Style::row().w(78.0).items_center()).children(|ui| {
                            ui.checkbox(&mut chk, "");
                            if chk != checked_set.contains(&f.path) {
                                action = CardAction::ToggleFile(f.path.clone(), chk);
                            }
                        });
                        ui.text(&f.name).text_sm().truncate().w_fill().tooltip(&f.path);
                    }
                    if ui.button("Finder 显示").small().ghost().clicked() {
                        action = CardAction::OpenFinder(f.path.clone());
                    }
                });
                ui.text(format!("目录：{}  ·  修改日期 {}", shorten_home(&f.parent_dir), dedup_cleaner::format_ts_date(f.modified_unix))).text_sm().mono().muted().ml(24.0).w_fill().truncate();
            });
        }
    });
    action
}

fn submit_dup_clean(app: &mut FxClearApp) {
    // 提交前再跑一次保底存活过滤（双保险）
    let safe_checked = dedup_cleaner::enforce_at_least_one_survivor(&app.dup_groups, &app.dup_checked);
    app.dup_checked = safe_checked.clone();

    // 收集磁盘当前仍存在的已选副本（去重、排除目录）
    let mut paths: Vec<String> = app.dup_checked.iter()
        .filter(|p| !std::path::Path::new(p.as_str()).is_dir() && fxcore::models::path_exists(p))
        .cloned().collect();
    paths.sort();
    if paths.is_empty() { return; }

    let mut planned = Vec::new();
    let mut est = 0u64;
    let size_map: std::collections::HashMap<String, u64> = app.dup_groups.iter()
        .flat_map(|g| g.files.iter().map(|f| (f.path.clone(), f.size_bytes))).collect();

    for p in &paths {
        let sz = size_map.get(p).copied().unwrap_or(0);
        est = est.saturating_add(sz);
        let label = std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
        planned.push(PlannedItem { label, action: RemovalAction::Path(p.clone()), size_bytes: sz });
    }

    let n = paths.len();
    let mode = mode_from_idx(app.dup_mode_idx);
    let warn = if app.dup_mode_idx == 2 {
        Some(format!("你选择了「彻底删除」模式！这 {} 个文件将直接永久删除，不进保险箱也不进废纸篓，不可恢复！请确认每组留存的原件确实完好。", n))
    } else if app.dup_mode_idx == 1 {
        Some("文件将移入系统废纸篓；确认无误后需到废纸篓「清倒」才真正释放磁盘空间。".to_string())
    } else {
        Some("本次默认采用最安全的「保险箱暂存」：文件先移入保险箱而非直接消失。你在保险箱中确认原件能正常打开后，去「清理记录」点击保险箱释放才会真正腾出磁盘空间。".to_string())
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
