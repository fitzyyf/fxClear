use cpui::{IconName, Ui};

use crate::state::FxClearApp;
use fxcore::models::format_bytes;

pub fn render_history_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    ui.column().w_fill().fill().px(16).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("清理记录与保险箱还原").font_bold().text_size(18);
                ui.text("「保险箱暂存」的项目随时在这里一键精确放回原位置；放入废纸篓的请在系统废纸篓恢复").text_sm().muted();
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("清空历史日志").small().outline().disabled(app.history.is_empty()).clicked() {
                    app.confirm_clear_history = true;
                }
                if ui.button("刷新").icon(IconName::Refresh).small().outline().clicked() {
                    app.history = fxcore::history::load_history();
                    app.refresh_vault_batches();
                }
            });
        });

        ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
            // ===== 保险箱自清控制卡（防保险箱只进不出变成硬盘负担） =====
            render_vault_self_clean_card(app, ui);

            // ===== 保险箱还原专区 =====
            ui.card().w_fill().p(12).gap(10).children(|ui| {
                let stored_total: u64 = app.vault_batches.iter().map(|b| b.total_bytes()).sum();
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text("时光机保险箱（存放于此，未真正删除）").font_semibold().text_size(15);
                    ui.badge(format!("当前保险箱占用 {}", format_bytes(stored_total))).primary();
                });
                if app.vault_task_running {
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.spinner();
                        ui.text("正在处理保险箱任务（如遇系统项会弹密码框）…").text_sm().muted();
                    });
                }
                if app.vault_batches.is_empty() {
                    ui.text("保险箱目前是空的。使用「保险箱暂存」模式清理后，物品会保存在这里，支持一键放回原处。").text_sm().muted();
                }

                let batches = app.vault_batches.clone();
                let mut restore_id: Option<String> = None;
                let mut purge_id: Option<String> = None;
                for b in &batches {
                    ui.column().w_fill().bg_muted().rounded(8).p(10).gap(6).children(|ui| {
                        ui.row().w_fill().justify_between().items_center().children(|ui| {
                            ui.column().gap(2).w_fill().children(|ui| {
                                ui.text(&b.title).font_medium().w_fill().truncate();
                                ui.text(format!("{} · 暂存 {} 项 · 合计约 {}", b.date_text, b.exists_count(), format_bytes(b.total_bytes()))).text_sm().muted();
                            });
                            ui.row().gap(8).children(|ui| {
                                if ui.button("一键全部放回原处").small().primary().disabled(app.vault_task_running).clicked() {
                                    restore_id = Some(b.id.clone());
                                }
                                if ui.button("彻底清空此批").small().danger().disabled(app.vault_task_running).clicked() {
                                    purge_id = Some(b.id.clone());
                                }
                            });
                        });
                        // 展开可查看每项原始路径（默认折叠，防刷屏）
                        let mut open = app.history_open.contains(&format!("vault-{}", b.id));
                        ui.collapsible(format!("查看这 {} 项原本放在哪", b.entries.len())).open(&mut open).children(|ui| {
                            ui.column().w_fill().gap(2).p(4).children(|ui| {
                                for e in b.entries.iter().take(30) {
                                    ui.text(format!("• {}", e.original_path)).text_sm().mono().muted().w_fill();
                                }
                            });
                        });
                        if open { app.history_open.insert(format!("vault-{}", b.id)); } else { app.history_open.remove(&format!("vault-{}", b.id)); }
                    });
                }
                if let Some(id) = restore_id {
                    app.run_restore_vault(&id);
                }
                if let Some(id) = purge_id {
                    app.confirm_purge_vault = Some(id);
                }
            });

            // 保险箱彻底清空确认
            if app.confirm_purge_vault.is_some() && !ui.is_dialog_open("fxclear_purge_vault") {
                ui.open_dialog("fxclear_purge_vault");
            }
            if app.confirm_purge_vault.is_some() {
                if ui.alert_dialog("fxclear_purge_vault", "彻底清空这批保险箱物品？")
                    .description("清空后这些文件将从保险箱直接永久删除，无法再放回原处！确认不再需要还原才点确认。")
                    .cancel("取消")
                    .confirm("彻底清空")
                    .danger()
                    .confirmed()
                {
                    if let Some(id) = app.confirm_purge_vault.take() {
                        app.run_purge_vault(&id);
                    }
                }
            }
            if ui.dialog_dismissed("fxclear_purge_vault") {
                app.confirm_purge_vault = None;
            }

            // ===== 历史记录列表 =====
            ui.text("历史操作日志").font_semibold().text_size(15).mt(6);
            ui.text("移除记录只会删除这条日志，不会删除已清理的文件。保险箱内的物品请在上方还原或彻底清空。").text_sm().muted();

            if app.history.is_empty() {
                ui.empty("暂无清理记录").icon(IconName::History).description("完成一次卸载或清理后会自动记录在这里");
                return;
            }

            let records = app.history.clone();
            let mut remove_record_id: Option<String> = None;
            for r in &records {
                let mut open = app.history_open.contains(&r.id);
                ui.card().w_fill().p(12).gap(6).children(|ui| {
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text(&r.title).font_semibold().w_fill().truncate();
                        ui.text(&r.date_text).text_sm().muted();
                        if ui.button("移除").small().ghost().tooltip("仅移除这条日志记录，不影响已清理的文件").clicked() {
                            remove_record_id = Some(r.id.clone());
                        }
                    });
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.badge(&r.mode).primary();
                        if r.trashed_count > 0 {
                            ui.badge(format!("废纸篓 {} 项", r.trashed_count));
                        }
                        if r.deleted_count > 0 {
                            ui.badge(format!("完成 {} 项", r.deleted_count)).success();
                        }
                        if r.failed_count > 0 {
                            ui.badge(format!("未处理 {} 项", r.failed_count)).warning();
                        }
                    });
                    ui.row().w_fill().gap(16).children(|ui| {
                        ui.text(format!("释放统计：{}", format_bytes(r.freed_bytes))).text_sm();
                        if r.trashed_bytes > 0 {
                            ui.text(format!("（其中 {} 记录在案）", format_bytes(r.trashed_bytes))).text_sm().muted();
                        }
                    });
                    if !r.failures.is_empty() {
                        ui.collapsible(format!("查看 {} 条未处理原因", r.failures.len())).open(&mut open).children(|ui| {
                            ui.column().w_fill().gap(3).p(6).children(|ui| {
                                for f in &r.failures {
                                    ui.text(f).text_sm().muted().w_fill();
                                }
                            });
                        });
                    }
                });
                if open { app.history_open.insert(r.id.clone()); } else { app.history_open.remove(&r.id); }
            }

            if let Some(rid) = remove_record_id {
                app.history.retain(|r| r.id != rid);
                match fxcore::history::delete_history_record(&rid) {
                    Ok(_) => app.toasts.push(("已移除这条清理记录（未改动任何文件）".into(), 0)),
                    Err(e) => app.toasts.push((format!("移除记录失败: {e}"), 2)),
                }
            }

            // 清空历史日志确认弹窗
            if app.confirm_clear_history && !ui.is_dialog_open("fxclear_clear_history") {
                ui.open_dialog("fxclear_clear_history");
            }
            if app.confirm_clear_history {
                if ui.alert_dialog("fxclear_clear_history", "清空全部历史操作日志？")
                    .description("仅清空列表中的历史日志文字记录，不会删除任何文件，也不会清空保险箱里暂存的物品。")
                    .cancel("取消")
                    .confirm("清空日志")
                    .danger()
                    .confirmed()
                {
                    let _ = fxcore::history::clear_history();
                    app.history.clear();
                    app.confirm_clear_history = false;
                    app.toasts.push(("历史日志已清空".into(), 0));
                }
            }
            if ui.dialog_dismissed("fxclear_clear_history") {
                app.confirm_clear_history = false;
            }
        });
    });

    draw_vault_self_clean_dialog(app, ui);
}

const VAULT_AGE_PRESETS: &[(u32, &str)] = &[(7, "超过 7 天"), (30, "超过 30 天"), (90, "超过 90 天"), (180, "超过 180 天")];

pub fn expired_preview(batches: &[fxcore::vault::VaultBatch], now_ts: i64, days: u32) -> (Vec<String>, u64) {
    let matched = fxcore::vault::filter_expired_batches(batches, now_ts, days);
    let bytes: u64 = matched.iter().map(|b| b.total_bytes()).sum();
    let ids = matched.into_iter().map(|b| b.id).collect();
    (ids, bytes)
}

fn render_vault_self_clean_card(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let now_ts = fxcore::fsutil::now_timestamp();
    let idx = app.vault_purge_days_idx.min(VAULT_AGE_PRESETS.len() - 1);
    let (preset_days, preset_label) = VAULT_AGE_PRESETS[idx];
    let (ids, exp_bytes) = expired_preview(&app.vault_batches, now_ts, preset_days);
    let exp_count = ids.len();
    let stored_total: u64 = app.vault_batches.iter().map(|b| b.total_bytes()).sum();

    let mut new_idx = idx;
    let mut do_release_expired = false;
    let mut cur_auto_days = app.config.vault_auto_purge_days;

    ui.card().w_fill().px(12).py(11).gap(8).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text("保险箱自清").font_bold().text_size(15);
                ui.badge("防只进不出");
            });
            ui.text(format!("当前保险箱总占用 {} · {} 个批次", format_bytes(stored_total), app.vault_batches.len())).text_sm().muted();
        });
        ui.text("保险箱里的物品不会自己消失。确认很久以前清进去的东西不再需要还原时，按存放时长一键彻底释放，真正腾出磁盘。").text_sm().muted().w_fill();

        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.tabs(&mut new_idx, &[(0usize, "超过 7 天"), (1, "超过 30 天"), (2, "超过 90 天"), (3, "超过 180 天")]);
            if exp_count == 0 {
                ui.text(format!("{}未还原的批次：暂无（无需释放）", preset_label)).text_sm().muted();
            } else {
                ui.badge(format!("{}：{} 批 · 可释放 {}", preset_label, exp_count, format_bytes(exp_bytes))).warning();
            }
            ui.spacer();
            if ui.button(format!("彻底释放超期项 ({})", exp_count)).small().danger().disabled(exp_count == 0 || app.vault_task_running).clicked() {
                do_release_expired = true;
            }
        });

        // 自动过期清理开关（持久化到 config.json）
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("自动过期释放").text_sm().font_semibold().muted();
            ui.text("默认关闭；开启后，每次打开澄净时会自动彻底释放超过设定天数未还原的保险箱批次").text_sm().muted().w_fill();
        });
        let auto_idx_init: usize = match cur_auto_days {
            0 => 0, 1..=30 => 1, 31..=90 => 2, _ => 3,
        };
        let mut a_idx = auto_idx_init;
        ui.row().w_fill().children(|ui| {
            ui.tabs(&mut a_idx, &[(0usize, "关闭自动"), (1, "满 30 天自动"), (2, "满 90 天自动"), (3, "满 180 天自动")]);
        });
        if a_idx != auto_idx_init {
            cur_auto_days = match a_idx { 0 => 0, 1 => 30, 2 => 90, _ => 180 };
        }
    });

    app.vault_purge_days_idx = new_idx;
    if cur_auto_days != app.config.vault_auto_purge_days {
        app.config.vault_auto_purge_days = cur_auto_days;
        app.save_cfg();
        if cur_auto_days > 0 {
            app.toasts.push((format!("已开启保险箱满 {} 天自动释放（下次进入生效）", cur_auto_days), 0));
        } else {
            app.toasts.push(("已关闭保险箱自动过期释放".into(), 0));
        }
    }
    if do_release_expired {
        if exp_count > 0 {
            app.vault_confirm_purge_ids = Some(ids);
        }
    }
}

fn draw_vault_self_clean_dialog(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if let Some(ids) = app.vault_confirm_purge_ids.clone() {
        if !ui.is_dialog_open("fxclear_purge_vault_aged") {
            ui.open_dialog("fxclear_purge_vault_aged");
        }
        let est_bytes: u64 = app.vault_batches.iter().filter(|b| ids.contains(&b.id)).map(|b| b.total_bytes()).sum();
        let n = ids.len();
        if ui.alert_dialog("fxclear_purge_vault_aged", format!("彻底释放 {} 个超期保险箱批次？", n))
            .description(format!("这 {} 个批次中存放的物品（约 {}）将被永久删除，无法再一键放回原处！请确认其中文件已经不再需要还原。确认释放空间？", n, format_bytes(est_bytes)))
            .cancel("取消")
            .confirm("永久释放")
            .danger()
            .confirmed()
        {
            app.vault_confirm_purge_ids = None;
            let days = VAULT_AGE_PRESETS[app.vault_purge_days_idx.min(VAULT_AGE_PRESETS.len() - 1)].0;
            app.run_purge_vault_older_than(days, ids, false);
        }
        if ui.dialog_dismissed("fxclear_purge_vault_aged") {
            app.vault_confirm_purge_ids = None;
        }
    }
}
