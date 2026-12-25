use std::collections::HashSet;

use cpui::Ui;
use fxcore::models::{format_bytes, PlannedItem, RemovalAction, RemovalMode};
use fxcore::zombie_projects::ZombieBuildDir;

use crate::state::FxClearApp;
use crate::views::common::shorten_home;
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

/// 内嵌在「开发清理」页的「闲置工程」子模块视图（不再独占侧栏入口、不画大标题与大段说明横幅）
pub fn render_zombie_panel(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.zombie_started && !app.zombie_loading {
        app.start_zombie_scan();
    }

    let mut do_rescan = false;
    let mut do_cancel_scan = false;
    let mut pick_rec = false;
    let mut pick_none = false;
    let mut open_picked_dir: Option<String> = None;
    let mut submit_clean = false;

    // 紧凑统计摘要（一行轻量胶囊，替代笨重的三张大卡）
    let total_bytes: u64 = app.zombie_items.iter().map(|i| i.size_bytes).sum();
    let rec_items = pick_recommended_zombies(&app.zombie_items, app.zombie_min_idle_days as u64);
    let rec_bytes: u64 = app.zombie_items.iter().filter(|i| rec_items.contains(&i.id)).map(|i| i.size_bytes).sum();
    let selected_bytes: u64 = app.zombie_items.iter().filter(|i| app.zombie_checked.contains(&i.id)).map(|i| i.size_bytes).sum();

    ui.row().w_fill().justify_between().items_center().children(|ui| {
        ui.row().gap(10).items_center().children(|ui| {
            ui.text(format!("共 {} 个构建目录 · {}", app.zombie_items.len(), format_bytes(total_bytes))).text_sm().font_semibold();
            ui.text(format!("闲置推荐 {} 个（可省 {}）", rec_items.len(), format_bytes(rec_bytes))).text_sm().muted()
                .tooltip("闲置天数达到当前门槛且未被任何进程使用的目录会自动推荐勾选");
        });
        ui.row().gap(6).items_center().children(|ui| {
            if app.zombie_loading {
                ui.spinner();
                if ui.button("停止").small().outline().clicked() { do_cancel_scan = true; }
            } else if ui.button("重新扫描").icon(cpui::IconName::Refresh).small().outline().disabled(app.exec_running).clicked() {
                do_rescan = true;
            }
        });
    });

    // 门槛、操作与搜索合并为一行，极致紧凑
    ui.row().w_fill().justify_between().items_center().children(|ui| {
        ui.row().gap(8).items_center().children(|ui| {
            ui.text("闲置").text_sm().muted();
            let mut t_idx = match app.zombie_min_idle_days {
                0..=30 => 0usize, 31..=60 => 1, 61..=90 => 2, _ => 3,
            };
            ui.tabs(&mut t_idx, &[(0usize, "≥30天"), (1, "≥60天"), (2, "≥90天"), (3, "≥180天")]);
            app.zombie_min_idle_days = match t_idx { 0 => 30, 1 => 60, 2 => 90, _ => 180 };
            ui.checkbox(&mut app.zombie_only_recommended, "只看推荐");
            if ui.button("勾选推荐").small().outline().disabled(app.zombie_items.is_empty()).clicked() { pick_rec = true; }
            if ui.button("全不选").small().ghost().disabled(app.zombie_checked.is_empty()).clicked() { pick_none = true; }
        });
        ui.text_input(&mut app.zombie_search).placeholder("搜索项目…").icon(cpui::IconName::Search).w(190);
    });
    // 一行短提示 + 悬停详情
    ui.text("正在使用的项目已自动加锁 · 只清构建目录，不动源码与 Git").text_sm().muted()
        .tooltip("被当前终端、IDE 或编译进程占用的项目会标「使用中」且不可勾选；删除后下次用对应命令重新构建即可恢复。");

    // 自定义目录行（默认折叠简洁：输入框 + 选目录 + 扫描）
    ui.row().w_fill().gap(6).items_center().children(|ui| {
        ui.text_input(&mut app.zombie_roots_input).placeholder("自定义目录（多个用逗号分隔；留空自动搜 ~/f-project 等常见代码目录）").w_fill();
        if ui.button("选择").small().ghost().disabled(app.zombie_loading).clicked() {
            ui.show_file_dialog("fxclear_zombie_dir_pick", cpui::FileDialog::open_folder().title("选择要查找闲置工程的项目目录"));
        }
        if ui.button("扫描目录").small().outline().disabled(app.zombie_loading).clicked() { do_rescan = true; }
    });

    // 底部固定的执行条（放在列表上方作为 sticky 顶条，操作一眼可见）→ 放在列表上方，节省底部二次布局
    let n_checked = app.zombie_checked.iter().filter(|id| app.zombie_items.iter().any(|i| &i.id == *id && !i.protected_busy)).count();
    ui.row().w_fill().justify_between().items_center().children(|ui| {
        ui.row().gap(8).items_center().children(|ui| {
            ui.text("方式").text_sm().muted();
            let mut mv = app.zombie_mode_idx;
            ui.tabs(&mut mv, &[(0usize, "保险箱"), (1, "废纸篓"), (2, "彻底删")]);
            app.zombie_mode_idx = mv;
            ui.text(format!("已选 {} 项 · {}", n_checked, format_bytes(selected_bytes))).text_sm().font_semibold();
        });
        if app.exec_running {
            ui.row().gap(6).items_center().children(|ui| { ui.spinner(); ui.text(&app.exec_stage).text_sm().muted(); });
        } else if ui.button(format!("清理所选 ({})", n_checked)).primary().small().disabled(n_checked == 0).clicked() {
            submit_clean = true;
        }
    });

    if app.zombie_loading {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.spinner();
            ui.text(&app.zombie_stage).text_sm().muted().w_fill();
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

    ui.column().w_fill().h_fill().children(|ui| {
        if filtered.is_empty() && !app.zombie_loading {
            ui.row().w_fill().py(20).items_center().justify_center().children(|ui| {
                ui.text(if app.zombie_items.is_empty() { "没有找到闲置构建目录（可点「选择」添加你的代码目录）" } else { "当前筛选下没有匹配项（试试关掉「只看推荐」）" }).text_sm().muted();
            });
        }
        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().gap(6).children(|ui| {
                for it in filtered.iter().take(300) {
                    let id = it.id.clone();
                    let mut chk = app.zombie_checked.contains(&id);
                    let disabled = it.protected_busy || app.exec_running;
                    let mut open_dir = false;
                    let kind_short = zombie_kind_short(&it.kind);
                    let idle_txt = if it.idle_days == 0 { "最近有改动".to_string() } else { format!("闲置 {} 天", it.idle_days) };
                    let rebuild = it.kind.rebuild_hint();
                    let full_path = it.build_path.clone();
                    let busy_reason = it.busy_reason.clone();
                    let is_busy = it.protected_busy;

                    ui.card().w_fill().px(12).py(8).children(|ui| {
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.checkbox(&mut chk, "").disabled(disabled);
                                ui.text(&it.project_name).font_bold().text_size(14).truncate();
                                ui.badge(kind_short);
                                if is_busy {
                                    ui.badge("使用中").warning().tooltip(&busy_reason);
                                } else {
                                    ui.text(idle_txt).text_sm().muted();
                                }
                                ui.spacer();
                                ui.text(format_bytes(it.size_bytes)).font_bold().text_size(14).mono();
                                if ui.button("打开").small().ghost().tooltip("在 Finder 中显示该目录").clicked() { open_dir = true; }
                            });
                            ui.row().w_fill().gap(12).items_center().children(|ui| {
                                ui.text(shorten_home(&it.build_path)).text_sm().mono().muted().w_fill().truncate().tooltip(&full_path);
                                ui.text(rebuild_short(rebuild)).text_sm().muted().tooltip(rebuild);
                            });
                        });
                    });

                    if !disabled && chk != app.zombie_checked.contains(&id) {
                        if chk { app.zombie_checked.insert(id); } else { app.zombie_checked.remove(&id); }
                    }
                    if open_dir { open_picked_dir = Some(it.build_path.clone()); }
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
    if let Some(p) = open_picked_dir {
        let _ = std::process::Command::new("/usr/bin/open").args(["-R", &p]).spawn();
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

fn zombie_kind_short(kind: &fxcore::zombie_projects::BuildKind) -> &'static str {
    use fxcore::zombie_projects::BuildKind as K;
    match kind {
        K::NodeModules => "Node 依赖",
        K::CargoTarget => "Rust",
        K::PythonVenv => "Python",
        K::JavaMavenTarget => "Maven",
        K::JavaGradleBuild => "Gradle",
        K::NextBuild => "Next",
        K::GenericDist => "构建目录",
    }
}

fn rebuild_short(hint: &str) -> String {
    if hint.contains("python -m venv") { return "重建: python -m venv".to_string(); }
    if let Some(cmd) = hint.split_whitespace().find(|w| matches!(*w, "npm" | "pnpm" | "cargo" | "mvn" | "./gradlew" | "next")) {
        let rest: Vec<&str> = hint.split_whitespace().skip_while(|w| w != &cmd).take(2).collect();
        return format!("重建: {}", rest.join(" "));
    }
    "重建: 重新构建".to_string()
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
        Some("你选择了「彻底删除」模式：构建目录将直接永久删除（不可还原，虽然可重新编译但需等待）。建议首次使用选「保险箱暂存」。".to_string())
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

