use std::time::Instant;
use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, RemovalMode};

use crate::state::FxClearApp;
use crate::views::{agents, apps, brew_market, dedup, dev, docker, git_repo, history, launch_sys, orphans, ports, processes, settings, social, updates, upload};
fn draw_side_section_title(ui: &mut Ui<'_>, label: &str) {
    ui.container(cpui::Style::column().w_fill().px(10.0).pt(10.0).pb(4.0)).children(|ui| {
        ui.text(label).text_sm().font_semibold().muted();
    });
}

use crate::theme;
use crate::views::modern_ui;

impl FxClearApp {
    fn draw_sidebar(&mut self, ui: &mut Ui<'_>) {
        let is_dark = ui.theme().background.r < 0.4;
        // 侧栏背景与主工作区拉开一层（深色更深邃、浅色云灰衬白卡）
        let side_bg = if is_dark { cpui::Color::hex(0x141314) } else { cpui::Color::hex(0xE9E8E5) };
        ui.column().w_fill().h_fill().bg(side_bg).px(10).py(14).gap(2).children(|ui| {
            // 品牌头部（紧凑、版本号融进副标题）
            ui.row().w_fill().gap(10).items_center().px(8).pt(2).pb(8).children(|ui| {
                crate::warmth::draw_brand_logo(ui);
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text("澄净").font_bold().text_size(21);
                        ui.text(format!("v{}", fxcore::self_update::CURRENT_VERSION)).text_sm().mono().muted();
                    });
                    ui.text("Mac 的温柔小帮手").text_sm().muted().w_fill();
                });
            });

            ui.column().w_fill().h_fill().children(|ui| {
                ui.scroll().w_fill().h_fill().children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        draw_side_section_title(ui, "日常整理");
                        let brew_up_n = self.updates.iter().filter(|u| u.upgradable_via_brew()).count();
                        let up_badge = if self.updates_loaded { brew_up_n } else { 0 };
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 0, "应用管理", IconName::Layers, up_badge);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 2, "开发清理", IconName::Hammer, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 17, "重复文件", IconName::Layers, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 10, "助手缓存", IconName::Terminal, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 13, "社交缓存", IconName::MessageSquare, 0);

                        draw_side_section_title(ui, "深入看看");
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 9, "仓库瘦身", IconName::GitBranch, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 3, "容器清理", IconName::Containers, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 4, "进程查看", IconName::Cpu, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 8, "端口查看", IconName::Globe, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 14, "上传监控", IconName::ArrowUp, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 11, "启动管理", IconName::Play, 0);
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 12, "权限开关", IconName::ShieldCheck, 0);
                        let orphan_n = self.orphan_view.items.iter().filter(|i| i.verdict <= 1).count();
                        modern_ui::sidebar_nav_item(ui, &mut self.page, 5, "孤儿残留", IconName::Eraser, orphan_n);
                    });
                });
            });

            self.draw_sidebar_companion(ui);

            draw_side_section_title(ui, "个性偏好");
            modern_ui::sidebar_nav_item(ui, &mut self.page, 6, "清理记录", IconName::History, 0);
            let upd_badge = if self.update_info.as_ref().map(|r| r.is_newer_than_current()).unwrap_or(false) { 1 } else { 0 };
            modern_ui::sidebar_nav_item(ui, &mut self.page, 7, "偏好设置", IconName::Settings, upd_badge);
        });
    }

    fn draw_sidebar_companion(&mut self, ui: &mut Ui<'_>) {
        let free_gb = self.disk_bytes as f64 / 1024.0 / 1024.0 / 1024.0;
        let anim_on = self.config.warm_animations;
        let t_now = ui_time_secs();
        let disp_gb = if anim_on {
            ui.animate_with("sidebar_disk_gb_warm", free_gb as f32, cpui::Motion::new(0.65)) as f64
        } else {
            free_gb
        };
        let hour = crate::warmth::local_hour_now();
        let (greet_title, greet_sub) = crate::warmth::greeting_for_hour(hour);
        let slot = if anim_on { (t_now / 11.0) as u64 } else { 0 };
        let tip_text = if self.celebration.is_some() {
            "刚刚帮你腾出一片清爽空间，开心".to_string()
        } else {
            crate::warmth::companion_tip(self.page, hour, self.history.len(), slot)
        };
        let greet_main = format!("{}", greet_title);
        let clean_count = self.history.len();

        ui.column().w_fill().px(2).pt(6).pb(4).children(|ui| {
            let surface = ui.theme().surface;
            ui.column().w_fill().bg(surface).bordered().rounded_md().p(9).gap(5).children(|ui| {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    crate::warmth::draw_companion_orb(ui, t_now, anim_on);
                    ui.column().w_fill().gap(1).children(|ui| {
                        ui.text(&greet_main).text_sm().font_semibold().w_fill().truncate();
                        ui.text(greet_sub).text_sm().muted().w_fill().truncate();
                    });
                });
                ui.row().w_fill().bg_muted().rounded_md().px(6).py(4).children(|ui| {
                    ui.text(&tip_text).text_sm().muted().line_clamp(1).w_fill().truncate().tooltip(&tip_text);
                });
                ui.text(if clean_count == 0 { "今天也想陪你清爽一下".to_string() } else { format!("已悄悄陪你清理 {} 次", clean_count) }).text_sm().muted().w_fill().truncate();
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text("可用磁盘").text_sm().muted();
                    ui.text(format!("{disp_gb:.1} GB")).text_sm().font_semibold();
                });
                ui.row().w_fill().gap(4).children(|ui| {
                    if ui.button("磁盘权限").small().ghost().tooltip("打开完全磁盘访问设置").clicked() {
                        fxcore::macos::open_full_disk_access_settings();
                    }
                    if ui.button("App 管理").small().ghost().tooltip("打开 App 管理权限").clicked() {
                        fxcore::macos::open_app_management_settings();
                    }
                });
            });
        });
        if anim_on {
            ui.request_repaint_after(std::time::Duration::from_millis(90));
        }
    }

    fn draw_top_banners(&mut self, ui: &mut Ui<'_>) {
        // 死锁值守哨兵报警横幅：即使用户不在进程页也能第一时间看到并一键直达现场快照
        if self.sentinel.banner.is_some() && !(self.page == 4 && self.proc_view_tab == 1) {
            let banner_text = self.sentinel.banner.clone().unwrap_or_default();
            let danger = ui.theme().danger;
            ui.column().w_fill().px(16).pt(8).children(|ui| {
                ui.row().w_fill().bg(danger.alpha(0.14)).border(1, danger.alpha(0.45)).rounded(8.0).px(12).py(8).gap(10).items_center().children(|ui| {
                    ui.badge("哨兵警报").danger();
                    ui.text(banner_text).text_sm().font_semibold().w_fill().truncate();
                    if ui.button("查看现场").small().primary().clicked() {
                        self.page = 4;
                        self.proc_view_tab = 1;
                        self.sentinel.banner = None;
                    }
                    if ui.button("忽略").small().ghost().clicked() {
                        self.sentinel.banner = None;
                    }
                });
            });
        }
        if let Some(c) = &self.celebration {
            let keep = crate::warmth::render_celebration_banner(ui, c, self.config.warm_animations);
            if !keep {
                self.celebration = None;
            }
        }
        if self.exec_running {
            ui.column().w_fill().px(14).pt(10).children(|ui| {
                ui.card().w_fill().p(10).gap(6).children(|ui| {
                    ui.request_repaint_after(std::time::Duration::from_millis(400));
                    let mut cancel_clicked = false;
                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        ui.spinner();
                        let elapsed_s = self.exec_started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
                        ui.text(format!("{}（已耗时 {} 秒）", self.exec_stage, elapsed_s)).text_sm().w_fill().truncate();
                        ui.text(format!("{}/{}", self.exec_done, self.exec_total)).text_sm().muted();
                        if ui.button("取消剩余").small().outline().clicked() {
                            cancel_clicked = true;
                        }
                    });
                    if cancel_clicked {
                        self.exec_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                        self.exec_stage = "正在取消剩余未处理项目…".into();
                    }
                    ui.text(if self.exec_mode_label_vault { "提示：重要文件会先稳稳放进保险箱，随时可一键放回原处。若遇到密码框弹窗，输入密码即可继续。" } else { "提示：若长时间停在某一项，多半是系统弹了密码框或「App 管理」权限框。超时未授权会自动跳过，不会卡死。" }).text_sm().muted().w_fill();
                    if self.exec_total > 0 {
                        let frac = (self.exec_done as f64 / self.exec_total as f64).clamp(0.0, 1.0);
                        let smooth_frac = if self.config.warm_animations {
                            ui.animate_with("exec_progress_warm_bar", frac as f32, cpui::Motion::new(0.35)) as f64
                        } else { frac };
                        ui.progress(Some(smooth_frac.clamp(0.0, 1.0)));
                    } else {
                        ui.progress(None::<f64>);
                    }
                });
            });
        }

        if self.show_failures && !self.last_failures.is_empty() {
            ui.column().w_fill().px(14).pt(10).children(|ui| {
                ui.card().w_fill().p(10).gap(6).children(|ui| {
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.badge(format!("{} 项需要注意/未清理", self.last_failures.len())).warning();
                        if ui.button("收起").small().ghost().clicked() {
                            self.show_failures = false;
                        }
                    });
                    for f in self.last_failures.iter().take(10) {
                        ui.text(f).text_sm().muted().w_fill();
                    }
                    if self.last_failures.len() > 10 {
                        ui.text(format!("…其余 {} 条详见「清理记录」", self.last_failures.len() - 10)).text_sm().muted();
                    }
                });
            });
        }
    }

    fn draw_confirm_dialog(&mut self, ui: &mut Ui<'_>) {
        if std::mem::take(&mut self.open_confirm_now) {
            ui.open_dialog("fxclear_confirm_exec");
        }
        let Some(plan) = &self.pending_exec else { return };
        let title = plan.dialog_title.clone();
        let n_items = plan.items.len();
        let est = format_bytes(plan.est_bytes);
        let is_trash = plan.mode == RemovalMode::Trash;
        let is_vault = plan.mode == RemovalMode::Vault;
        let has_term = plan.terminate_app.is_some();
        let admin_count = plan.admin_count;
        let has_command = plan.has_command;
        let extra_warning = plan.extra_warning.clone();

        let mut do_cancel = false;
        let mut do_confirm = false;
        ui.dialog("fxclear_confirm_exec").title(title).children(|ui| {
            ui.column().w_fill().gap(12).children(|ui| {
                ui.row().w_fill().gap(10).children(|ui| {
                    ui.column().w_fill().bg_muted().rounded(6).p(10).gap(2).children(|ui| {
                        ui.text("已选项目").text_sm().muted();
                        ui.text(format!("{n_items} 项")).font_semibold().text_size(16);
                    });
                    ui.column().w_fill().bg_muted().rounded(6).p(10).gap(2).children(|ui| {
                        ui.text("预计大小").text_sm().muted();
                        ui.text(&est).font_semibold().text_size(16);
                    });
                    ui.column().w_fill().bg_muted().rounded(6).p(10).gap(2).children(|ui| {
                        ui.text("处理模式").text_sm().muted();
                        ui.text(if is_vault { "保险箱暂存" } else if is_trash { "移入废纸篓" } else { "直接彻底删除" }).font_semibold().text_sm();
                    });
                });

                ui.column().w_fill().gap(6).children(|ui| {
                    if let Some(w) = &extra_warning {
                        ui.alert(w).danger();
                    }
                    if has_term {
                        ui.text("· 将先自动退出目标应用及其正在运行的 Helper 进程").text_sm();
                    }
                    if is_vault {
                        ui.text("· 文件将被原样移入 fxClear 自带的保险箱（自动记账原始路径），不经过系统废纸篓、不触发苹果沙盒 513 拦截").text_sm().w_fill();
                        ui.text("· 后悔随时能还原：打开「清理记录 → 保险箱暂存」点「全部还原」，精确回到原路径").text_sm().font_medium().w_fill();
                        ui.text("· 保险箱内的文件暂不占释放空间，确认不用后在保险箱里点「彻底清空」即可").text_sm().muted().w_fill();
                    } else if is_trash {
                        ui.text("· 普通用户文件将移入系统废纸篓（可随时恢复，清倒废纸篓后释放空间）").text_sm().w_fill();
                        ui.text("· 受 macOS 保护的沙盒容器不允许进废纸篓（会跳过提示），系统目录项直接用管理员权限清除").text_sm().w_fill();
                    } else {
                        ui.text("· 所选文件将直接永久删除，不进入废纸篓也不进保险箱，不可恢复！").text_sm().font_medium().w_fill();
                    }
                    if admin_count > 0 {
                        ui.text(if is_vault { format!("· 其中 {admin_count} 个系统目录项需管理员密码授权后移入保险箱（同样可还原）") } else { format!("· 其中 {admin_count} 个系统目录项需管理员密码授权后删除（取消授权不影响已完成的项目）") }).text_sm().w_fill();
                    }
                    if has_command {
                        ui.text("· 包含官方命令项（如 brew / docker 命令），执行后立即生效").text_sm().w_fill();
                    }
                });

                ui.row().w_fill().justify_end().gap(8).pt(8).children(|ui| {
                    if ui.button("取消").outline().clicked() {
                        do_cancel = true;
                    }
                    if ui.button("确认执行").primary().clicked() {
                        do_confirm = true;
                    }
                });
            });
        });

        if do_cancel {
            ui.close_dialog("fxclear_confirm_exec");
            self.pending_exec = None;
        } else if do_confirm {
            ui.close_dialog("fxclear_confirm_exec");
            self.execute_pending();
        }
    }
}


impl cpui::App for FxClearApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.maybe_run_auto_purge_vault();
        crate::guard_service::tick(self);
        static SELF_HEAL_ONCE: std::sync::Once = std::sync::Once::new();
        SELF_HEAL_ONCE.call_once(|| {
            std::thread::spawn(|| {
                let _ = fxcore::self_update::ensure_post_delta_bundle_consistency();
            });
        });
        self.waker = Some(ui.waker());
        self.periodic_refresh();

        let msgs: Vec<crate::worker::WorkerMsg> = self.rx.try_iter().collect();
        for m in msgs {
            self.handle_msg(m);
        }

        if self.apps_gen == 0 && !self.apps_loading {
            self.start_inventory(ui.waker());
        }
        if let Some(gp) = self.git.pending_auto_scan.take() {
            self.start_git_scan(&gp, self.git.min_mb);
        }
        if self.page == 2 && !self.dev.started {
            self.start_dev_load();
        }
        if self.page == 5 && !self.orphan_view.started {
            self.start_orphan_scan();
        }
        if self.page == 7 && !self.update_checking && self.update_info.is_none() && self.update_msg.is_empty() {
            self.start_check_self_update();
        }
        if self.page == 15 && !self.brew.market_loaded && !self.brew.market_loading {
            self.start_brew_market_load();
        }
        if self.page == 1 && !self.updates_loaded && !self.updates_checking {
            // 首次进入更新页自动触发一次检查
            self.start_check_updates();
        }

        // 主题配色与字号缩放实时应用（根据 theme_applied_key 判定变化避免重复触发重绘）
        let theme_key = format!("{}|{}|{}|{}|{}", self.config.theme_mode, self.config.theme_preset, self.config.use_custom_accent, self.config.accent_hex, self.config.font_scale);
        if self.theme_applied_key != theme_key {
            theme::apply_theme_to_ui(ui, &self.config);
            self.theme_applied_key = theme_key.clone();
        }

        let dropped = ui.dropped_files().to_vec();
        for p in dropped {
            if p.to_string_lossy().ends_with(".app") {
                self.add_custom_app_path(&p);
            } else if p.is_dir() {
                let ps = p.to_string_lossy().to_string();
                self.git.path_input = ps.clone();
                self.page = 9;
                self.start_git_scan(&ps, self.git.min_mb);
            }
        }

        if let Some(paths) = ui.file_dialog_result("fxclear_git_dir") {
            if let Some(first) = paths.first().cloned() {
                let ps = first.to_string_lossy().to_string();
                self.git.path_input = ps.clone();
                self.page = 9;
                self.start_git_scan(&ps, self.git.min_mb);
            }
        }

        if self.quit_for_hot_reload {
            ui.quit();
            return;
        }
        if self.restart_requested {
            // 字体族设置后自动重启生效
            if let Ok(exe) = std::env::current_exe() {
                let mut cmd = std::process::Command::new(exe);
                cmd.args(["--page", "settings"]);
                let _ = cmd.spawn();
            }
            ui.quit();
            return;
        }

        if let Some(paths) = ui.file_dialog_result("fxclear_pick_app") {
            if let Some(first) = paths.first().cloned() {
                self.add_custom_app_path(&first);
            }
        }

        for (msg, kind) in std::mem::take(&mut self.toasts) {
            match kind {
                0 => ui.toast(msg).success(),
                1 => ui.toast(msg).warning(),
                _ => ui.toast(msg).danger(),
            };
        }

        let mut side_w = self.config.sidebar_width.clamp(176, 300) as f32;
        ui.resizable(&mut side_w)
            .min(176)
            .max(300)
            .first(|ui| {
                self.draw_sidebar(ui);
            })
            .second(|ui| {
                if self.page != self.last_rendered_page {
                    self.last_rendered_page = self.page;
                    if self.config.warm_animations {
                        self.page_switch_started = Some(std::time::Instant::now());
                    }
                }
                let page_alpha = if self.config.warm_animations {
                    if let Some(t0) = self.page_switch_started {
                        let el = t0.elapsed().as_secs_f32();
                        if el < crate::warmth::PAGE_FADE_SECS {
                            ui.request_repaint_after(std::time::Duration::from_millis(16));
                            crate::warmth::page_fade_alpha(el)
                        } else { 1.0 }
                    } else { 1.0 }
                } else { 1.0 };
                ui.column().w_fill().h_fill().gap(0).children(|ui| {
                self.draw_top_banners(ui);
                ui.column().w_fill().h_fill().gap(0).opacity(page_alpha).children(|ui| {
                // 旧页面索引统一归一化到父模块子标签（保证所有历史跳转 app.page = 1/15/16 自动落到对应子模块）
                        match self.page {
                            1 => { self.apps_sub_tab = 1; self.page = 0; }
                            15 => { self.apps_sub_tab = 2; self.page = 0; }
                            16 => { self.dev.sub_tab = 1; self.page = 2; }
                            18 => { self.dev.sub_tab = 2; self.page = 2; }
                            _ => {}
                        }
                match self.page {
                    9 => git_repo::render_git_repo_page(self, ui),
                    10 => agents::render_agents_page(self, ui),
                    11 => launch_sys::render_launch_items_page(self, ui),
                    12 => launch_sys::render_privacy_tweaks_page(self, ui),
                    13 => social::render_social_page(self, ui),
                    0 => render_apps_hub_page(self, ui),
                    2 => dev::render_dev_page(self, ui),
                    3 => docker::render_docker_page(self, ui),
                    4 => processes::render_processes_page(self, ui),
                    8 => ports::render_ports_page(self, ui),
                    14 => upload::render_upload_page(self, ui),
                    17 => dedup::render_dedup_page(self, ui),
                    5 => orphans::render_orphans_page(self, ui),
                    6 => history::render_history_page(self, ui),
                    _ => settings::render_settings_page(self, ui),
                }
                });
                });
            });
        if (side_w.round() as u32) != self.config.sidebar_width {
            self.config.sidebar_width = side_w.round() as u32;
            self.save_cfg();
        }

        self.draw_confirm_dialog(ui);
    }
}

fn ui_time_secs() -> f32 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f32()
}


/// 「应用管理」统一容器页：顶部 4 字子标签切换「应用卸载 / 应用更新 / 软件市场」，三者数据完全独立
fn render_apps_hub_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    ui.column().w_fill().h_fill().pt(12).children(|ui| {
        ui.row().w_fill().px(18).justify_between().items_center().children(|ui| {
            ui.row().gap(14).items_center().children(|ui| {
                ui.text("应用管理").font_bold().text_size(22);
                modern_ui::segmented_switch(ui, &mut app.apps_sub_tab, &[
                    (0usize, "应用卸载", IconName::Layers),
                    (1, "应用更新", IconName::ArrowUp),
                    (2, "软件市场", IconName::ShoppingBag),
                ]);
            });
            // 右侧轻量状态胶囊摘要
            let mut summary = Vec::new();
            if !app.apps.is_empty() { summary.push(format!("已安装 {}", app.apps.len())); }
            let brew_up_n = app.updates.iter().filter(|u| u.upgradable_via_brew()).count();
            if app.updates_loaded {
                summary.push(if brew_up_n > 0 { format!("可更新 {}", brew_up_n) } else { "已是最新".to_string() });
            }
            if !summary.is_empty() {
                ui.text(summary.join("  ·  ")).text_sm().muted();
            }
        });
        ui.column().w_fill().h_fill().pt(4).children(|ui| {
            match app.apps_sub_tab {
                1 => updates::render_updates_page(app, ui),
                2 => brew_market::render_brew_market_page(app, ui),
                _ => apps::render_apps_page(app, ui),
            }
        });
    });
}


