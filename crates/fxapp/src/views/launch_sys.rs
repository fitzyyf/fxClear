use cpui::Ui;
use fxcore::launch_tweaks::{LaunchItem, LaunchScope};
use fxcore::tcc_cleaner::TccOrphanRow;

use crate::state::FxClearApp;

// ==================== 启动项管理页 ====================

pub fn render_launch_items_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.launch_started && !app.launch_loading {
        app.launch_loading = true;
        app.launch_started = true;
        let tx = app.tx.clone();
        let show_apple = app.launch_show_apple;
        if let Some(w) = app.waker.clone() {
            std::thread::spawn(move || {
                let items = fxcore::launch_tweaks::list_launch_items(show_apple);
                let _ = tx.send(crate::worker::WorkerMsg::LaunchItemsLoaded(items));
                w.wake();
            });
        }
    }

    let mut refresh = false;

    ui.column().w_fill().h_fill().px(20).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("启动项与后台服务").font_bold().text_size(18);
                ui.text("管理开机自启的后台守护任务（LaunchAgents / LaunchDaemons），禁用后可随时一键恢复").text_sm().muted();
            });
            if ui.button("刷新").small().outline().disabled(app.launch_loading || app.launch_busy).clicked() {
                refresh = true;
            }
        });

        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text_input(&mut app.launch_search).placeholder("搜索任务名或程序路径…").icon(cpui::IconName::Search).w_fill();
            ui.tabs(&mut app.launch_filter_tab, &[(0usize, "全部启用"), (1, "当前用户"), (2, "系统守护"), (3, "已禁用（可恢复）")]);
        });
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.checkbox(&mut app.launch_show_apple, "显示 Apple 系统自带启动项");
            if app.launch_loading || app.launch_busy {
                ui.row().gap(6).items_center().children(|ui| {
                    ui.spinner();
                    ui.text(if app.launch_busy { "正在修改启动状态（系统项可能弹出密码框）…" } else { "正在读取…" }).text_sm().muted();
                });
            } else {
                ui.text("禁用的 plist 会备份到保险箱目录，点「恢复」即可还原并重新加载").text_sm().muted();
            }
        });

        if let Some((msg, ok)) = app.launch_status.take() {
            app.toasts.push((msg, if ok { 0 } else { 2 }));
        }

        let q = app.launch_search.trim().to_lowercase();
        let items: Vec<LaunchItem> = app.launch_items.iter().filter(|it| {
            match app.launch_filter_tab {
                0 if !it.is_enabled => return false,
                1 if it.scope != LaunchScope::UserAgent || !it.is_enabled => return false,
                2 if it.scope != LaunchScope::UserAgent && it.scope != LaunchScope::SystemDaemon && !it.is_enabled => {
                    if it.scope == LaunchScope::GlobalAgent && it.is_enabled { return true; }
                    return false;
                }
                3 if it.is_enabled => return false,
                _ => {}
            }
            if q.is_empty() { return true; }
            it.label.to_lowercase().contains(&q) || it.program.to_lowercase().contains(&q)
        }).cloned().collect();

        let mut actions: Vec<(LaunchItem, u8)> = Vec::new();

        ui.scroll().w_fill().h_fill().pt(6).children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
            if items.is_empty() && !app.launch_loading {
                ui.text("当前筛选下没有启动项（勾选「显示 Apple 系统自带启动项」可查看更多）。").text_sm().muted().mt(10);
            }
            for it in &items {
                let mut do_toggle = false;
                let mut do_restart = false;
                let lbl = it.label.clone();
                let prog = if it.program.is_empty() { "（由 Bundle 内部定义程序路径）".to_string() } else { it.program.clone() };
                let orig = it.original_path.clone();
                let scope_l = it.scope.label().to_string();
                let is_enabled = it.is_enabled;
                let status_txt = if !is_enabled {
                    "已禁用".to_string()
                } else if let Some(pid) = it.pid {
                    format!("运行中 · PID {pid}")
                } else if it.is_loaded {
                    "已加载（按需触发）".to_string()
                } else {
                    "已启用（下次登录加载）".to_string()
                };
                let status_tone = if !is_enabled { 2 } else if it.pid.is_some() { 0 } else { 1 };

                ui.column().w_fill().py(10).gap(5).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(&lbl).font_medium().text_sm().w_fill().truncate();
                        ui.badge(&scope_l);
                        match status_tone {
                            0 => { ui.badge(&status_txt).success(); }
                            1 => { ui.badge(&status_txt).primary(); }
                            _ => { ui.badge(&status_txt).warning(); }
                        };
                    });
                    ui.text(&prog).text_sm().mono().muted().truncate().w_fill();
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text(short_path(&orig)).text_sm().muted().mono().truncate().w_fill();
                        ui.row().gap(6).children(|ui| {
                            if is_enabled {
                                if ui.button("重启").small().ghost().disabled(app.launch_busy).clicked() { do_restart = true; }
                                if ui.button("禁用").small().danger().disabled(app.launch_busy).clicked() { do_toggle = true; }
                            } else if ui.button("恢复启用").small().primary().disabled(app.launch_busy).clicked() {
                                do_toggle = true;
                            }
                        });
                    });
                    hairline(ui);
                });

                if do_toggle { actions.push((it.clone(), if is_enabled { 0 } else { 1 })); }
                if do_restart { actions.push((it.clone(), 2)); }
            }
            });
        });

        for (it, kind) in actions {
            app.launch_busy = true;
            let tx = app.tx.clone();
            if let Some(w) = app.waker.clone() {
                std::thread::spawn(move || {
                    let r = if kind == 2 {
                        fxcore::launch_tweaks::restart_launch_now(&it)
                    } else {
                        fxcore::launch_tweaks::set_launch_enabled(&it, kind == 1)
                    };
                    let _ = tx.send(crate::worker::WorkerMsg::LaunchActionDone(r));
                    w.wake();
                });
            }
        }

        if refresh {
            app.launch_loading = true;
            let show_apple = app.launch_show_apple;
            let tx = app.tx.clone();
            if let Some(w) = app.waker.clone() {
                std::thread::spawn(move || {
                    let items = fxcore::launch_tweaks::list_launch_items(show_apple);
                    let _ = tx.send(crate::worker::WorkerMsg::LaunchItemsLoaded(items));
                    w.wake();
                });
            }
        }
    });
}

fn short_path(p: &str) -> String {
    if let Some(h) = std::env::home_dir() {
        let hs = h.to_string_lossy();
        if let Some(r) = p.strip_prefix(hs.as_ref()) { return format!("~{r}"); }
    }
    p.to_string()
}

fn hairline(ui: &mut Ui<'_>) {
    let c = ui.theme().border;
    ui.row().w_fill().h(1).bg(c).children(|_| {});
}

// ==================== 权限残留清理 + 隐藏开关页 ====================

pub fn render_privacy_tweaks_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.priv_started {
        app.priv_started = true;
        app.start_privacy_scan_all();
    }

    ui.column().w_fill().h_fill().px(20).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("权限残留清理与系统开关").font_bold().text_size(18);
                ui.text("清掉已卸载软件遗留的隐私授权与通知列表记录；调节系统隐藏偏好").text_sm().muted();
            });
            if ui.button("重新扫描").small().outline().disabled(app.priv_loading || app.priv_busy).clicked() {
                app.start_privacy_scan_all();
            }
        });

        draw_fda_card(app, ui);

        ui.tabs(&mut app.priv_tab, &[(0usize, "过期权限与通知残留"), (1, "隐藏系统开关")]);

        if app.priv_tab == 0 {
            render_privacy_clean_tab(app, ui);
        } else {
            render_tweaks_tab(app, ui);
        }
    });
}

fn render_privacy_clean_tab(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if let Some((msg, ok)) = app.priv_status.take() {
        app.toasts.push((msg, if ok { 0 } else { 2 }));
    }

    ui.scroll().w_fill().h_fill().children(|ui| {
        ui.column().w_fill().gap(16).children(|ui| {
            // ===== 1. 通知列表残留（无需特殊权限，直接读得到） =====
            ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text(format!("通知列表残留（系统设置 → 通知 里残留的名字）— 共 {} 条", app.notif_orphans.len())).font_semibold().text_size(14);
                    let all_n = app.notif_orphans.len();
                    let sel_n = app.notif_checked.len();
                    ui.row().gap(6).children(|ui| {
                        if ui.button("全选").small().ghost().disabled(all_n == 0 || app.priv_busy).clicked() {
                            app.notif_checked = app.notif_orphans.iter().map(|o| o.ncprefs_index).collect();
                        }
                        if ui.button("清理勾选的残留通知记录").small().primary().disabled(sel_n == 0 || app.priv_busy).clicked() {
                            let sel: Vec<usize> = app.notif_checked.iter().copied().collect();
                            app.start_clean_notif(sel);
                        }
                    });
                });
                ui.text("已卸载软件仍会占在通知设置列表里。点击「清理」会先备份原配置，再通过系统默认设置接口移除这些已卸载条目，不影响任何已安装软件的通知。").text_sm().muted().w_fill();

                if app.notif_orphans.is_empty() {
                    ui.text(if app.priv_loading { "正在扫描通知记录…" } else { "通知列表很干净，没有发现已卸载软件残留条目。" }).text_sm().muted();
                }

                let items = app.notif_orphans.clone();
                for o in &items {
                    let mut c = app.notif_checked.contains(&o.ncprefs_index);
                    let idx = o.ncprefs_index;
                    let bid = o.bundle_id.clone();
                    let path = short_path(&o.app_path);
                    ui.row().w_fill().gap(10).items_center().py(2).children(|ui| {
                        ui.checkbox(&mut c, "");
                        ui.text(&bid).text_sm().mono().w(280).truncate();
                        ui.text(path).text_sm().muted().truncate().w_fill();
                    });
                    if c { app.notif_checked.insert(idx); } else { app.notif_checked.remove(&idx); }
                }
                hairline(ui);
            });

            // ===== 2. TCC 隐私权限残留（完全磁盘访问/屏幕录制/辅助功能等） =====
            ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
                let fda_ok = app.priv_fda_ok;
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text(if fda_ok { format!("隐私权限库残留记录 — 检出 {} 条", app.tcc_rows.len()) } else { "隐私权限库残留记录（完全磁盘访问 / 屏幕录制 / 辅助功能…）".to_string() }).font_semibold().text_size(14);
                    if fda_ok && !app.tcc_rows.is_empty() {
                        if ui.button("清理勾选的授权残留").small().danger().disabled(app.tcc_checked.is_empty() || app.priv_busy).clicked() {
                            let sel: Vec<TccOrphanRow> = app.tcc_rows.iter().filter(|r| app.tcc_checked.contains(&tcc_key(r))).cloned().collect();
                            app.start_clean_tcc_rows(sel);
                        }
                    }
                });

                if fda_ok {
                    ui.text("你已开启完全磁盘访问，可以直接读取隐私权限数据库并精确比对已卸载软件（清理时会弹出 1 次密码框并先备份数据库）。").text_sm().muted();
                    if app.tcc_rows.is_empty() && !app.priv_loading {
                        ui.text("未发现已卸载软件遗留的隐私权限授权记录。").text_sm().muted();
                    }
                    let rows = app.tcc_rows.clone();
                    for r in rows.iter().take(200) {
                        let key = tcc_key(r);
                        let mut c = app.tcc_checked.contains(&key);
                        let k_clone = key.clone();
                        ui.row().w_fill().gap(8).items_center().py(2).children(|ui| {
                            ui.checkbox(&mut c, "");
                            ui.text(&r.client).text_sm().mono().w(320).truncate();
                            ui.badge(&r.auth_label);
                            if r.source_db == "system" { ui.text("系统级").text_sm().muted(); } else { ui.text("用户级").text_sm().muted(); }
                        });
                        if c { app.tcc_checked.insert(k_clone); } else { app.tcc_checked.remove(&k_clone); }
                    }
                } else {
                    ui.text("未获得完全磁盘访问权限——请按上方「完全磁盘访问权限」卡片中的步骤开启后点击「授权后立即生效」，这里会自动列出残留授权。").text_sm().muted().w_fill();
                }

                hairline(ui);

                // 手动清理输入框（无需 FDA 权限即可用！）
                ui.text("直接点名清理（不用等权限开启，输入已卸载软件的 Bundle ID 即可）：").text_sm().font_medium();
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut app.tcc_manual_bid).placeholder("例如 com.example.oldapp（勿填仍在使用的软件）").w_fill();
                    if ui.button("清理它的全部权限记录").small().primary().disabled(app.tcc_manual_bid.trim().is_empty() || app.priv_busy).clicked() {
                        let bid = app.tcc_manual_bid.clone();
                        app.start_manual_tcc_reset(bid);
                    }
                });
                // 根据已检测到的通知残留给出 1~4 个可点提示 chip（都是已验证未安装的软件！）
                let hints: Vec<String> = app.notif_orphans.iter().take(4).map(|o| o.bundle_id.clone()).collect();
                if !hints.is_empty() {
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.text("已检出已卸载软件：").text_sm().muted();
                        for h in hints {
                            let hv = h.clone();
                            if ui.button(&h).small().ghost().clicked() {
                                app.tcc_manual_bid = hv;
                            }
                        }
                    });
                }
            });
        });
    });
}

fn tcc_key(r: &TccOrphanRow) -> String {
    format!("{}|{}|{}", r.source_db, r.service, r.client)
}

fn render_tweaks_tab(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if app.simple_toggles.is_empty() && !app.toggles_loading {
        app.toggles_loading = true;
        let tx = app.tx.clone();
        if let Some(w) = app.waker.clone() {
            std::thread::spawn(move || {
                let list = fxcore::launch_tweaks::list_simple_toggles();
                let gk = fxcore::launch_tweaks::gatekeeper_allow_anywhere();
                let gk_supported = fxcore::launch_tweaks::gatekeeper_global_switch_supported();
                let dark = fxcore::launch_tweaks::is_dark_mode();
                let accent = fxcore::launch_tweaks::accent_color_index();
                let (csr, _) = fxcore::launch_tweaks::system_overview();
                let q_apps = fxcore::launch_tweaks::list_quarantined_apps();
                let _ = tx.send(crate::worker::WorkerMsg::TogglesLoaded { list, gk, gk_supported, dark, accent, csr, q_apps });
                w.wake();
            });
        }
    }

    let mut set_gk: Option<bool> = None;
    let mut set_dark: Option<bool> = None;
    let mut set_accent: Option<i32> = None;
    let mut toggle_changes: Vec<(String, bool)> = Vec::new();

    ui.scroll().w_fill().h_fill().children(|ui| {
        ui.column().w_fill().gap(14).children(|ui| {
            // 0. 系统隐私权限开关直达（使用苹果官方准确锚点，直接跳到对应开关列表）
            ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
                ui.text("系统隐私权限开关直达（macOS 系统级开关）").font_semibold().text_size(14);
                ui.text("点击直接跳转到「系统设置 → 隐私与安全性」对应的具体开关列表页（不会停在总览页）：").text_sm().muted().w_fill();
                ui.row().w_fill().gap(6).children(|ui| {
                    for (label, anchor, _desc) in fxcore::macos::privacy_quick_links().into_iter().take(5) {
                        if ui.button(label).small().outline().clicked() {
                            let _ = fxcore::macos::open_privacy_pane(anchor);
                        }
                    }
                });
                ui.row().w_fill().gap(6).children(|ui| {
                    for (label, anchor, _desc) in fxcore::macos::privacy_quick_links().into_iter().skip(5).take(5) {
                        if ui.button(label).small().outline().clicked() {
                            let _ = fxcore::macos::open_privacy_pane(anchor);
                        }
                    }
                });
            });

            // 1. 系统安全 Gatekeeper（根据 macOS 版本能力自适应）
            ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
                ui.text("应用安全（Gatekeeper 隔离保护）").font_semibold().text_size(14);
                if app.tweaks_gk_anywhere {
                    ui.badge("当前：Gatekeeper 已被关闭（ assessments disabled ）").warning();
                } else {
                    ui.badge("当前：Gatekeeper 防护开启（ assessments enabled ）").success();
                }

                if app.tweaks_gk_supported {
                    // macOS 14 及更早：支持全局「允许任何来源」开关
                    ui.text("你的系统支持全局「允许任何来源」开关（修改需输入一次管理员密码）。").text_sm().muted().w_fill();
                    ui.row().w_fill().justify_end().children(|ui| {
                        if ui.button(if app.tweaks_gk_anywhere { "恢复默认保护" } else { "开启允许任何来源…" }).small().danger().disabled(app.priv_busy).clicked() {
                            set_gk = Some(!app.tweaks_gk_anywhere);
                        }
                    });
                } else {
                    // macOS 15+：全局开关已被 Apple 官方移除，提供按 App 解除隔离放行
                    ui.text("说明：macOS 15（Sequoia）起，Apple 已正式移除全局「任何来源」总开关（spctl --master-disable 已被废弃），任何工具都无法再全局关闭它。现在官方放行未签名软件的方式是「按单个 App 解除隔离」（等效于右键点「打开」或系统设置里的「仍要打开」）。").text_sm().muted().w_fill();

                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text("扫描下载目录中带隔离标记的 App：").text_sm().font_medium();
                        ui.spacer();
                        if ui.button("选择其他 App 放行…").small().outline().clicked() {
                            ui.show_file_dialog("fxclear_dequarantine_pick", cpui::FileDialog::open_file().title("选择要放行的 .app 应用"));
                        }
                    });

                    if app.quarantined_apps.is_empty() {
                        ui.text("当前在「下载」「桌面」「应用程序」目录中未检测到带隔离属性的 .app（都已正常放行）。").text_sm().muted();
                    }
                    let q_list = app.quarantined_apps.clone();
                    for (name, path) in q_list {
                        let mut do_dq = false;
                        ui.row().w_fill().gap(8).items_center().py(3).children(|ui| {
                            ui.column().w_fill().gap(1).children(|ui| {
                                ui.text(&name).text_sm().font_medium().w_fill().truncate();
                                ui.text(&path).text_sm().mono().muted().truncate();
                            });
                            if ui.button("解除隔离并放行").small().primary().disabled(app.dequarantine_running).clicked() {
                                do_dq = true;
                            }
                        });
                        if do_dq {
                            app.start_dequarantine_app(path);
                        }
                    }
                }
            });

            // 2. 系统颜色（强调色 + 深色）
            ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
                ui.text("系统关键色与外观").font_semibold().text_size(14);
                let mut dark = app.tweaks_dark;
                ui.checkbox(&mut dark, "深色模式（系统全局深色外观）");
                if dark != app.tweaks_dark {
                    set_dark = Some(dark);
                }

                ui.text("系统强调色（按钮、勾选框、焦点框颜色）：").text_sm().muted();
                let accents: [(&str, i32, u32); 8] = [
                    ("蓝（默认）", 0, 0x0A84FF),
                    ("紫", 1, 0xBF5AF2),
                    ("粉", 2, 0xFF375F),
                    ("红", 3, 0xFF453A),
                    ("橙", 4, 0xFF9F0A),
                    ("黄", 5, 0xFFD60A),
                    ("绿", 6, 0x32D74B),
                    ("石墨灰", -2, 0x8E8E93),
                ];
                ui.row().w_fill().gap(6).children(|ui| {
                    for (name, idx, hex) in accents {
                        let is_cur = app.tweaks_accent == idx;
                        ui.column().w_fill().gap(4).children(|ui| {
                            let c = cpui::Color::hex(hex);
                            ui.canvas(cpui::Sizing::FILL, 22).paint(move |p| {
                                let (w, h) = p.size();
                                p.rounded(cpui::Rect::new(0.0, 0.0, w, h), 4.0, c);
                            });
                            if is_cur {
                                ui.text("✓ 当前").text_sm().font_semibold();
                            } else if ui.button(name).small().ghost().clicked() {
                                set_accent = Some(idx);
                            }
                        });
                    }
                });
                ui.text("颜色写入系统全局偏好立即保存，个别已打开的 App 窗口重开后完全变色。").text_sm().muted();
            });

            // 3. 日常实用开关分组（原地更新 simple_toggles 中的 is_on 状态，修复拨动后回弹 bug）
            let cats = ["Finder 与桌面", "Dock 栏", "其他应用"];
            for cat in cats {
                ui.column().w_fill().bordered().rounded_md().p(12).gap(6).children(|ui| {
                    ui.text(cat).font_semibold().text_size(14);
                    for tg in app.simple_toggles.iter_mut().filter(|t| t.category == cat) {
                        let id = tg.id.clone();
                        let before = tg.is_on;
                        ui.row().w_fill().gap(10).items_center().py(3).children(|ui| {
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.text(&tg.title).text_sm().font_medium();
                                ui.text(&tg.detail).text_sm().muted().w_fill();
                            });
                            ui.switch(&mut tg.is_on, "");
                        });
                        hairline(ui);
                        if tg.is_on != before {
                            toggle_changes.push((id, tg.is_on));
                        }
                    }
                });
            }

            ui.text(format!("系统完整性保护（SIP）：{}", app.tweaks_csr_text)).text_sm().muted();
        });
    });

    if let Some(allow) = set_gk {
        if allow {
            // 弹确认警示
            app.confirm_gk_anywhere = true;
        } else {
            app.start_set_gatekeeper(false);
        }
    }
    if app.confirm_gk_anywhere && !ui.is_dialog_open("gk_anywhere_confirm") {
        ui.open_dialog("gk_anywhere_confirm");
    }
    if app.confirm_gk_anywhere {
        if ui.alert_dialog("gk_anywhere_confirm", "确认开启「允许任何来源」？")
            .description("开启后系统将不再拦截未经开发者认证的应用，有恶意软件混入的风险。仅在你确定自己安装来源可信时开启（执行时会弹出 1 次管理员密码框）。随时可以回来一键「恢复默认保护」。")
            .cancel("取消")
            .confirm("我理解风险并开启")
            .danger()
            .confirmed()
        {
            app.confirm_gk_anywhere = false;
            app.start_set_gatekeeper(true);
        }
        if ui.dialog_dismissed("gk_anywhere_confirm") {
            app.confirm_gk_anywhere = false;
        }
    }
    if app.confirm_gk_anywhere && !ui.is_dialog_open("gk_anywhere_confirm") {
        ui.open_dialog("gk_anywhere_confirm");
    }

    if let Some(d) = set_dark {
        app.tweaks_dark = d;
        let _ = fxcore::launch_tweaks::set_dark_mode(d);
    }
    if let Some(a) = set_accent {
        if fxcore::launch_tweaks::set_accent_color_index(a).is_ok() {
            app.tweaks_accent = a;
            app.toasts.push(("系统强调色已更新".into(), 0));
        } else {
            app.toasts.push(("系统强调色写入失败".into(), 2));
        }
    }
    if !toggle_changes.is_empty() {
        let tx = app.tx.clone();
        let w = app.waker.clone();
        std::thread::spawn(move || {
            let mut last_msg = String::new();
            for (id, on) in toggle_changes {
                match fxcore::launch_tweaks::apply_simple_toggle(&id, on) {
                    Ok(m) => last_msg = m,
                    Err(e) => { last_msg = e; }
                }
            }
            // 重新读取真实状态（若系统拒绝了某写入，界面自动回显真实值并提示原因）
            let list = fxcore::launch_tweaks::list_simple_toggles();
            let gk = fxcore::launch_tweaks::gatekeeper_allow_anywhere();
            let gk_supported = fxcore::launch_tweaks::gatekeeper_global_switch_supported();
            let dark = fxcore::launch_tweaks::is_dark_mode();
            let accent = fxcore::launch_tweaks::accent_color_index();
            let (csr, _) = fxcore::launch_tweaks::system_overview();
            let q_apps = fxcore::launch_tweaks::list_quarantined_apps();
            let _ = tx.send(crate::worker::WorkerMsg::TogglesRefreshed { list, gk, gk_supported, dark, accent, csr, q_apps, toast: Some(last_msg) });
            if let Some(wk) = w { wk.wake(); }
        });
    }

    // 处理单 App 解除隔离后台结果
    if let Some((msg, ok)) = app.dequarantine_toast.take() {
        app.toasts.push((msg, if ok { 0 } else { 2 }));
        let q = fxcore::launch_tweaks::list_quarantined_apps();
        app.quarantined_apps = q;
    }

    if let Some(picked) = ui.file_dialog_result("fxclear_dequarantine_pick") {
        if let Some(first) = picked.first() {
            let ps = first.to_string_lossy().into_owned();
            if ps.ends_with(".app") {
                app.start_dequarantine_app(ps);
            } else {
                app.toasts.push(("请选择 .app 应用包（文件夹形式的 App）".into(), 2));
            }
        }
    }
}

/// 完全磁盘访问权限专属处理卡：实时自动检测权限是否真生效，提供授权引导、假授权清理与一键热生效
fn draw_fda_card(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    // 每 2 秒自动探测一次当前进程是否真正具备完全磁盘访问能力（本地 open 测试，微秒级完成）
    let need_poll = app.fda_poll_last.map(|t| t.elapsed().as_secs_f32() >= 2.0).unwrap_or(true);
    if need_poll {
        app.fda_poll_last = Some(std::time::Instant::now());
        let now_eff = fxcore::fda::check_fda_effective() == fxcore::fda::FdaState::Effective;
        if now_eff && !app.fda_effective {
            // 刚检测到权限生效！自动更新状态并触发一次隐私残留扫描
            app.toasts.push(("✓ 已检测到完全磁盘访问权限生效，正在自动扫描残留授权…".into(), 0));
            app.start_privacy_scan_all();
        }
        app.fda_effective = now_eff;
        if app.fda_effective {
            app.priv_fda_ok = true;
        }
    }
    // 权限页可见期间若有变化请求持续刷新以驱动轮询
    ui.request_repaint_after(std::time::Duration::from_millis(800));

    let eff = app.fda_effective;
    ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text("完全磁盘访问权限（Full Disk Access）").font_bold().text_size(15);
                if eff {
                    ui.badge("✓ 已授权生效").success();
                } else {
                    ui.badge("未开启或未生效").warning();
                }
            });
            ui.text("自动检测中").text_sm().muted();
        });

        ui.text("开启后可深度扫描：系统隐私权限数据库残留授权（TCC）、受保护的隐藏沙盒容器与深层 Library 目录，清理更彻底、更少权限跳过。").text_sm().muted().w_fill();

        if eff {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.text(format!("当前可直接读取隐私授权库，已检出 {} 条 TCC 残留授权记录。", app.tcc_rows.len())).text_sm().muted();
                if ui.button("重新扫描隐私权限残留").small().outline().clicked() {
                    app.start_privacy_scan_all();
                }
            });
        } else {
            // 四步按钮组
            ui.row().w_fill().gap(8).children(|ui| {
                if ui.button("① 打开系统权限面板").small().primary().clicked() {
                    fxcore::fda::open_fda_settings();
                }
                if ui.button("② Finder 定位澄净（拖入列表）").small().outline().clicked() {
                    fxcore::fda::reveal_app_in_finder_for_fda();
                }
                if ui.button("③ 已勾选？点此立即生效").small().primary().tooltip("系统自动保存当前界面状态并原地刷新进程，无需手动重开").clicked() {
                    app.hot_reload_interface_with_fonts();
                }
                if ui.button("修复假授权/旧项").small().danger().outline().tooltip("显示已勾选但实际未生效时使用：清除旧签名残留授权后重新添加").clicked() {
                    app.confirm_reset_fda = true;
                }
            });

            ui.text("操作说明：点①打开列表 → 点②把 Finder 中选中的「澄净.app」拖进列表（或点列表左下「+」找到它）并确保开关已勾选 → 回到这里点③立即生效。若已在列表勾选但卡片仍显示未生效，点「修复假授权/旧项」清理旧签名残留后重加一次。").text_sm().muted().w_fill();
        }
    });

    if app.confirm_reset_fda && !ui.is_dialog_open("fxclear_reset_fda") {
        ui.open_dialog("fxclear_reset_fda");
    }
    if app.confirm_reset_fda {
        if ui.alert_dialog("fxclear_reset_fda", "清理本工具旧授权记录并重新授权？")
            .description("适用于：重新打包或更新后，系统设置列表里显示「澄净」已勾选，但实际无权限的假授权情况。\n\n执行后会把「完全磁盘访问」列表中所有旧的「澄净 / fxClear」条目移除（不会影响其他任何软件），并自动帮你打开权限面板。随后请点「+」重新添加一次「澄净.app」并点击③生效。")
            .cancel("取消")
            .confirm("清除旧授权并打开面板")
            .danger()
            .confirmed()
        {
            app.confirm_reset_fda = false;
            match fxcore::fda::reset_own_fda_records() {
                Ok(msg) => {
                    app.toasts.push((msg, 0));
                    fxcore::fda::open_fda_settings();
                }
                Err(msg) => {
                    app.toasts.push((msg, 2));
                    fxcore::fda::open_fda_settings();
                }
            }
        }
    }
    if ui.dialog_dismissed("fxclear_reset_fda") {
        app.confirm_reset_fda = false;
    }
}
