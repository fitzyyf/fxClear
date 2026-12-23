use std::collections::HashSet;
use std::process::Command;

use cpui::{Bitmap, Style, Ui};
use fxcore::models::format_bytes;
use fxcore::system_update::SystemUpdateCategory;
use fxcore::updater::{UpdateCandidate, UpdateKind};

use crate::state::FxClearApp;

fn current_versions_cached() -> (String, String, String) {
    static C: std::sync::OnceLock<(String, String, String)> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let (v, b) = fxcore::system_update::current_macos_versions();
        let s = fxcore::system_update::current_safari_version();
        (v, b, s)
    }).clone()
}

fn filtered_updates(app: &FxClearApp) -> Vec<UpdateCandidate> {
    let q = app.update_search.trim().to_lowercase();
    app.updates
        .iter()
        .filter(|c| {
            if app.updates_only_brew && !c.can_one_click() {
                return false;
            }
            if q.is_empty() { return true; }
            c.name.to_lowercase().contains(&q)
                || c.brew_token.as_deref().unwrap_or("").to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

pub fn render_updates_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let (macos_ver, macos_build, safari_ver) = current_versions_cached();
    let mut copy_toast: Option<String> = None;

    ui.column().w_fill().fill().px(20).py(14).gap(12).children(|ui| {
        // 顶部标题栏
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("应用更新").font_bold().text_size(21);
                ui.text("系统自带应用随 macOS 升级，商店应用走 App Store，Brew 包走官方 brew · 只把真正有新版本的软件列入下方清单").text_sm().muted();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.updates_checking || app.sys_update_checking {
                    if ui.button("正在检查…").small().outline().disabled(true).clicked() {}
                } else if ui.button("检查全部更新").icon(cpui::IconName::Refresh).small().primary().disabled(app.upgrading).clicked() {
                    app.start_check_updates();
                }
            });
        });

        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().gap(12).children(|ui| {
                // ================= 1. 系统与自带应用更新（macOS 官方软件更新） =================
                draw_system_update_card(app, ui, &macos_ver, &macos_build, &safari_ver, &mut copy_toast);

                // ================= 2. App Store 商店渠道卡 =================
                draw_app_store_card(app, ui);

                // ================= 3. 具体待升级软件清单（Brew / App Store(mas) / Sparkle 真实有新版） =================
                let mut tab_val = if app.updates_only_brew { 0usize } else { 1 };
                let mut pick_all = false;
                let mut clear_sel = false;
                let mut start_batch = false;
                let mut cancel_up = false;
                let one_click_ready_count = app.updates.iter().filter(|c| c.can_one_click() && app.update_checked.contains(&c.id)).count();

                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.tabs(&mut tab_val, &[(0usize, "仅一键升级项"), (1, "全部真实新版本")]);
                    ui.text_input(&mut app.update_search).placeholder("搜索软件名或包名…").w_fill();
                });
                app.updates_only_brew = tab_val == 0;

                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.row().gap(6).items_center().children(|ui| {
                        if ui.button("全选可一键升级").small().ghost().disabled(app.upgrading || app.updates_checking).clicked() { pick_all = true; }
                        if ui.button("清空勾选").small().ghost().disabled(app.upgrading || app.updates_checking).clicked() { clear_sel = true; }
                    });
                    ui.row().gap(8).items_center().children(|ui| {
                        if app.upgrading {
                            ui.spinner();
                            ui.text(format!("升级进度 {}/{}", app.upgrades_done, app.upgrades_total)).text_sm().font_medium();
                            if ui.button("取消剩余").small().outline().danger().clicked() { cancel_up = true; }
                        } else if ui.button(format!("升级选中项 ({one_click_ready_count})")).small().primary().disabled(one_click_ready_count == 0 || app.updates_checking).clicked() {
                            start_batch = true;
                        }
                    });
                });

                if pick_all {
                    app.update_checked = app.updates.iter().filter(|c| c.can_one_click()).map(|c| c.id.clone()).collect();
                } else if clear_sel {
                    app.update_checked.clear();
                }
                if start_batch { app.start_upgrade_selected(); }
                if cancel_up { app.cancel_upgrades(); }

                // 状态小结
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    if app.updates_checking {
                        ui.spinner();
                        ui.text(&app.updates_stage).text_sm().muted().w_fill().truncate();
                    } else {
                        let brew_n = app.updates.iter().filter(|c| c.upgradable_via_brew()).count();
                        let one_click_n = app.updates.iter().filter(|c| c.can_one_click()).count();
                        let txt = if app.updates_loaded {
                            format!("本次检查：共 {} 款软件确认有新版本，其中 {} 款可一键升级（Brew 包 {} 个）", app.updates.len(), one_click_n, brew_n)
                        } else {
                            "尚未检查更新——点击右上角「检查全部更新」获取 Brew、Sparkle 与系统最新版本信息".to_string()
                        };
                        ui.text(txt).text_sm().muted().w_fill();
                    }
                });

                // 具体待升级项卡片
                let filtered = filtered_updates(app);
                let rows_with_icons: Vec<(UpdateCandidate, Option<Bitmap>)> = filtered.iter().map(|c| (c.clone(), app.icons.get(&c.path))).collect();
                let mut single_upgrade: Option<String> = None;
                let mut toggle_check: Vec<(String, bool)> = Vec::new();
                let checked_snapshot = app.update_checked.clone();
                let upgrading_now = app.upgrading;

                if rows_with_icons.is_empty() && !app.updates_checking {
                    ui.column().w_fill().bg_muted().rounded_md().p(18).gap(4).items_center().children(|ui| {
                        ui.text(if app.updates_loaded { "太好了，当前检测范围内没有需要升级的软件" } else { "点击右上角「检查全部更新」开始检测新版本" }).font_semibold().text_sm();
                        if app.updates_loaded {
                            ui.text("系统自带应用请查看上方「系统与自带应用更新」卡；App Store 应用请查看上方商店渠道卡。").text_sm().muted();
                        }
                    });
                }

                for (c, bmp) in &rows_with_icons {
                    let can_one = c.can_one_click();
                    let mut chk = checked_snapshot.contains(&c.id);
                    let cid = c.id.clone();
                    let mut act_single = false;
                    let mut act_store = false;
                    let mut act_open = false;

                    ui.card().w_fill().px(12).py(10).children(|ui| {
                        ui.row().w_fill().gap(10).items_center().children(|ui| {
                            if can_one {
                                ui.checkbox(&mut chk, "").disabled(upgrading_now);
                            }
                            if let Some(b) = bmp {
                                ui.image(b).size(36, 36);
                            } else {
                                ui.icon(cpui::IconName::Package).size(28);
                            }
                            ui.column().w_fill().gap(3).children(|ui| {
                                ui.row().w_fill().gap(8).items_center().children(|ui| {
                                    ui.text(&c.name).font_semibold().truncate();
                                    match c.kind {
                                        UpdateKind::BrewCask | UpdateKind::BrewFormula => { ui.badge(c.kind.label()).primary(); }
                                        UpdateKind::AppStore => { ui.badge("App Store 有新版").success(); }
                                        UpdateKind::SelfUpdate => { ui.badge("Sparkle 有新版").warning(); }
                                    }
                                });
                                ui.text(format!("当前 {}  →  新版本 {}", c.current_version, c.latest_version)).text_sm().mono().muted();
                            });
                            if can_one {
                                if ui.button("升级").small().outline().disabled(upgrading_now).clicked() { act_single = true; }
                            } else if c.kind == UpdateKind::AppStore {
                                if ui.button("去 App Store").small().outline().clicked() { act_store = true; }
                            } else if ui.button("打开应用更新").small().ghost().tooltip("打开该应用，通过其内置 Sparkle 自动更新功能升级").clicked() {
                                act_open = true;
                            }
                        });
                    });

                    if can_one && chk != checked_snapshot.contains(&cid) {
                        toggle_check.push((cid.clone(), chk));
                    }
                    if act_single { single_upgrade = Some(cid.clone()); }
                    if act_store { let _ = Command::new("/usr/bin/open").arg("macappstore://showUpdatesPage").spawn(); }
                    if act_open { let _ = Command::new("/usr/bin/open").arg(&c.path).spawn(); }
                }

                for (id, v) in toggle_check {
                    if v { app.update_checked.insert(id); } else { app.update_checked.remove(&id); }
                }
                if let Some(id) = single_upgrade {
                    let mut ids = HashSet::new();
                    ids.insert(id);
                    app.start_upgrade_ids(ids);
                }

                // 实时命令控制台
                ui.column().w_fill().gap(4).pt(4).children(|ui| {
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text("实时命令控制台").text_sm().font_semibold();
                        ui.row().gap(8).items_center().children(|ui| {
                            ui.text(format!("{} 行", app.upgrade_logs.len())).text_sm().muted();
                            if ui.button("清空").small().ghost().clicked() { app.upgrade_logs.clear(); }
                        });
                    });
                    let logs = app.upgrade_logs.clone();
                    let scroll_to_bottom = app.upgrade_scroll_bottom;
                    let bg = ui.theme().muted;
                    let border = ui.theme().border;
                    let (_, area) = ui.container(Style::column().w_fill().h(150.0).bg(bg).rounded(12.0).border(1, border).p(8)).children_with_response(|ui| {
                        ui.scroll().w_fill().h_fill().children(|ui| {
                            if logs.is_empty() {
                                ui.text("尚未执行升级命令。升级输出会实时显示在这里。").text_sm().mono().muted();
                            }
                            for line in &logs { ui.text(line).text_sm().mono(); }
                        });
                    });
                    if scroll_to_bottom {
                        ui.scroll_to_end(&area);
                        app.upgrade_scroll_bottom = false;
                    }
                });
            });
        });
    });

    if let Some(msg) = copy_toast {
        app.toasts.push((msg, 0));
    }
}

fn draw_system_update_card(
    app: &mut FxClearApp,
    ui: &mut Ui<'_>,
    macos_ver: &str,
    macos_build: &str,
    safari_ver: &str,
    copy_toast: &mut Option<String>,
) {
    let accent = ui.theme().accent;
    let mut open_settings = false;
    let mut do_cancel = false;
    let mut retry = false;

    ui.column().w_fill().bordered().rounded_lg().p(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text("系统与自带应用更新").font_bold().text_size(16);
                ui.badge("Apple 官方渠道").primary();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.sys_update_checking {
                    if ui.button("取消检查").small().ghost().clicked() { do_cancel = true; }
                } else {
                    if ui.button("重新检测系统").small().outline().clicked() { retry = true; }
                }
                if ui.button("打开系统更新设置").small().primary().icon(cpui::IconName::Settings).clicked() {
                    open_settings = true;
                }
            });
        });

        // 当前系统与 Safari 版本
        ui.row().w_fill().gap(16).items_center().children(|ui| {
            ui.text(format!("当前 macOS {} ({})", macos_ver, macos_build)).text_sm().mono().muted();
            if !safari_ver.is_empty() {
                ui.text(format!("当前 Safari {}", safari_ver)).text_sm().mono().muted();
            }
        });

        ui.text("Safari、备忘录、日历、邮件、信息、照片、终端等 macOS 自带应用不支持单独在商店或 Brew 更新，全部随 macOS 系统版本（或 Safari 独立安全补丁）一同升级。").text_sm().muted().w_fill();

        // 检测状态内容
        if app.sys_update_checking {
            ui.row().w_fill().bg_muted().rounded_md().px(10).py(8).gap(8).items_center().children(|ui| {
                ui.spinner();
                ui.text(&app.sys_update_stage).text_sm().w_fill();
            });
        } else if !app.sys_update_error.is_empty() {
            ui.row().w_fill().bg_muted().rounded_md().px(10).py(8).gap(8).items_center().children(|ui| {
                ui.badge("检测未完成").warning();
                ui.text(&app.sys_update_error).text_sm().muted().w_fill().line_clamp(2);
            });
        } else if app.sys_update_loaded {
            if app.sys_update_items.is_empty() {
                ui.row().w_fill().bg_muted().rounded_md().px(10).py(8).gap(8).items_center().children(|ui| {
                    ui.badge("已是最新版本").success();
                    ui.text(format!("macOS {} 与系统自带应用均为最新，Apple 服务器暂未提供新的系统更新。", macos_ver)).text_sm().w_fill();
                });
            } else {
                ui.column().w_fill().gap(6).children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.badge(format!("发现 {} 项系统更新", app.sys_update_items.len())).warning();
                        ui.text("点击右上角「打开系统更新设置」在官方界面完成下载安装（需输入开机密码）").text_sm().muted();
                    });
                    for item in &app.sys_update_items {
                        ui.column().w_fill().bg_muted().rounded_md().px(10).py(8).gap(3).children(|ui| {
                            ui.row().w_fill().items_center().gap(8).children(|ui| {
                                let badge_txt = item.category.label();
                                if item.category == SystemUpdateCategory::MacOs { ui.badge(badge_txt).primary(); }
                                else { ui.badge(badge_txt); }
                                ui.text(format!("{} {}", item.title, item.version)).font_semibold().text_sm().truncate();
                                if item.restart_required { ui.badge("需重启").warning(); }
                                if item.size_bytes > 0 { ui.text(format!("约 {}", format_bytes(item.size_bytes))).text_sm().mono().muted(); }
                            });
                            if item.category == SystemUpdateCategory::MacOs {
                                ui.text("更新此版本将同步升级 macOS 内置应用（Safari、备忘录、日历、邮件、信息等）").text_sm().muted();
                            } else if item.category == SystemUpdateCategory::Safari {
                                ui.text("单独升级 Safari 浏览器，无需升级整个 macOS 系统").text_sm().muted();
                            }
                        });
                    }
                });
            }
        } else {
            ui.text("尚未检测系统更新（进入页面时会自动联网检测一次，也可点击右上角「重新检测系统」）。").text_sm().muted();
        }

        // 历史记录 + 终端命令复制
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            let hist_txt = if app.sys_update_history.is_empty() {
                "系统更新由 Apple 官方签名校验，安全放心".to_string()
            } else {
                let latest = &app.sys_update_history[0];
                if !latest.1.is_empty() && latest.0.contains(&latest.1) {
                    format!("最近安装：{}（{}）", latest.0, &latest.2[..latest.2.len().min(10)])
                } else {
                    format!("最近安装：{} {}（{}）", latest.0, latest.1, &latest.2[..latest.2.len().min(10)])
                }
            };
            ui.text(hist_txt).text_sm().muted().truncate();

            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("复制终端升级命令").small().ghost().tooltip("复制到剪贴板，粘贴到「终端」运行（需输入开机密码）").clicked() {
                    ui.copy_text("sudo softwareupdate --install --all");
                    *copy_toast = Some("已复制终端命令：sudo softwareupdate --install --all".into());
                }
                if ui.button("复制只下载不安装命令").small().ghost().clicked() {
                    ui.copy_text("sudo softwareupdate --download --all");
                    *copy_toast = Some("已复制终端命令：sudo softwareupdate --download --all".into());
                }
            });
        });
    });
    let _ = accent;

    if open_settings {
        let ok = fxcore::system_update::open_system_software_update_settings();
        if !ok {
            app.toasts.push(("打开系统设置失败，可在 系统设置 > 通用 > 软件更新 手动打开".into(), 2));
        }
    }
    if do_cancel {
        app.sys_update_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        app.toasts.push(("已请求取消系统更新检测".into(), 1));
    }
    if retry {
        app.start_check_system_update();
    }
}

fn draw_app_store_card(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let mut open_store = false;
    let mut go_market_mas = false;
    let mut upgrade_all_mas = false;

    ui.column().w_fill().bordered().rounded_lg().p(14).gap(8).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text("App Store 应用更新").font_bold().text_size(16);
                ui.badge("独立商店渠道").success();
                if app.app_store_app_count > 0 {
                    ui.text(format!("本机商店应用 {} 个", app.app_store_app_count)).text_sm().muted();
                }
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.mas_installed && !app.mas_outdated_items.is_empty() {
                    if ui.button(format!("一键升级全部 {} 款", app.mas_outdated_items.len())).small().primary().disabled(app.upgrading).clicked() {
                        upgrade_all_mas = true;
                    }
                }
                if ui.button("打开 App Store 更新页").small().outline().clicked() {
                    open_store = true;
                }
            });
        });

        if app.mas_check_done {
            if app.mas_installed {
                if !app.mas_error.is_empty() {
                    ui.text(format!("mas 检测提示：{}", app.mas_error)).text_sm().muted();
                } else if app.mas_outdated_items.is_empty() {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.badge("商店应用已最新").success();
                        ui.text("已通过 mas outdated 比对，App Store 应用当前没有新版本。").text_sm().muted();
                    });
                } else {
                    ui.text(format!("已通过 mas 检测到 {} 款 App Store 应用有新版本，详见下方待升级清单（可勾选一键升级或打开商店更新）。", app.mas_outdated_items.len())).text_sm().font_semibold();
                }
            } else {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("未安装 mas（App Store 命令行工具）时，macOS 不开放商店应用的最新版本查询接口，因此不会把「未升级」应用混进下方列表。").text_sm().muted().w_fill();
                    if ui.button("去软件市场装 mas").small().ghost().clicked() {
                        go_market_mas = true;
                    }
                });
            }
        } else {
            ui.text("正在检测 App Store 更新渠道…").text_sm().muted();
        }
    });

    if open_store {
        let _ = Command::new("/usr/bin/open").arg("macappstore://showUpdatesPage").spawn();
    }
    if go_market_mas {
        app.page = 15;
        app.brew_search_query = "mas".into();
        app.start_brew_search("mas");
    }
    if upgrade_all_mas {
        let ids: HashSet<String> = app.updates.iter().filter(|c| c.kind == UpdateKind::AppStore && c.can_one_click()).map(|c| c.id.clone()).collect();
        app.start_upgrade_ids(ids);
    }
}
