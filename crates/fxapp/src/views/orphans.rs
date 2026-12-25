//! 孤儿残留页（从零重写 · 单一列表数据源 · 单一勾选集 · 单次确认弹窗）
//!
//! 文件残留、pkg 隐藏残留、pkg 死回执、Dock 失效图标全部统一是 `OrphanItem`（由 `action` 区分执行方式），
//! 按所属软件家族归堆展示，不再为不同类型单独堆卡片与按钮。

use std::collections::BTreeMap;

use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, OrphanItem, RemovalAction};

use crate::state::FxClearApp;
use crate::views::common::{fmt_time_ago, mode_from_index, shorten_home};
use crate::worker::{ExecKind, PendingExec};

pub fn render_orphans_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if app.orphan_view.items.is_empty() && !app.orphan_view.scanning && !app.orphan_view.started {
        app.start_orphan_scan();
    }

    let mut do_pick_rec = false;
    let mut do_clear = false;
    let mut do_submit = false;
    let mut go_excavate = false;
    let mut peek_target: Option<OrphanItem> = None;
    let mut reveal_path: Option<String> = None;

    ui.column().w_fill().fill().px(16).py(14).gap(10).children(|ui| {
        // 标题行
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("孤儿残留 · 软件卸载后的遗留痕迹").font_bold().text_size(18);
                ui.text("已卸载软件的文件、隐藏驱动、安装账本与 Dock 问号图标，一次归堆看清再清理").text_sm().muted();
            });
            if ui.button("重新扫描").icon(IconName::Refresh).small().outline().disabled(app.orphan_view.scanning || app.orphan_view.excavating).clicked() {
                app.orphan_view.excavate_active = false;
                app.start_orphan_scan();
            }
        });

        // 点名挖掘卡
        ui.card().w_fill().p(10).gap(6).children(|ui| {
            if app.orphan_view.excavate_active {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text(format!("正在查看「{}」的挖掘结果", app.orphan_view.excavate_kw)).text_sm().font_semibold();
                    if ui.button("返回完整扫描列表").small().outline().clicked() {
                        app.orphan_view.excavate_active = false;
                        if app.orphan_view.items.is_empty() { app.start_orphan_scan(); }
                    }
                });
            }
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                let submitted = ui.text_input(&mut app.orphan_view.excavate_kw).placeholder("点名挖掘：输入卸载过的软件名，如 Sketch / 钉钉 / Postman").icon(IconName::Search).w_fill().submitted();
                if ui.button("挖掘它的遗留痕迹").small().primary().disabled(app.orphan_view.excavating || app.orphan_view.excavate_kw.trim().chars().count() < 2).clicked() || (submitted && !app.orphan_view.excavating) {
                    go_excavate = true;
                }
                if app.orphan_view.excavating && ui.button("取消").small().outline().clicked() {
                    app.orphan_view.excavate_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            });
            if app.orphan_view.excavating {
                ui.row().w_fill().gap(8).items_center().children(|ui| { ui.spinner(); ui.text(&app.orphan_view.excavate_stage).text_sm().muted().w_fill(); });
            }
        });

        // 数据源：挖掘模式 or 完整扫描列表
        let source_items: Vec<OrphanItem> = if app.orphan_view.excavate_active { app.orphan_view.excavate_items.clone() } else { app.orphan_view.items.clone() };

        // 工具行 1：勾选操作 + 结果过滤
        let src_empty = source_items.is_empty();
        ui.row().w_fill().justify_between().items_center().gap(8).children(|ui| {
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("勾选推荐删").small().primary().disabled(app.orphan_view.scanning || app.exec_running || src_empty).clicked() {
                    do_pick_rec = true;
                }
                if ui.button("清空勾选").small().ghost().disabled(app.orphan_view.checked.is_empty()).clicked() {
                    do_clear = true;
                }
            });
            ui.text_input(&mut app.orphan_view.search).placeholder("在结果中过滤…").icon(IconName::Search).w(210);
        });

        // 工具行 2：显示活跃/拿不准开关 + 数量摘要
        let mut show_uncertain = app.history_open.contains("orphan_show_uncertain");
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            let before = show_uncertain;
            ui.checkbox(&mut show_uncertain, "显示「近期仍活跃/拿不准」的项目");
            if before != show_uncertain {
                if show_uncertain { app.history_open.insert("orphan_show_uncertain".into()); } else { app.history_open.remove("orphan_show_uncertain"); }
            }
            let v0 = source_items.iter().filter(|i| i.verdict == 0).count();
            let v1 = source_items.iter().filter(|i| i.verdict == 1).count();
            ui.text(format!("推荐清理 {} 项 · 核对后再删 {} 项", v0, v1)).text_sm().muted();
        });

        if do_pick_rec {
            for it in &source_items {
                if it.verdict == 0 { app.orphan_view.checked.insert(it.id.clone()); }
            }
        }
        if do_clear { app.orphan_view.checked.clear(); }

        if app.orphan_view.scanning && !app.orphan_view.excavate_active {
            ui.row().w_fill().gap(8).items_center().children(|ui| { ui.spinner(); ui.text(&app.orphan_view.stage).text_sm().muted().w_fill().truncate(); });
        }

        // 按软件家族分组
        let mut groups: BTreeMap<String, Vec<OrphanItem>> = BTreeMap::new();
        let q = app.orphan_view.search.trim().to_lowercase();
        for it in &source_items {
            if !show_uncertain && it.verdict == 2 { continue; }
            if !q.is_empty()
                && !it.plain_source.to_lowercase().contains(&q)
                && !it.plain_what.to_lowercase().contains(&q)
                && !it.path.to_lowercase().contains(&q)
                && !it.name.to_lowercase().contains(&q)
            { continue; }
            groups.entry(it.plain_source.clone()).or_default().push(it.clone());
        }
        let mut ordered: Vec<(String, Vec<OrphanItem>)> = groups.into_iter().collect();
        ordered.sort_by(|a, b| {
            let va = a.1.iter().filter(|i| i.verdict == 0).count();
            let vb = b.1.iter().filter(|i| i.verdict == 0).count();
            vb.cmp(&va).then(b.1.len().cmp(&a.1.len()))
        });


        ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
            if ordered.is_empty() && !app.orphan_view.scanning && !app.orphan_view.excavating {
                ui.row().w_fill().py(20).justify_center().children(|ui| {
                    ui.text(if source_items.is_empty() {
                        "没有找到已卸载软件的残留。如果你有记得卸载过的软件名，可以直接在上面点名挖掘。"
                    } else {
                        "当前过滤条件下没有显示的项目——可勾选上方「显示近期仍活跃/拿不准的项目」查看。"
                    }).muted().line_clamp(2);
                });
            }

            for (family, items) in ordered {
                let fsize: u64 = items.iter().map(|i| i.size_bytes).sum();
                let all_checked = items.iter().all(|i| app.orphan_view.checked.contains(&i.id));
                let mut fam_cb = all_checked;
                let mut fam_toggled = false;
                let v0 = items.iter().filter(|i| i.verdict == 0).count();
                let is_open = app.orphan_view.family_open.contains(&family);
                let mut kinds: Vec<String> = Vec::new();
                for it in &items {
                    if !kinds.contains(&it.kind_label) { kinds.push(it.kind_label.clone()); }
                }
                let summary = format!("包含 {} 等 {} 处遗留", kinds.iter().take(3).cloned().collect::<Vec<_>>().join("、"), items.len());

                ui.card().w_fill().px(12).py(10).gap(6).children(|ui| {
                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        if ui.checkbox(&mut fam_cb, "").tooltip("勾选/取消这一组全部遗留").clicked() { fam_toggled = true; }
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(&family).font_bold().text_size(15).w_fill().truncate();
                                if v0 > 0 { ui.badge(format!("推荐清理 {v0}")).success(); }
                            });
                            ui.text(summary).text_sm().muted().truncate();
                        });
                        ui.column().w(100).items_end().children(|ui| {
                            ui.text(format_bytes(fsize)).font_semibold().text_sm().mono();
                            if fsize == 0 { ui.text("账本/图标类").text_sm().muted(); }
                        });
                    });
                    ui.row().w_fill().justify_end().children(|ui| {
                        let txt = if is_open { "收起明细".to_string() } else { format!("展开明细 ({})", items.len()) };
                        if ui.button(txt).small().outline().clicked() {
                            if is_open { app.orphan_view.family_open.remove(&family); } else { app.orphan_view.family_open.insert(family.clone()); }
                        }
                    });

                    if is_open {
                        ui.column().w_fill().gap(6).pt(4).children(|ui| {
                            ui.separator();
                            for it in &items {
                                draw_item_row(app, ui, it, &mut peek_target, &mut reveal_path);
                            }
                        });
                    }
                });

                if fam_toggled {
                    for it in &items {
                        if fam_cb { app.orphan_view.checked.insert(it.id.clone()); } else { app.orphan_view.checked.remove(&it.id); }
                    }
                }
            }
        });

        // 底部固定操作栏
        let selected: Vec<OrphanItem> = if app.orphan_view.excavate_active {
            app.orphan_view.excavate_items.iter().filter(|i| app.orphan_view.checked.contains(&i.id)).cloned().collect()
        } else {
            app.orphan_view.items.iter().filter(|i| app.orphan_view.checked.contains(&i.id)).cloned().collect()
        };
        let est: u64 = selected.iter().map(|i| i.size_bytes).sum();
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text(format!("已选 {} 项 · 涉及大小约 {}", selected.len(), format_bytes(est))).text_sm().font_semibold();
                ui.text(if app.orphan_view.mode_idx == 0 { "文件先放保险箱可随时还原（账本与 Dock 图标走各自官方通道清理）" }
                        else if app.orphan_view.mode_idx == 1 { "文件移入废纸篓（含需管理员权限的文件，绝不直接删除）" }
                        else { "文件将永久删除不可恢复" }).text_sm().muted().line_clamp(1);
            });
            ui.tabs(&mut app.orphan_view.mode_idx, &[(0usize, "保险箱"), (1, "废纸篓"), (2, "彻底删")]);
            if ui.button("清理勾选的残留").primary().small().disabled(selected.is_empty() || app.exec_running || app.orphan_view.scanning).clicked() {
                do_submit = true;
            }
        });
    });

    if go_excavate { app.start_excavate(); }

    if do_submit {
        let selected: Vec<OrphanItem> = if app.orphan_view.excavate_active {
            app.orphan_view.excavate_items.iter().filter(|i| app.orphan_view.checked.contains(&i.id)).cloned().collect()
        } else {
            app.orphan_view.items.iter().filter(|i| app.orphan_view.checked.contains(&i.id)).cloned().collect()
        };
        let planned: Vec<_> = selected.iter().map(fxcore::removal::planned_from_orphan).collect();
        let est: u64 = selected.iter().map(|i| i.size_bytes).sum();
        let mode = mode_from_index(app.orphan_view.mode_idx);
        app.pending_exec = Some(PendingExec {
            kind: ExecKind::CleanOrphans,
            history_title: format!("孤儿残留清理（{} 项）", selected.len()),
            dialog_title: format!("确认处理勾选的 {} 项遗留痕迹？", selected.len()),
            mode,
            items: planned,
            terminate_app: None,
            target: None,
            admin_count: selected.iter().filter(|i| i.needs_admin).count(),
            has_command: false,
            est_bytes: est,
            extra_warning: Some("文件按你选的方式处理；安装回执使用系统官方 pkgutil --forget 安全注销；Dock 图标只移除失效磁贴（如涉及系统项会弹 1 次密码框）。".into()),
        });
        app.open_confirm_now = true;
    }

    draw_peek_dialog(app, ui, peek_target, reveal_path);
}

fn draw_item_row(
    app: &mut FxClearApp,
    ui: &mut Ui<'_>,
    it: &OrphanItem,
    peek_out: &mut Option<OrphanItem>,
    reveal_out: &mut Option<String>,
) {
    let is_path_item = matches!(&it.action, RemovalAction::Path(_));
    let type_badge = match &it.action {
        RemovalAction::PkgutilForget(_) => Some(("安装账本", 1)),
        RemovalAction::DockRemove(_) => Some(("Dock 图标", 2)),
        _ => None,
    };
    let mut c = app.orphan_view.checked.contains(&it.id);
    let orig = c;
    let iid = it.id.clone();
    let it_c = it.clone();
    let path_c = it.path.clone();

    ui.column().w_fill().bg_muted().rounded_md().p(8).gap(3).children(|ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.checkbox(&mut c, "");
            ui.text(&it.name).font_medium().text_sm().w_fill().truncate();
            if let Some((txt, tone)) = type_badge {
                if tone == 1 { ui.badge(txt).warning(); } else { ui.badge(txt).primary(); }
            } else if it.verdict == 0 {
                ui.badge("推荐删").success();
            } else {
                ui.badge("看看再删").primary();
            }
        });
        ui.text(&it.plain_what).text_sm().w_fill();
        if is_path_item {
            let loc_s = if it.last_modified_ts > 0 { format!("{} · 最后活动 {}", shorten_home(&it.path), fmt_time_ago(it.last_modified_ts)) } else { shorten_home(&it.path) };
            ui.text(loc_s).text_sm().muted().mono().truncate();
            ui.row().w_fill().justify_end().gap(6).children(|ui| {
                if ui.button("看看里面").small().outline().clicked() { *peek_out = Some(it_c.clone()); }
                if ui.button("在文件夹显示").small().ghost().clicked() { *reveal_out = Some(path_c.clone()); }
            });
        }
    });
    if c != orig {
        if c { app.orphan_view.checked.insert(iid); } else { app.orphan_view.checked.remove(&iid); }
    }
}

fn draw_peek_dialog(app: &mut FxClearApp, ui: &mut Ui<'_>, peek_target: Option<OrphanItem>, reveal_path: Option<String>) {
    if let Some(p) = reveal_path {
        fxcore::macos::reveal_in_finder(&p);
    }
    if let Some(target) = peek_target {
        if matches!(&target.action, RemovalAction::Path(_)) {
            let lines = fxcore::fsutil::peek_path_summary(&target.path);
            app.orphan_view.peek_target = Some((target, lines));
        }
    }
    if app.orphan_view.peek_target.is_some() && !ui.is_dialog_open("fxclear_orphan_peek") {
        ui.open_dialog("fxclear_orphan_peek");
    }
    let Some((item, lines)) = app.orphan_view.peek_target.clone() else { return };

    let mut close_dialog = false;
    let mut select_and_close = false;
    ui.dialog("fxclear_orphan_peek").title("看看这里面装的是什么").children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            ui.text(&item.plain_source).font_bold().text_size(15).w_fill().truncate();
            ui.text(&item.plain_what).text_sm().w_fill();
            ui.column().w_fill().gap(4).bg_muted().rounded(6).p(10).children(|ui| {
                for l in &lines { ui.text(l).text_sm().mono().w_fill(); }
            });
            ui.text(format!("位置：{}", shorten_home(&item.path))).text_sm().muted().mono().w_fill();
            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("Finder 打开").small().outline().clicked() {
                    fxcore::macos::reveal_in_finder(&item.path);
                }
                if ui.button("关闭").small().outline().clicked() { close_dialog = true; }
                if ui.button("放心了，勾选它").small().primary().clicked() {
                    app.orphan_view.checked.insert(item.id.clone());
                    select_and_close = true;
                }
            });
        });
    });

    if close_dialog || select_and_close || ui.dialog_dismissed("fxclear_orphan_peek") {
        ui.close_dialog("fxclear_orphan_peek");
        app.orphan_view.peek_target = None;
    }
}
