//! 卸载残留页（统一 OrphanItem 模型 · 图形占比 + 家族分组 + 就地展开大白话详情）

use std::collections::BTreeMap;

use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, OrphanItem, RemovalAction};

use crate::state::FxClearApp;
use crate::views::common::{fmt_time_ago, mode_from_index};

use crate::views::kit::{self, RowSpec};
use crate::views::shell::{bay_container, foundation_beam};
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

    let source_items: Vec<OrphanItem> = if app.orphan_view.excavate_active { app.orphan_view.excavate_items.clone() } else { app.orphan_view.items.clone() };

    ui.column().w_fill().h_fill().children(|ui| {
        // 顶部标题与扫描按钮（场景胶囊已标出「卸载残留」，标题简短）
        ui.row().w_fill().px(22).pt(14).pb(6).justify_between().items_center().children(|ui| {
            ui.row().items_center().gap(10).children(|ui| {
                ui.text(if app.orphan_view.excavate_active { "挖掘结果" } else { "卸载残留" }).font_bold().text_size(20).line_height(26);
                if app.orphan_view.excavate_active {
                    if ui.button("返回全部").small().ghost().clicked() {
                        app.orphan_view.excavate_active = false;
                        if app.orphan_view.items.is_empty() { app.start_orphan_scan(); }
                    }
                }
            });
            if ui.button("重新扫描").icon(IconName::Refresh).small().outline().disabled(app.orphan_view.scanning || app.orphan_view.excavating).clicked() {
                app.orphan_view.excavate_active = false;
                app.start_orphan_scan();
            }
        });

        // 点名挖掘：一行无框圆角浅底胶囊条
        ui.column().w_fill().px(20).pb(6).children(|ui| {
            let muted_bg = ui.theme().muted;
            ui.column().w_fill().bg(muted_bg).rounded(12.0).px(10).py(6).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    let submitted = ui.text_input(&mut app.orphan_view.excavate_kw).placeholder("点名挖掘：输入记得卸载过的软件名，如 钉钉 / Sketch").icon(IconName::Search).w_fill().submitted();
                    if ui.button("挖掘").small().primary().disabled(app.orphan_view.excavating || app.orphan_view.excavate_kw.trim().chars().count() < 2).clicked() || (submitted && !app.orphan_view.excavating) {
                        go_excavate = true;
                    }
                    if app.orphan_view.excavating && ui.button("停止").small().outline().clicked() {
                        app.orphan_view.excavate_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            });
        });

        // 图形：铁证残留 vs 核对后清 的条数/体积分布堆叠条（有体积时按体积，全 0 时按条数）
        let v0_bytes: u64 = source_items.iter().filter(|i| i.verdict == 0).map(|i| i.size_bytes).sum();
        let v1_bytes: u64 = source_items.iter().filter(|i| i.verdict == 1).map(|i| i.size_bytes).sum();
        let total_sz: u64 = source_items.iter().map(|i| i.size_bytes).sum();
        let use_count = (v0_bytes + v1_bytes) == 0;
        let s_v0 = if use_count { source_items.iter().filter(|i| i.verdict == 0).count() as u64 } else { v0_bytes };
        let s_v1 = if use_count { source_items.iter().filter(|i| i.verdict == 1).count() as u64 } else { v1_bytes };
        let surface = ui.theme().surface;
        ui.column().w_fill().px(22).pt(2).pb(4).children(|ui| {
            kit::stacked_bar(ui, &[(s_v0, kit::hue_on(0x2FBF8F, surface)), (s_v1, kit::hue_on(0x4E9AF5, surface))], 7.0);
        });

        kit::stat_rail(ui, &[
            ("铁证残留", format!("{}", source_items.iter().filter(|i| i.verdict == 0).count()), IconName::Check),
            ("核对后删", format!("{}", source_items.iter().filter(|i| i.verdict == 1).count()), IconName::Search),
            ("合计体积", format_bytes(total_sz), IconName::HardDrive),
        ]);

        // 工具行：勾选推荐删 / 清空勾选 + 过滤框
        let src_empty = source_items.is_empty();
        ui.row().w_fill().px(22).py(4).justify_between().items_center().gap(8).children(|ui| {
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("勾选推荐删").small().primary().disabled(app.orphan_view.scanning || app.exec_running || src_empty).clicked() {
                    do_pick_rec = true;
                }
                if ui.button("清空勾选").small().ghost().disabled(app.orphan_view.checked.is_empty()).clicked() {
                    do_clear = true;
                }
            });
            ui.text_input(&mut app.orphan_view.search).placeholder("过滤残留…").icon(IconName::Search).w(200);
        });

        let mut show_uncertain = app.history_open.contains("orphan_show_uncertain");
        ui.row().w_fill().px(22).pb(4).justify_between().items_center().children(|ui| {
            let before = show_uncertain;
            ui.checkbox(&mut show_uncertain, "显示近期活跃或拿不准的项");
            if before != show_uncertain {
                if show_uncertain { app.history_open.insert("orphan_show_uncertain".into()); } else { app.history_open.remove("orphan_show_uncertain"); }
            }
            let mc = ui.theme().muted_foreground;
            ui.text(if app.orphan_view.mode_idx == 0 { "默认进保险箱，账本与图标走官方通道" } else { "请核对处理方式" }).text_size(12).text_color(mc);
        });

        if do_pick_rec {
            for it in &source_items {
                if it.verdict == 0 { app.orphan_view.checked.insert(it.id.clone()); }
            }
        }
        if do_clear { app.orphan_view.checked.clear(); }

        if app.orphan_view.scanning && !app.orphan_view.excavate_active {
            ui.row().w_fill().px(22).gap(8).items_center().py(4).children(|ui| {
                ui.spinner();
                let mc = ui.theme().muted_foreground;
                ui.text(&app.orphan_view.stage).text_size(12).text_color(mc).w_fill().truncate();
            });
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

        bay_container(ui, |ui| {
            ui.column().w_fill().px(0).pt(0).gap(8).children(|ui| {
                if ordered.is_empty() && !app.orphan_view.scanning && !app.orphan_view.excavating {
                    let mc = ui.theme().muted_foreground;
                    ui.text("当前条件下没有需要显示的残留项").text_size(13).text_color(mc);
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

                    kit::panel(ui, |ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            if ui.checkbox(&mut fam_cb, "").tooltip("勾选这一组全部遗留").clicked() { fam_toggled = true; }
                            ui.text(&family).font_bold().text_size(15).line_height(22).w_fill().truncate();
                            if v0 > 0 { ui.badge(format!("铁证 {v0}")).success(); }
                            ui.text(if fsize > 0 { format_bytes(fsize) } else { format!("{} 项", items.len()) }).text_size(13).mono();
                            let btn_txt = if is_open { "收起".to_string() } else { format!("明细 ({})", items.len()) };
                            if ui.button(btn_txt).small().ghost().clicked() {
                                if is_open { app.orphan_view.family_open.remove(&family); } else { app.orphan_view.family_open.insert(family.clone()); }
                            }
                        });
                        if !is_open {
                            ui.column().w_fill().pl(26).children(|ui| {
                                let mc = ui.theme().muted_foreground;
                                ui.text(format!("{} 等 {}", kinds.iter().take(2).cloned().collect::<Vec<_>>().join("、"), items.len())).text_size(12).text_color(mc).truncate();
                            });
                        }
                    });

                    if is_open {
                        ui.column().w_fill().px(6).gap(3).children(|ui| {
                            for it in &items {
                                draw_orphan_info_row(app, ui, it, &mut peek_target);
                            }
                        });
                    }

                    if fam_toggled {
                        for it in &items {
                            if fam_cb { app.orphan_view.checked.insert(it.id.clone()); } else { app.orphan_view.checked.remove(&it.id); }
                        }
                    }
                }
            });
        });

        // 底部固定操作台
        let selected: Vec<OrphanItem> = if app.orphan_view.excavate_active {
            app.orphan_view.excavate_items.iter().filter(|i| app.orphan_view.checked.contains(&i.id)).cloned().collect()
        } else {
            app.orphan_view.items.iter().filter(|i| app.orphan_view.checked.contains(&i.id)).cloned().collect()
        };
        let est: u64 = selected.iter().map(|i| i.size_bytes).sum();
        if app.orphan_view.perm_blocked_count > 0 {
            ui.row().w_fill().px(12).py(4).gap(8).items_center().children(|ui| {
                let wc = crate::theme::status_text_on_panels(ui.theme().warning, ui.theme());
                ui.text(format!("{} 项容器受隐私保护需「完全磁盘访问」", app.orphan_view.perm_blocked_count)).text_size(12).font_medium().text_color(wc).w_fill().tooltip("开启一次权限后即可清理沙盒容器残留；升级重签后权限已改为持久 identifier 规则不再失效");
                if ui.button("开启磁盘权限").small().outline().clicked() {
                    app.open_fda_permission_guide(false);
                }
                if ui.button("重置旧授权").small().ghost().tooltip("清除旧签名留下的失效授权条目并打开权限设置，其他软件权限不受影响").clicked() {
                    app.open_fda_permission_guide(true);
                }
            });
        }
        foundation_beam(ui, |ui| {
            ui.text(format!("已选 {} 项 · {}", selected.len(), format_bytes(est))).text_size(14).font_medium().w_fill();
            ui.tabs(&mut app.orphan_view.mode_idx, &[(0usize, "保险箱暂存"), (1, "废纸篓"), (2, "彻底删除")]);
            if ui.button("清理勾选的残留").primary().disabled(selected.is_empty() || app.exec_running || app.orphan_view.scanning).clicked() {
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
            extra_warning: Some("文件按所选模式处理；安装账本走官方 pkgutil --forget 注销；失效 Dock 图标只移除问号磁贴。".into()),
        });
        app.open_confirm_now = true;
    }

    draw_peek_dialog(app, ui, peek_target, None);
}

fn draw_orphan_info_row(app: &mut FxClearApp, ui: &mut Ui<'_>, it: &OrphanItem, peek_out: &mut Option<OrphanItem>) {
    let mut c = app.orphan_view.checked.contains(&it.id);
    let orig = c;
    let iid = it.id.clone();
    let row_key = format!("orp:{}", it.id);
    let surface = ui.theme().surface;

    let (icon, hex, badge_txt, badge_tone) = match &it.action {
        RemovalAction::PkgutilForget(_) => (IconName::Database, 0xA78BFA, "安装账本", 1),
        RemovalAction::DockRemove(_) => (IconName::Layers, 0x4E9AF5, "Dock 图标", 1),
        _ if it.verdict == 0 => (IconName::Eraser, 0x2FBF8F, "铁证", 0),
        _ => (IconName::Folder, 0xE09138, "核对", 2),
    };
    let meta_s = if it.last_modified_ts > 0 && matches!(&it.action, RemovalAction::Path(_)) {
        fmt_time_ago(it.last_modified_ts)
    } else {
        String::new()
    };
    let detail_full = format!("{}（来源判断：{}）", it.plain_what, it.reason);
    let p_opt = if !it.path.is_empty() { Some(it.path.as_str()) } else { None };
    let mut spec = RowSpec::new(icon, kit::hue_on(hex, surface), &it.name)
        .badge(badge_txt, badge_tone)
        .size(format_bytes(it.size_bytes))
        .detail(&detail_full, p_opt);
    if !meta_s.is_empty() {
        spec = spec.meta(&meta_s);
    }

    let it_c = it.clone();
    let mut do_peek = false;
    kit::info_row_with_extra(ui, &row_key, &mut app.expanded_rows, &mut c, true, &spec, |ui, _| {
        if it_c.path.len() > 0 && ui.button("看看里面").small().ghost().clicked() {
            do_peek = true;
        }
    });
    if do_peek {
        *peek_out = Some(it_c);
    }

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
            ui.text(&item.plain_what).text_size(13).line_height(20).w_fill();
            ui.column().w_fill().gap(4).bg_muted().rounded(10).p(10).children(|ui| {
                for l in &lines { ui.text(l).text_size(12).mono().w_fill(); }
            });
            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("在文件夹显示").small().outline().clicked() {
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
