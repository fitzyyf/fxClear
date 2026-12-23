use cpui::Ui;
use fxcore::models::{format_bytes, RemovalMode};
use fxcore::social_cleaner::{SocialItem, SocialTier};

use crate::state::FxClearApp;
use crate::views::common::{mode_from_index, shorten_home};
use crate::views::shell::{bay_container, foundation_beam, load_strip, top_beam};
use crate::worker::{ExecKind, PendingExec};

fn cached_social_running(app: &mut FxClearApp, app_id: &str, process_names: &[&'static str]) -> bool {
    let due = app.social_running_last_poll.map(|t| t.elapsed().as_secs() >= 3).unwrap_or(true);
    if due {
        app.social_running_last_poll = Some(std::time::Instant::now());
        let need_list: Vec<(&'static str, Vec<&'static str>)> = fxcore::social_cleaner::social_app_profiles()
            .into_iter()
            .map(|p| (p.app_id, p.process_names.to_vec()))
            .collect();
        if let Some(w) = app.waker.clone() {
            let tx = app.tx.clone();
            std::thread::spawn(move || {
                let mut m = std::collections::HashMap::new();
                for (id, names) in need_list {
                    m.insert(id.to_string(), !fxcore::social_cleaner::find_exact_process_pids(&names).is_empty());
                }
                let _ = tx.send(crate::worker::WorkerMsg::SocialRunningMap(m));
                w.wake();
            });
        }
    }
    if let Some(&v) = app.social_running_cache.get(app_id) { return v; }
    // 首次缓存尚未返回时后台立即算一次返回（只此一次，绝不每帧重复执行）
    if app.social_running_cache.is_empty() {
        !fxcore::social_cleaner::find_exact_process_pids(process_names).is_empty()
    } else {
        false
    }
}

pub fn render_social_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.social_started && !app.social_loading {
        app.start_social_scan();
    }

    // 应用过滤 Tab
    let apps_in_view: Vec<&str> = {
        let mut v: Vec<&str> = Vec::new();
        for n in ["企业微信", "微信", "QQ", "Telegram", "钉钉", "飞书"] {
            if app.social_items.iter().any(|i| i.app_name == n) {
                v.push(n);
            }
        }
        v
    };

    let mut rescan = false;
    let mut filter_change = false;

    top_beam(ui, "", "社交软件与聊天记录", "缓存归缓存、文件归文件、聊天文字归聊天——分级保护，绝不把聊天数据库当垃圾乱删", |ui| {
        if ui.button("重新扫描").small().outline().disabled(app.social_loading || app.exec_running).clicked() {
            rescan = true;
        }
    });

    // 荷载横梁：四级空间统计
    let pure_sz: u64 = app.social_items.iter().filter(|i| i.tier == SocialTier::PureCache).map(|i| i.size_bytes).sum();
    let cloud_sz: u64 = app.social_items.iter().filter(|i| i.tier == SocialTier::CloudRestorableMedia).map(|i| i.size_bytes).sum();
    let media_file_sz: u64 = app.social_items.iter().filter(|i| i.tier == SocialTier::ChatMediaCache || i.tier == SocialTier::ReceivedFiles).map(|i| i.size_bytes).sum();
    let db_sz: u64 = app.social_items.iter().filter(|i| i.tier == SocialTier::ChatTextDatabase).map(|i| i.size_bytes).sum();

    load_strip(ui, &[
        ("L1 安全纯缓存（默认勾）", format_bytes(pure_sz)),
        ("L2 云端可重下媒体", format_bytes(cloud_sz)),
        ("L3/L4 图片缓存与文件", format_bytes(media_file_sz)),
        ("L5 聊天文字库（受保护）", format_bytes(db_sz)),
    ]);

    bay_container(ui, |ui| {
        // 四级风险说明条（简短精准）
        ui.row().w_fill().gap(6).children(|ui| {
            ui.badge("纯缓存·安全").success();
            ui.badge("云端可重下").primary();
            ui.badge("图片缓存·慎清").warning();
            ui.badge("文件/聊天库·保护").danger();
        });
        ui.text("规则一句话：纯网页缓存和日志可放心清（不掉登录、不丢文字）；图片缓存删掉后旧图若服务器已过期就再也打不开；接收文件可能只此一份；聊天文字库绝不拆散单文件删除。").text_sm().muted().w_fill();

        // 应用筛选与快捷勾选条
        ui.row().w_fill().justify_between().items_center().gap(10).children(|ui| {
            ui.row().gap(4).items_center().children(|ui| {
                let mut tab_idx = match app.social_filter.as_str() {
                    "" => 0usize,
                    "企业微信" => 1, "微信" => 2, "Telegram" => 3, "QQ" => 4, "钉钉" => 5, "飞书" => 6,
                    _ => 0,
                };
                ui.tabs(&mut tab_idx, &[(0usize, "全部"), (1, "企业微信"), (2, "微信"), (3, "Telegram"), (4, "QQ"), (5, "钉钉"), (6, "飞书")]);
                let new_f = ["", "企业微信", "微信", "Telegram", "QQ", "钉钉", "飞书"][tab_idx];
                if new_f != app.social_filter {
                    app.social_filter = new_f.to_string();
                    filter_change = true;
                }
            });
            ui.row().gap(6).children(|ui| {
                if ui.button("只勾安全纯缓存").small().primary().clicked() {
                    app.social_checked = app.social_items.iter().filter(|i| i.tier == SocialTier::PureCache && i.size_bytes > 0).map(|i| i.id.clone()).collect();
                }
                if ui.button("全不选").small().ghost().clicked() {
                    app.social_checked.clear();
                }
            });
        });
        let _ = filter_change;

        // 每个已安装/有残留 App 的官方入口操作卡（有对应条目时才显示）
        for app_name in &apps_in_view {
            if !app.social_filter.is_empty() && app.social_filter != *app_name {
                continue;
            }
            let profiles = fxcore::social_cleaner::social_app_profiles();
            if let Some(prof) = profiles.iter().find(|p| p.app_name == *app_name) {
                let installed = prof.app_paths.iter().any(|p| std::path::Path::new(p).exists());
                if !installed { continue; }
                draw_app_official_entry_card(app, ui, prof);
            }
        }

        if app.social_loading {
            ui.row().gap(8).items_center().py(12).children(|ui| {
                ui.spinner();
                ui.text("正在扫描社交软件缓存与统计目录大小（聊天文字内容不会被读取）…").text_sm().muted();
            });
        }

        if app.social_items.is_empty() && !app.social_loading {
            ui.text("未检测到支持范围内社交软件的数据目录（当前支持：微信、企业微信、QQ、Telegram、钉钉、飞书）。").text_sm().muted();
        }

        // L1~L4 可勾选项列表
        let groups_order = ["企业微信", "微信", "Telegram", "QQ", "钉钉", "飞书"];
        for ag_name in groups_order {
            if !app.social_filter.is_empty() && app.social_filter != ag_name { continue; }
            let group: Vec<SocialItem> = app.social_items.iter()
                .filter(|i| i.app_name == ag_name && i.tier != SocialTier::ChatTextDatabase)
                .cloned()
                .collect();
            if group.is_empty() { continue; }

            ui.column().w_fill().gap(4).children(|ui| {
                ui.text(format!("{}（可清理缓存与文件 {} 项）", ag_name, group.len())).font_bold().text_size(14);
                ui.column().w_fill().bordered().rounded_md().children(|ui| {
                    for (idx, it) in group.iter().enumerate() {
                        draw_social_row(app, ui, it, idx + 1 < group.len());
                    }
                });
            });
        }

        // ===== 聊天文字记录专区（L5 受保护） =====
        let db_items: Vec<SocialItem> = app.social_items.iter()
            .filter(|i| i.tier == SocialTier::ChatTextDatabase)
            .filter(|i| app.social_filter.is_empty() || app.social_filter == i.app_name)
            .cloned()
            .collect();
        if !db_items.is_empty() {
            ui.column().w_fill().gap(8).pt(6).children(|ui| {
                ui.text("聊天文字记录处理（受保护区 · 不纳入上方勾选）").font_bold().text_size(15);
                ui.text("文字聊天存放在加密的 SQLite 数据库里（同目录还有 .db-wal 日志文件）。直接删单个文件会把数据库弄坏！给你两种安全方式：").text_sm().muted().w_fill();

                for d in &db_items {
                    draw_chatdb_card(app, ui, d);
                }
            });
        }

        // 底部状态提示条（例如整组入保险箱后的说明）
        if !app.social_status_msg.is_empty() {
            ui.column().w_fill().bordered().rounded_md().p(10).children(|ui| {
                ui.text(&app.social_status_msg).text_sm().selectable().w_fill();
            });
        }
    });

    if rescan {
        app.start_social_scan();
    }

    // ===== 底部基础地梁：执行 L1~L4 勾选清理 =====
    let sel_non_db: Vec<SocialItem> = app.social_items.iter()
        .filter(|i| i.tier != SocialTier::ChatTextDatabase && app.social_checked.contains(&i.id))
        .cloned()
        .collect();
    let sel_size: u64 = sel_non_db.iter().map(|i| i.size_bytes).sum();
    let has_caution_or_danger = sel_non_db.iter().any(|i| matches!(i.tier, SocialTier::ChatMediaCache | SocialTier::ReceivedFiles));

    foundation_beam(ui, |ui| {
        ui.column().w_fill().gap(3).children(|ui| {
            ui.text(format!("已勾选 {} 项 · 合计约 {}", sel_non_db.len(), format_bytes(sel_size))).font_semibold();
            let note = if sel_non_db.is_empty() {
                "未勾选任何项目（默认已勾选 L1 安全纯缓存）"
            } else if has_caution_or_danger {
                "注意：你勾选了图片缓存或接收文件！请确认已接受旧图可能过期或文件需先另存的说明"
            } else {
                "当前全部是安全纯缓存，可放心清理"
            };
            ui.text(note).text_sm().muted().w_fill();
        });

        let mut m = app.social_mode_idx;
        ui.tabs(&mut m, &[(0usize, "保险箱（可还原）"), (1, "废纸篓"), (2, "彻底删除")]);
        if m != app.social_mode_idx { app.social_mode_idx = m; }

        if ui.button("清理勾选的缓存与文件").primary().disabled(sel_non_db.is_empty() || app.exec_running || app.social_loading).clicked() {
            let mode = mode_from_index(app.social_mode_idx);
            let planned = fxcore::social_cleaner::plan_non_db_items(&sel_non_db);
            let warn = if has_caution_or_danger {
                Some(format!("本次勾选包含「图片/视频缓存」或「接收文件」共 {} 项：\n\n1. 清理后文字聊天文字消息仍然保留，但旧图片/旧视频若服务器已过期将无法再次查看；\n2. 接收文件可能是唯一副本，请确保重要文件已另存。\n{}", sel_non_db.len(),
                    if mode == RemovalMode::Vault { "已选择「保险箱」模式，误清可随时在清理记录中还原。" } else if mode == RemovalMode::Trash { "已选择「废纸篓」模式（部分沙盒目录若被系统拒绝入篓可在结果中查看）。" } else { "警告：已选择「彻底删除」模式，删除后不可恢复！" }))
            } else { None };

            app.pending_exec = Some(PendingExec {
                kind: ExecKind::CleanSocial,
                history_title: format!("社交缓存清理（{} 项）", sel_non_db.len()),
                dialog_title: "确认清理勾选的社交软件缓存与文件？".into(),
                mode,
                items: planned,
                terminate_app: None,
                target: None,
                admin_count: 0,
                has_command: false,
                est_bytes: sel_size,
                extra_warning: warn,
            });
            app.open_confirm_now = true;
        }
    });
}

fn draw_app_official_entry_card(app: &mut FxClearApp, ui: &mut Ui<'_>, prof: &fxcore::social_cleaner::SocialAppProfile) {
    let running = cached_social_running(app, prof.app_id, prof.process_names);
    let guide = prof.official_guide.to_string();
    let app_name = prof.app_name.to_string();
    let url_scheme = prof.url_scheme.to_string();
    let app_path = prof.app_paths.first().map(|s| s.to_string()).unwrap_or_default();

    let mut open_official = false;
    let mut quit_app = false;

    ui.row().w_fill().bg_muted().rounded_md().px(10).py(8).gap(8).items_center().children(|ui| {
        ui.column().w_fill().gap(3).children(|ui| {
            ui.row().gap(6).items_center().children(|ui| {
                ui.text(format!("{} 官方存储管理", &app_name)).text_sm().font_semibold();
                if running {
                    ui.badge("运行中").warning();
                } else {
                    ui.badge("已退出").success();
                }
            });
            ui.text(format!("清理聊天文字首选官方入口：{guide}")).text_sm().muted().w_fill();
        });
        if running {
            if ui.button("先安全退出软件").small().outline().disabled(app.social_quitting).clicked() {
                quit_app = true;
            }
        }
        if ui.button("打开软件").small().primary().clicked() {
            open_official = true;
        }
    });

    if open_official {
        if !url_scheme.is_empty() {
            let _ = std::process::Command::new("/usr/bin/open").arg(&url_scheme).spawn();
        } else if !app_path.is_empty() {
            let _ = std::process::Command::new("/usr/bin/open").arg("-a").arg(&app_path).spawn();
        }
        app.toasts.push((format!("已打开{}。{}", app_name, guide), 0));
    }
    if quit_app {
        app.social_quitting = true;
        let profile_clone = fxcore::social_cleaner::SocialAppProfile {
            app_id: prof.app_id, app_name: prof.app_name, bundle_id: prof.bundle_id,
            app_paths: prof.app_paths, process_names: prof.process_names, url_scheme: prof.url_scheme,
            official_guide: prof.official_guide, db_dirs_names: prof.db_dirs_names,
        };
        let tx = app.tx.clone();
        if let Some(w) = app.waker.clone() {
            std::thread::spawn(move || {
                let r = fxcore::social_cleaner::quit_social_app_gracefully(&profile_clone);
                let _ = tx.send(crate::worker::WorkerMsg::SocialQuitDone(r));
                w.wake();
            });
        }
    }
}

fn draw_social_row(app: &mut FxClearApp, ui: &mut Ui<'_>, it: &SocialItem, show_sep: bool) {
    let mut c = app.social_checked.contains(&it.id);
    let id = it.id.clone();
    let title = it.title.clone();
    let detail = it.detail.clone();
    let path_short = shorten_home(&it.path);
    let size_str = if it.size_known { format_bytes(it.size_bytes) } else { "统计中…".into() };
    let tier = it.tier;

    ui.column().w_fill().px(12).py(8).gap(3).children(|ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.checkbox(&mut c, "");
            ui.column().w_fill().gap(2).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text(&title).text_sm().font_medium().w_fill().truncate();
                    match tier {
                        SocialTier::PureCache => { ui.badge(tier.label()).success(); }
                        SocialTier::CloudRestorableMedia => { ui.badge(tier.label()).primary(); }
                        SocialTier::ChatMediaCache => { ui.badge(tier.label()).warning(); }
                        SocialTier::ReceivedFiles => { ui.badge(tier.label()).danger(); }
                        SocialTier::ChatTextDatabase => { ui.badge("受保护"); }
                    };
                });
            });
            ui.text(&size_str).text_sm().mono().font_semibold().w(92).text_align(cpui::Align::End);
        });
        ui.row().w_fill().pl(26).children(|ui| {
            ui.text(&detail).text_sm().muted().line_clamp(2).w_fill();
        });
        ui.row().w_fill().pl(26).children(|ui| {
            ui.text(&path_short).text_sm().mono().muted().truncate();
        });
    });
    if show_sep { hairline(ui); }
    if c { app.social_checked.insert(id); } else { app.social_checked.remove(&id); }
}

fn draw_chatdb_card(app: &mut FxClearApp, ui: &mut Ui<'_>, d: &SocialItem) {
    let profs = fxcore::social_cleaner::social_app_profiles();
    let prof_opt = profs.into_iter().find(|p| p.app_id == d.app_id);
    let running = prof_opt.as_ref().map(|p| cached_social_running(app, p.app_id, p.process_names)).unwrap_or(false);

    let sz = if d.size_known { format_bytes(d.size_bytes) } else { "统计中…".into() };
    let path_short = shorten_home(&d.path);
    let mut open_official = false;
    let mut request_reset = false;
    let db_id = d.id.clone();
    let dpath = d.path.clone();

    ui.column().w_fill().bordered().rounded_md().p(10).gap(6).children(|ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.badge("文字聊天受保护").primary();
            ui.text(&d.title).text_sm().font_semibold().w_fill().truncate();
            ui.text(&sz).text_sm().mono().font_semibold();
        });
        ui.text(&path_short).text_sm().mono().muted().truncate().w_fill();
        ui.text(&d.detail).text_sm().muted().w_fill();

        ui.row().w_fill().justify_between().items_center().pt(4).children(|ui| {
            if running {
                ui.text("软件正在运行：整组重置已锁定（须先退出）").text_sm().muted();
            } else {
                ui.text("软件已退出：可选择官方清理或整组保险箱").text_sm().muted();
            }
            ui.row().gap(8).children(|ui| {
                if ui.button("用官方入口清理（推荐）").small().outline().clicked() {
                    open_official = true;
                }
                if ui.button("整组打包入保险箱（清空本机聊天库）").small().danger().disabled(running || app.social_db_busy).clicked() {
                    request_reset = true;
                }
            });
        });
    });

    if open_official {
        if let Some(p) = &prof_opt {
            let _ = fxcore::social_cleaner::launch_social_app(p);
            app.toasts.push((format!("已打开{}，请在软件内操作：{}", p.app_name, p.official_guide), 0));
        }
    }

    if request_reset {
        app.social_reset_target = Some((d.app_id.clone(), vec![dpath]));
        app.social_reset_confirm_text.clear();
    }

    // 确认弹窗：输入确认词「清空聊天」+ 提示可一键还原
    if let Some((ref app_id, ref dirs)) = app.social_reset_target.clone() {
        if app.social_reset_target.is_some() && !app.social_reset_target.as_ref().map(|_| dirs.is_empty()).unwrap_or(true) {
            draw_reset_dialog(app, ui, &app_id, &dirs);
        }
        let _ = db_id;
    }
}

fn draw_reset_dialog(app: &mut FxClearApp, ui: &mut Ui<'_>, app_id: &str, _dirs: &[String]) {
    if !ui.is_dialog_open("fxclear_social_db_reset") {
        ui.open_dialog("fxclear_social_db_reset");
    }
    let profs = fxcore::social_cleaner::social_app_profiles();
    let Some(prof) = profs.into_iter().find(|p| p.app_id == app_id) else { return };
    let still_running = cached_social_running(app, prof.app_id, prof.process_names);
    let ready = app.social_reset_confirm_text.trim() == "确认清空聊天" && !still_running && !app.social_db_busy;

    let mut cancel = false;
    let mut do_quit_first = false;
    let mut do_exec = false;

    ui.dialog("fxclear_social_db_reset").title(format!("确认整组重置{}本机聊天文字数据库？", prof.app_name)).children(|ui| {
        ui.column().w_fill().gap(10).children(|ui| {
            ui.text("这意味着清空这台电脑上的全部本机聊天文字记录（不会删除对方手机上的记录，也不会删除微信/企微服务器漫游期内保留的内容）。").text_sm().w_fill();
            ui.column().w_fill().bg_muted().rounded_md().p(8).gap(4).children(|ui| {
                ui.text("安全保障机制：").text_sm().font_semibold();
                ui.text("1. 绝不拆散单个文件：整个数据库目录连同所有 .db、.db-wal、.db-shm 文件一起原子移动，数据库内部配对 100% 完整。").text_sm().w_fill();
                ui.text("2. 100% 放进保险箱（绝不直接永久删除）：清理后下次打开软件会重新建空白库；只要你没清空保险箱，随时去「清理记录 → 时光机保险箱」点「一键全部放回原处」就能完整恢复所有聊天文字！").text_sm().w_fill();
            });
            if still_running {
                ui.text(format!("检测到{}正在运行！必须完全退出才能安全搬移数据库。", prof.app_name)).text_sm().font_semibold().w_fill();
                if ui.button("帮我先安全退出软件（发送正常退出信号）").small().primary().clicked() {
                    do_quit_first = true;
                }
            }
            ui.text("若确定执行，请在下方输入确认词：确认清空聊天").text_sm().font_medium();
            ui.text_input(&mut app.social_reset_confirm_text).placeholder("输入：确认清空聊天").w_fill();

            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("取消").small().outline().clicked() { cancel = true; }
                if ui.button("整组移入保险箱（可随时还原）").small().danger().disabled(!ready).clicked() {
                    do_exec = true;
                }
            });
        });
    });

    if still_running {
        ui.request_repaint_after(std::time::Duration::from_millis(500));
    }

    if do_quit_first {
        app.social_quitting = true;
        let prof_for_quit = fxcore::social_cleaner::SocialAppProfile {
            app_id: prof.app_id, app_name: prof.app_name, bundle_id: prof.bundle_id, app_paths: prof.app_paths,
            process_names: prof.process_names, url_scheme: prof.url_scheme, official_guide: prof.official_guide, db_dirs_names: prof.db_dirs_names,
        };
        let tx = app.tx.clone();
        if let Some(w) = app.waker.clone() {
            std::thread::spawn(move || {
                let r = fxcore::social_cleaner::quit_social_app_gracefully(&prof_for_quit);
                let _ = tx.send(crate::worker::WorkerMsg::SocialQuitDone(r));
                w.wake();
            });
        }
    }

    if cancel {
        ui.close_dialog("fxclear_social_db_reset");
        app.social_reset_target = None;
    } else if do_exec {
        ui.close_dialog("fxclear_social_db_reset");
        let target = app.social_reset_target.take();
        if let Some((_, dirs)) = target {
            app.social_db_busy = true;
            let tx = app.tx.clone();
            if let Some(w) = app.waker.clone() {
                std::thread::spawn(move || {
                    let r = fxcore::social_cleaner::execute_chatdb_vault_reset(&prof, &dirs);
                    let _ = tx.send(crate::worker::WorkerMsg::SocialChatDbResetDone(r));
                    w.wake();
                });
            }
        }
    } else if app.social_reset_target.is_some() && ui.dialog_dismissed("fxclear_social_db_reset") {
        app.social_reset_target = None;
    }
}

fn hairline(ui: &mut Ui<'_>) {
    let c = ui.theme().border;
    ui.row().w_fill().h(1).bg(c).children(|_| {});
}
