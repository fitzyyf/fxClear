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

pub fn render_zombie_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.zombie_started && !app.zombie_loading {
        app.start_zombie_scan();
    }

    let mut do_rescan = false;
    let mut do_cancel_scan = false;
    let mut pick_rec = false;
    let mut pick_none = false;
    let mut open_picked_dir: Option<String> = None;
    let mut submit_clean = false;
    let mut min_idle_changed = false;

    ui.column().w_fill().fill().px(20).py(14).gap(10).children(|ui| {
        // 顶栏
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("闲置工程清理").font_bold().text_size(21);
                ui.text("专清老项目里久未触碰的 node_modules / target / .venv 等构建产物，源码与 Git 仓库绝不动").text_sm().muted();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.zombie_loading {
                    ui.spinner();
                    if ui.button("停止扫描").small().outline().clicked() { do_cancel_scan = true; }
                } else if ui.button("重新扫描").icon(cpui::IconName::Refresh).small().primary().disabled(app.exec_running).clicked() {
                    do_rescan = true;
                }
            });
        });

        // 进度与统计概览
        let total_bytes: u64 = app.zombie_items.iter().map(|i| i.size_bytes).sum();
        let rec_items = pick_recommended_zombies(&app.zombie_items, app.zombie_min_idle_days as u64);
        let rec_bytes: u64 = app.zombie_items.iter().filter(|i| rec_items.contains(&i.id)).map(|i| i.size_bytes).sum();
        let selected_bytes: u64 = app.zombie_items.iter().filter(|i| app.zombie_checked.contains(&i.id)).map(|i| i.size_bytes).sum();

        ui.row().w_fill().gap(10).children(|ui| {
            zombie_stat_card(ui, "发现构建目录", format!("{} 个", app.zombie_items.len()), format!("合计 {}", format_bytes(total_bytes)));
            zombie_stat_card(ui, "推荐闲置可清", format!("{} 个", rec_items.len()), format!("预计省 {}", format_bytes(rec_bytes)));
            zombie_stat_card(ui, "已勾选待清理", format!("{} 个", app.zombie_checked.len()), format!("合计 {}", format_bytes(selected_bytes)));
        });

        // 安全说明横幅
        ui.alert("正在被你当前终端、IDE 或构建进程使用的工程会自动加「正在使用」保护锁且不可勾选；推荐只勾闲置超过阈值的构建目录，下次要用时重新编译安装即可生成。默认放保险箱可还原。").title("三重防误删保护");

        // 筛选与操作栏
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text("闲置门槛").text_sm().font_semibold().muted();
            let mut threshold_idx = match app.zombie_min_idle_days {
                0..=30 => 0usize,
                31..=60 => 1,
                61..=90 => 2,
                _ => 3,
            };
            let cur_t = threshold_idx;
            ui.tabs(&mut threshold_idx, &[(0usize, "闲置≥30天"), (1, "闲置≥60天"), (2, "闲置≥90天"), (3, "闲置≥180天")]);
            if threshold_idx != cur_t {
                min_idle_changed = true;
                app.zombie_min_idle_days = match threshold_idx { 0 => 30, 1 => 60, 2 => 90, _ => 180 };
            }

        });

        // 用独立 bool 字段做过滤（保存在 zombie_only_rec）——改为直接在 app 结构体持有，简化界面逻辑
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.zombie_search).placeholder("搜索项目名或路径，如 sdpp、frontend…").icon(cpui::IconName::Search).w_fill();
            ui.checkbox(&mut app.zombie_only_recommended, "只看推荐闲置项");
            if ui.button("勾选推荐闲置项").small().outline().disabled(app.zombie_items.is_empty()).clicked() { pick_rec = true; }
            if ui.button("全不选").small().ghost().disabled(app.zombie_checked.is_empty()).clicked() { pick_none = true; }
        });

        // 自定义扫描目录
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.zombie_roots_input).placeholder("自定义项目根目录（多个用逗号分隔，留空自动搜 ~/f-project、~/Projects 等常见目录）").w_fill();
            if ui.button("按此目录扫").small().outline().disabled(app.zombie_loading).clicked() { do_rescan = true; }
            if ui.button("加目录…").small().ghost().disabled(app.zombie_loading).clicked() {
                ui.show_file_dialog("fxclear_zombie_dir_pick", cpui::FileDialog::open_folder().title("选择要查找闲置工程的项目目录"));
            }
        });

        // 清理模式与执行条
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            let mut mv = app.zombie_mode_idx;
            ui.tabs(&mut mv, &[(0usize, "保险箱暂存"), (1, "移到废纸篓"), (2, "彻底删除")]);
            app.zombie_mode_idx = mv;
            let n_checked = app.zombie_checked.iter().filter(|id| app.zombie_items.iter().any(|i| &i.id == *id && !i.protected_busy)).count();
            if app.exec_running {
                ui.row().gap(8).items_center().children(|ui| {
                    ui.spinner();
                    ui.text(&app.exec_stage).text_sm().muted();
                });
            } else if ui.button(format!("清理所选 ({} 项)", n_checked)).primary().small().disabled(n_checked == 0).clicked() {
                submit_clean = true;
            }
        });

        if app.zombie_loading {
            ui.row().w_fill().bg_muted().rounded_md().px(10).py(7).gap(8).items_center().children(|ui| {
                ui.spinner();
                ui.text(&app.zombie_stage).text_sm().muted().w_fill();
            });
        }

        // 过滤后的卡片列表
        let q = app.zombie_search.trim().to_lowercase();
        let only_rec = app.zombie_only_recommended;
        let min_idle = app.zombie_min_idle_days as u64;
        let mut filtered: Vec<ZombieBuildDir> = app.zombie_items.iter().filter(|it| {
            if only_rec && (it.protected_busy || it.idle_days < min_idle) { return false; }
            if q.is_empty() { return true; }
            it.project_name.to_lowercase().contains(&q) || it.build_path.to_lowercase().contains(&q) || it.kind.label().to_lowercase().contains(&q)
        }).cloned().collect();
        filtered.sort_by(|a, b| {
            // 非占用优先，占用排最后；同类按大小降序
            a.protected_busy.cmp(&b.protected_busy).then(b.size_bytes.cmp(&a.size_bytes))
        });

        ui.column().w_fill().h_fill().children(|ui| {
            if filtered.is_empty() && !app.zombie_loading {
                ui.column().w_fill().bg_muted().rounded_md().p(22).gap(6).items_center().children(|ui| {
                    ui.text(if app.zombie_items.is_empty() { "暂未发现闲置工程构建目录——可在上方添加你的项目根目录后重新扫描" } else { "当前筛选下没有匹配的闲置构建目录，可取消「只看推荐闲置项」查看全部" }).font_semibold().text_sm();
                });
            }
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    for it in filtered.iter().take(300) {
                        let id = it.id.clone();
                        let mut chk = app.zombie_checked.contains(&id);
                        let disabled = it.protected_busy || app.exec_running;
                        let mut open_dir = false;

                        ui.card().w_fill().px(12).py(10).children(|ui| {
                            ui.column().w_fill().gap(5).children(|ui| {
                                ui.row().w_fill().gap(8).items_center().children(|ui| {
                                    ui.checkbox(&mut chk, "").disabled(disabled);
                                    ui.text(&it.project_name).font_bold().text_size(15).truncate();
                                    ui.badge(it.kind.label());
                                    if it.protected_busy {
                                        ui.badge("正在使用 · 已保护").warning();
                                    } else if it.idle_days >= min_idle {
                                        ui.badge(format!("闲置 {} 天", it.idle_days)).success();
                                    } else {
                                        ui.badge(format!("近期在用 · {} 天前", it.idle_days));
                                    }
                                    ui.spacer();
                                    ui.text(format_bytes(it.size_bytes)).font_bold().text_size(15).mono();
                                    if ui.button("打开目录").small().ghost().tooltip("在 Finder 中查看该构建目录").clicked() { open_dir = true; }
                                });
                                ui.text(shorten_home(&it.build_path)).text_sm().mono().muted().w_fill().truncate().tooltip(&it.build_path);
                                ui.text(format!("所属工程：{} {}", shorten_home(&it.project_root), if it.has_git_repo { "· 受 Git 版本控制保护" } else { "" })).text_sm().muted();
                                if !it.protected_busy {
                                    ui.text(it.kind.rebuild_hint()).text_sm().muted();
                                } else {
                                    let warn_col = ui.theme().warning; ui.text(&it.busy_reason).text_sm().text_color(warn_col);
                                }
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
    });

    if do_cancel_scan {
        app.zombie_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    if do_rescan {
        app.zombie_loading = false;
        app.start_zombie_scan();
    }
    let _ = min_idle_changed;
    if pick_rec {
        app.zombie_checked = pick_recommended_zombies(&app.zombie_items, app.zombie_min_idle_days as u64);
    }
    if pick_none {
        app.zombie_checked.clear();
    }
    if let Some(p) = open_picked_dir {
        let _ = std::process::Command::new("/usr/bin/open").args(["-R", &p]).spawn();
    }
    // 处理「选择目录」对话框返回
    if let Some(paths) = ui.file_dialog_result("fxclear_zombie_dir_pick") {
        if let Some(first) = paths.first() {
            let ps = first.to_string_lossy().to_string();
            if app.zombie_roots_input.trim().is_empty() {
                app.zombie_roots_input = ps;
            } else if !app.zombie_roots_input.contains(&ps) {
                app.zombie_roots_input = format!("{}, {}", app.zombie_roots_input, ps);
            }
            app.zombie_loading = false;
            app.start_zombie_scan();
        }
    }
    if submit_clean {
        submit_zombie_clean(app);
    }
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

fn zombie_stat_card(ui: &mut Ui<'_>, label: &str, val: String, sub: String) {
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
