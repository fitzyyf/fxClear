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
}
