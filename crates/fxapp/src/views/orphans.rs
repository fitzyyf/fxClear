use std::collections::BTreeMap;

use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, OrphanItem, RemovalMode};

use crate::state::FxClearApp;
use crate::views::common::{fmt_time_ago, mode_from_index, shorten_home};
use crate::worker::{ExecKind, PendingExec};

pub fn render_orphans_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let mut show_uncertain = app.history_open.contains("orphan_show_uncertain");

    ui.column().w_fill().fill().px(16).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("孤儿残留 · 软件卸载后的遗留痕迹").font_bold().text_size(18);
                
            });
            if ui.button("重新扫描").icon(IconName::Refresh).small().outline().disabled(app.orphan_scanning || app.excavating).clicked() {
                app.excavate_active = false;
                app.start_orphan_scan();
            }
        });

        // ===== 考古点名挖掘框（创意功能） =====
        ui.card().w_fill().p(12).gap(8).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.icon(IconName::Search).size(16);
                ui.text("按软件名挖掘遗留").font_semibold().w_fill();
                if app.excavate_active && ui.button("返回自动扫描列表").small().outline().clicked() {
                    app.excavate_active = false;
                    if app.orphan_items.is_empty() {
                        app.start_orphan_scan();
                    }
                }
            });
            let mut go_excavate = false;
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                let submitted = ui.text_input(&mut app.excavate_kw).placeholder("直接输入卸载过的软件名，如 Sketch / 钉钉 / Postman / Bartender").icon(IconName::Search).w_fill().submitted();
                if ui.button("挖掘它的遗留痕迹").small().primary().disabled(app.excavating || app.excavate_kw.trim().chars().count() < 2).clicked() || (submitted && !app.excavating) {
                    go_excavate = true;
                }
                if app.excavating && ui.button("取消").small().outline().clicked() {
                    app.excavate_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            });
            if go_excavate {
                app.start_excavate();
            }
            if app.excavating {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.spinner();
                    ui.text(&app.excavate_stage).text_sm().muted().w_fill();
                });
            }
        });

        // 数据源选择
        let source_items: Vec<OrphanItem> = if app.excavate_active {
            app.excavate_items.clone()
        } else {
            if app.orphan_items.is_empty() && !app.orphan_scanning && !app.orphan_started {
                // 首次进入此页自动扫描一次
                app.start_orphan_scan();
            }
            app.orphan_items.clone()
        };

        let mut pick_rec = false;
        let mut clear_sel = false;
        ui.row().w_fill().justify_between().items_center().gap(8).children(|ui| {
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("✓ 勾选全部「推荐删」").small().primary().disabled(app.orphan_scanning || app.exec_running || source_items.is_empty()).clicked() {
                    pick_rec = true;
                }
                if ui.button("清空勾选").small().ghost().disabled(app.orphan_checked.is_empty()).clicked() {
                    clear_sel = true;
                }
            });
            ui.text_input(&mut app.orphan_search).placeholder("在结果中过滤…").icon(IconName::Search).w(210);
        });

        ui.row().w_fill().justify_between().items_center().children(|ui| {
            let before = show_uncertain;
            ui.checkbox(&mut show_uncertain, "显示「最近仍活跃/拿不准」的项目（默认帮你藏起来了）");
            if before != show_uncertain {
                if show_uncertain { app.history_open.insert("orphan_show_uncertain".into()); } else { app.history_open.remove("orphan_show_uncertain"); }
            }

            let v0_n = source_items.iter().filter(|i| i.verdict == 0).count();
            let v1_n = source_items.iter().filter(|i| i.verdict == 1).count();
            let v2_n = source_items.iter().filter(|i| i.verdict == 2).count();
            ui.text(format!("铁证推荐 {v0_n} 项 · 看看再删 {v1_n} 项 · 近期活跃已保护 {v2_n} 项（默认隐藏）")).text_sm().muted();
        });

        if pick_rec {
            for it in &source_items {
                if it.verdict == 0 {
                    app.orphan_checked.insert(it.id.clone());
                }
            }
        } else if clear_sel {
            app.orphan_checked.clear();
        }

        if app.orphan_scanning && !app.excavate_active {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.spinner();
                ui.text(&app.orphan_stage).text_sm().muted().w_fill().truncate();
            });
        }

        // ===== 按软件家族归堆的卡片列表 =====
        let mut groups: BTreeMap<String, Vec<OrphanItem>> = BTreeMap::new();
        let q = app.orphan_search.trim().to_lowercase();
        for it in &source_items {
            if !show_uncertain && it.verdict == 2 { continue; }
            if !q.is_empty()
                && !it.plain_source.to_lowercase().contains(&q)
                && !it.plain_what.to_lowercase().contains(&q)
                && !it.path.to_lowercase().contains(&q)
            {
                continue;
            }
            groups.entry(it.plain_source.clone()).or_default().push(it.clone());
        }
        // 排序：含铁证推荐多的家族排前面
        let mut ordered_groups: Vec<(String, Vec<OrphanItem>)> = groups.into_iter().collect();
        ordered_groups.sort_by(|a, b| {
            let va = a.1.iter().filter(|i| i.verdict == 0).count();
            let vb = b.1.iter().filter(|i| i.verdict == 0).count();
            vb.cmp(&va).then(b.1.len().cmp(&a.1.len()))
        });

        let mut peek_target: Option<OrphanItem> = None;
        let mut reveal_path: Option<String> = None;

        ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
            if ordered_groups.is_empty() && !app.orphan_scanning && !app.excavating {
                ui.column().w_fill().py(20).items_center().gap(6).children(|ui| {
                    ui.text(if source_items.is_empty() { "没有发现需要担心的孤儿残留（系统很干净；如果你有记得卸载过的软件，也可以在上方用「考古点名挖掘」直接点名搜）" } else { "当前筛选项都已隐藏：近期活跃项保护了你的在跑软件。想核对它们，可以勾选上方「显示最近仍活跃/拿不准的项目」查看，或直接在上面输入软件名做考古挖掘。" }).muted().line_clamp(3);
                });
            }

            for (family, items) in ordered_groups {
                let fsize: u64 = items.iter().map(|i| i.size_bytes).sum();
                let all_checked = items.iter().all(|i| app.orphan_checked.contains(&i.id));
                let mut fam_cb = all_checked;
                let mut fam_toggled = false;
                let v0 = items.iter().filter(|i| i.verdict == 0).count();
                let v1 = items.iter().filter(|i| i.verdict == 1).count();
                let latest_ts = items.iter().map(|i| i.last_modified_ts).max().unwrap_or(0);
                let is_open = app.family_open.contains(&family);

                let mut kind_names: Vec<String> = Vec::new();
                for it in &items {
                    let k = it.kind_label.replace("残留", "").replace("失效的", "");
                    if !kind_names.contains(&k) { kind_names.push(k); }
                }
                let kinds_summary = kind_names.iter().take(3).cloned().collect::<Vec<_>>().join("、");
                let summary_line = if items.iter().any(|i| i.plain_what.contains("开机")) && items.iter().any(|i| i.plain_what.contains("程序") && i.plain_what.contains("不存在")) {
                    "检测到软件已卸载，但开机自动启动登记还留在系统里，以及若干遗留数据文件。".to_string()
                } else {
                    format!("包含 {kinds_summary} 等 {} 处遗留。点「展开明细」可逐项查看解释和里面装了什么。", items.len())
                };

                ui.card().w_fill().px(12).py(10).gap(6).children(|ui| {
                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        if ui.checkbox(&mut fam_cb, "").tooltip("勾选/取消这一组软件的遗留").clicked() {
                            fam_toggled = true;
                        }
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(&family).font_bold().text_size(15).w_fill().truncate();
                                if v0 > 0 { ui.badge(format!("推荐删 {v0}")).success(); }
                                if v1 > 0 { ui.badge(format!("看看再删 {v1}")).primary(); }
                                if v0 == 0 && v1 == 0 { ui.badge("不建议动").warning(); }
                            });
                            ui.text(&summary_line).text_sm().muted().w_fill().line_clamp(2);
                        });
                        ui.column().w(130).gap(4).items_end().children(|ui| {
                            ui.text(format_bytes(fsize)).font_semibold().text_sm().mono();
                            ui.text(format!("最后活动：{}", fmt_time_ago(latest_ts))).text_sm().muted();
                        });
                    });

                    ui.row().w_fill().justify_end().gap(6).children(|ui| {
                        let toggle_txt = if is_open { "收起明细".to_string() } else { format!("展开明细 ({})", items.len()) };
                        if ui.button(toggle_txt).small().outline().clicked() {
                            if is_open { app.family_open.remove(&family); } else { app.family_open.insert(family.clone()); }
                        }
                    });

                    if is_open {
                        ui.column().w_fill().gap(6).pt(4).children(|ui| {
                            ui.separator();
                            for it in &items {
                                let mut c = app.orphan_checked.contains(&it.id);
                                let iid = it.id.clone();
                                let it_clone = it.clone();
                                let p_reveal = it.path.clone();
                                let mut do_peek = false;
                                let mut do_reveal = false;
                                ui.column().w_fill().bg_muted().rounded_md().p(8).gap(3).children(|ui| {
                                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                                        ui.checkbox(&mut c, "");
                                        ui.text(&it.name).font_medium().text_sm().w_fill().truncate();
                                        match it.verdict {
                                            0 => { ui.badge("推荐删").success(); }
                                            1 => { ui.badge("看看再删").primary(); }
                                            _ => { ui.badge("不建议动").warning(); }
                                        };
                                    });
                                    ui.text(&it.plain_what).text_sm().w_fill();
                                    ui.text(format!("位置：{}　·　写入时间：{}", shorten_home(&it.path), fmt_time_ago(it.last_modified_ts))).text_sm().muted().mono().truncate();
                                    ui.row().w_fill().justify_end().gap(6).children(|ui| {
                                        if ui.button("看看里面").small().outline().clicked() { do_peek = true; }
                                        if ui.button("文件夹").small().ghost().clicked() { do_reveal = true; }
                                    });
                                });
                                if c { app.orphan_checked.insert(iid); } else { app.orphan_checked.remove(&iid); }
                                if do_peek { peek_target = Some(it_clone); }
                                if do_reveal { reveal_path = Some(p_reveal); }
                            }
                        });
                    }
                });

                if fam_toggled {
                    for it in &items {
                        if fam_cb { app.orphan_checked.insert(it.id.clone()); } else { app.orphan_checked.remove(&it.id); }
                    }
                }
            }
        });

        if let Some(target) = peek_target {
            app.peek_orphan_target = Some((target.clone(), fxcore::fsutil::peek_path_summary(&target.path)));
        }
        if let Some(p) = reveal_path {
            fxcore::macos::reveal_in_finder(&p);
        }
        draw_peek_dialog(app, ui);

        // 底部吸底栏：三模式（默认保险箱暂存）
        ui.separator();
        let selected: Vec<OrphanItem> = source_items.iter().filter(|i| app.orphan_checked.contains(&i.id)).cloned().collect();
        let est: u64 = selected.iter().map(|i| i.size_bytes).sum();
        // 保险箱模式下沙盒容器可以直接 rename 进保险箱，只有真正 needs_admin 的才需要密码
        let admin_n = selected.iter().filter(|i| i.needs_admin).count();

        ui.row().w_fill().justify_between().items_center().gap(10).children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(format!("已选 {} 项 · 约 {}", selected.len(), format_bytes(est))).font_semibold();
                let m = mode_from_index(app.orphan_mode_idx);
                let tip = match m {
                    RemovalMode::Vault => if admin_n > 0 {
                        format!("保险箱暂存：原路径自动记账，一键还原；其中 {admin_n} 个系统项需 1 次密码授权移入保险箱")
                    } else {
                        "保险箱暂存：同盘秒移不进废纸篓、不需要密码，随时在「清理记录」一键放回原处".to_string()
                    },
                    RemovalMode::Trash => "移到系统废纸篓（受保护的沙盒容器会跳过并提示改用保险箱）".to_string(),
                    RemovalMode::Permanent => "警告：直接永久删除，不可恢复！".to_string(),
                };
                ui.text(tip).text_sm().muted().line_clamp(1);
            });
            let mut mode_val = app.orphan_mode_idx;
            ui.tabs(&mut mode_val, &[(0usize, "保险箱暂存"), (1, "移废纸篓"), (2, "彻底删除")]);
            if mode_val != app.orphan_mode_idx {
                app.orphan_mode_idx = mode_val;
            }

            if ui.button("清理勾选的残留").primary().disabled(selected.is_empty() || app.exec_running || app.orphan_scanning).clicked() {
                let mode = mode_from_index(app.orphan_mode_idx);
                let planned: Vec<_> = selected.iter().map(fxcore::removal::planned_from_orphan).collect();
                app.pending_exec = Some(PendingExec {
                    kind: ExecKind::CleanOrphans,
                    history_title: format!("孤儿残留清理（{} 项）", selected.len()),
                    dialog_title: format!("确认处理勾选的 {} 项遗留痕迹？", selected.len()),
                    mode,
                    items: planned,
                    terminate_app: None,
                    target: None,
                    admin_count: admin_n,
                    has_command: false,
                    est_bytes: est,
                    extra_warning: None,
                });
                app.open_confirm_now = true;
            }
        });
    });
}

fn draw_peek_dialog(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if app.peek_orphan_target.is_some() && !ui.is_dialog_open("fxclear_orphan_peek") {
        ui.open_dialog("fxclear_orphan_peek");
    }
    let Some((item, lines)) = app.peek_orphan_target.clone() else { return };

    let mut close_dialog = false;
    let mut select_and_close = false;
    ui.dialog("fxclear_orphan_peek").title("看看这里面装的是什么").children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text(&item.plain_source).font_bold().text_size(15).w_fill().truncate();
                match item.verdict {
                    0 => { ui.badge("推荐删").success(); }
                    1 => { ui.badge("看看再删").primary(); }
                    _ => { ui.badge("不建议动").warning(); }
                };
            });
            ui.text(&item.plain_what).text_sm().w_fill();
            ui.column().w_fill().gap(4).bg_muted().rounded(8).p(10).children(|ui| {
                for l in &lines {
                    ui.text(l).text_sm().mono().w_fill();
                }
            });
            ui.text(format!("位置：{}", shorten_home(&item.path))).text_sm().muted().mono().w_fill();
            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("Finder 打开").small().outline().clicked() {
                    fxcore::macos::reveal_in_finder(&item.path);
                }
                if ui.button("关闭").small().outline().clicked() {
                    close_dialog = true;
                }
                if ui.button("放心了，勾选它").small().primary().clicked() {
                    app.orphan_checked.insert(item.id.clone());
                    select_and_close = true;
                }
            });
        });
    });

    if close_dialog || select_and_close {
        ui.close_dialog("fxclear_orphan_peek");
        app.peek_orphan_target = None;
    } else if ui.dialog_dismissed("fxclear_orphan_peek") {
        app.peek_orphan_target = None;
    }
}
