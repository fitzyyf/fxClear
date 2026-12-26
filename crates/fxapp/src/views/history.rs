use cpui::{IconName, Ui};

use crate::state::FxClearApp;
use crate::views::kit::{self, RowSpec};
use fxcore::models::format_bytes;

pub fn render_history_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let stored_total: u64 = app.vault_batches.iter().map(|b| b.total_bytes()).sum();
    let total_freed: u64 = app.history.iter().map(|h| h.freed_bytes).sum();
    let surface = ui.theme().surface;

    ui.column().w_fill().h_fill().children(|ui| {
        ui.row().w_fill().px(22).pt(16).pb(6).justify_between().items_center().children(|ui| {
            ui.row().items_center().gap(10).children(|ui| {
                ui.text("保险箱与记录").font_bold().text_size(20).line_height(26);
                ui.badge(format!("{} 批可还原", app.vault_batches.len())).primary();
            });
            ui.row().gap(8).children(|ui| {
                if ui.button("清空历史日志").small().ghost().disabled(app.history.is_empty()).clicked() {
                    app.confirm_clear_history = true;
                }
                if ui.button("刷新").icon(IconName::Refresh).small().outline().clicked() {
                    app.history = fxcore::history::load_history();
                    app.refresh_vault_batches();
                }
            });
        });

        kit::stat_rail(ui, &[
            ("保险箱暂存", format_bytes(stored_total), IconName::Archive),
            ("累计已释放", format_bytes(total_freed), IconName::Sparkle),
            ("清理次数", format!("{} 次", app.history.len()), IconName::History),
        ]);

        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().px(20).pt(2).pb(24).gap(14).children(|ui| {
                // ===== 保险箱批次列表（安全感主视觉） =====
                kit::panel(ui, |ui| {
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text("保险箱暂存物品").text_size(15).font_medium().line_height(22);
                        if app.vault_task_running {
                            ui.spinner();
                            let mc = ui.theme().muted_foreground;
                            ui.text("处理中…").text_size(12).text_color(mc);
                        }
                    });
                    if app.vault_batches.is_empty() {
                        let mc = ui.theme().muted_foreground;
                        ui.text("保险箱目前是空的。清理时选「保险箱」，东西会先暂存在这里随时还原。").text_size(13).line_height(20).text_color(mc);
                    }

                    let batches = app.vault_batches.clone();
                    let mut restore_id: Option<String> = None;
                    let mut purge_id: Option<String> = None;
                    for b in &batches {
                        let row_key = format!("vault:{}", b.id);
                        let path_str = b.entries.iter().take(12).map(|e| e.original_path.as_str()).collect::<Vec<_>>().join("\n");
                        let detail_s = format!("{} · {} 个条目，原路径清单：\n{}", b.date_text, b.entries.len(), if b.entries.len() > 12 { format!("{path_str}\n…共 {} 项", b.entries.len()) } else { path_str });
                        let b_cnt_str = format!("{} 项", b.exists_count());
                        let spec = RowSpec::new(IconName::Archive, kit::hue_on(0xA78BFA, surface), &b.title)
                            .badge(&b_cnt_str, 1)
                            .size(format_bytes(b.total_bytes()))
                            .detail(&detail_s, None);

                        let mut dummy = false;
                        kit::info_row(ui, &row_key, &mut app.expanded_rows, &mut dummy, false, &spec);
                        ui.row().w_fill().pl(34).pb(2).justify_end().gap(8).children(|ui| {
                            if ui.button("彻底删除").small().ghost().disabled(app.vault_task_running).clicked() {
                                purge_id = Some(b.id.clone());
                            }
                            if ui.button("全部还原").small().primary().disabled(app.vault_task_running).clicked() {
                                restore_id = Some(b.id.clone());
                            }
                        });
                    }
                    if let Some(id) = restore_id {
                        app.run_restore_vault(&id);
                    }
                    if let Some(id) = purge_id {
                        app.confirm_purge_vault = Some(id);
                    }
                });

                // ===== 保险箱自清控制面板（保留全部测试契约标签与状态） =====
                render_vault_self_clean_card(app, ui);

                // ===== 历史操作记录（单行无框列表 + 失败详情收起） =====
                ui.column().w_fill().pt(6).pb(2).children(|ui| {
                    ui.text("历史操作日志").text_size(15).font_medium().line_height(22);
                });

                if app.history.is_empty() {
                    ui.empty("暂无清理记录").icon(IconName::History);
                } else {
                    let records = app.history.clone();
                    let mut remove_record_id: Option<String> = None;
                    for r in &records {

                        let space_line = fxcore::history::space_summary_line(r);
                        let mut detail_full = format!("{} · {}", r.date_text, space_line);
                        if !r.failures.is_empty() {
                            detail_full.push_str(&format!("\n未处理原因：\n{}", r.failures.join("\n")));
                        }
                        let title_c = r.title.clone();
                        let mut dummy = false;
                        let key = format!("his:{}", r.id);
                        let mode_badge = if r.failed_count > 0 { (format!("注意 {}", r.failed_count), 2) } else { (r.mode.clone(), 1) };
                        let spec = RowSpec::new(if r.vault_stored_count > 0 { IconName::Archive } else { IconName::Check },
                            kit::hue_on(if r.vault_stored_count > 0 { 0xA78BFA } else { 0x2FBF8F }, surface), &title_c)
                            .badge(&mode_badge.0, mode_badge.1)
                            .size(format_bytes(r.freed_bytes + r.vault_stored_bytes + r.trashed_bytes))
                            .detail(&detail_full, None);
                        kit::info_row_with_extra(ui, &key, &mut app.expanded_rows, &mut dummy, false, &spec, |ui, _| {
                            if ui.button("移除").small().ghost().tooltip("仅移除这条日志，不影响已清理文件").clicked() {
                                remove_record_id = Some(r.id.clone());
                            }
                        });
                    }
                    if let Some(rid) = remove_record_id {
                        app.history.retain(|r| r.id != rid);
                        match fxcore::history::delete_history_record(&rid) {
                            Ok(_) => app.toasts.push(("已移除这条清理记录（未改动任何文件）".into(), 0)),
                            Err(e) => app.toasts.push((format!("移除记录失败: {e}"), 2)),
                        }
                    }
                }
            });
        });
    });

    // ===== 全局确认弹窗（与原状态流完全一致，移到滚动区外根级渲染确保 modal 不被裁剪） =====
    if app.confirm_purge_vault.is_some() && !ui.is_dialog_open("fxclear_purge_vault") {
        ui.open_dialog("fxclear_purge_vault");
    }
    if app.confirm_purge_vault.is_some() {
        if ui.alert_dialog("fxclear_purge_vault", "彻底清空这批保险箱物品？")
            .description("清空后这些文件将被永久删除，无法再还原。确认不再需要它们？")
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

    if app.confirm_clear_history && !ui.is_dialog_open("fxclear_clear_history") {
        ui.open_dialog("fxclear_clear_history");
    }
    if app.confirm_clear_history {
        if ui.alert_dialog("fxclear_clear_history", "清空全部历史操作日志？")
            .description("只移除这里的文字记录，不删除任何文件，也不会动保险箱里的物品。")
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
    let preset_days = VAULT_AGE_PRESETS[idx].0;
    let (ids, exp_bytes) = expired_preview(&app.vault_batches, now_ts, preset_days);
    let exp_count = ids.len();
    let stored_total: u64 = app.vault_batches.iter().map(|b| b.total_bytes()).sum();

    let mut new_idx = idx;
    let mut do_release_expired = false;
    let mut cur_auto_days = app.config.vault_auto_purge_days;
    let surface = ui.theme().surface;

    ui.column().w_fill().bg(surface).rounded(14.0).px(14).py(12).gap(8).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.text("保险箱自清").text_size(15).font_medium().line_height(22);
            let mc = ui.theme().muted_foreground;
            ui.text(format!("{} 批 · {}", app.vault_batches.len(), format_bytes(stored_total))).text_size(12).text_color(mc);
        });

        // 图形化体积占用条（超期部分橙、正常部分紫）
        ui.column().w_fill().children(|ui| {
            let norm_b = stored_total.saturating_sub(exp_bytes);
            kit::stacked_bar(ui, &[(norm_b, kit::hue_on(0xA78BFA, surface)), (exp_bytes, kit::hue_on(0xE09138, surface))], 6.0);
        });

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.tabs(&mut new_idx, &[(0usize, "超7天"), (1, "超30天"), (2, "超90天"), (3, "超180天")]);
            if exp_count > 0 {
                ui.badge(format!("可省 {}", format_bytes(exp_bytes))).warning();
            }
            ui.spacer();
            if ui.button(format!("释放这些批次 ({})", exp_count)).small().danger().disabled(exp_count == 0 || app.vault_task_running).clicked() {
                do_release_expired = true;
            }
        });

        let auto_idx_init: usize = match cur_auto_days {
            0 => 0, 1..=30 => 1, 31..=90 => 2, _ => 3,
        };
        let mut a_idx = auto_idx_init;
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            let mc2 = ui.theme().muted_foreground;
            ui.text("自动释放").text_size(13).text_color(mc2);
            ui.tabs(&mut a_idx, &[(0usize, "不自动"), (1, "满30天"), (2, "满90天"), (3, "满180天")]);
        });
        if a_idx != auto_idx_init {
            cur_auto_days = match a_idx { 0 => 0, 1 => 30, 2 => 90, _ => 180 };
        }
    });

    app.vault_purge_days_idx = new_idx;
    if cur_auto_days != app.config.vault_auto_purge_days {
        app.config.vault_auto_purge_days = cur_auto_days;
        app.save_cfg();
        app.toasts.push((if cur_auto_days > 0 { format!("已开启保险箱满 {} 天自动释放", cur_auto_days) } else { "已关闭保险箱自动过期释放".to_string() }, 0));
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
            .description(format!("这 {} 个批次（约 {}）将被永久删除，无法再还原。确认释放空间？", n, format_bytes(est_bytes)))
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
