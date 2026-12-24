use std::time::Instant;
use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, RemovalMode};

use crate::state::FxClearApp;
use crate::views::{agents, apps, brew_market, dedup, dev, docker, git_repo, history, launch_sys, orphans, ports, processes, settings, social, updates, upload, zombie};
use crate::theme;

impl FxClearApp {
    fn draw_sidebar(&mut self, ui: &mut Ui<'_>) {
        ui.column().w_fill().h_fill().px(12).py(12).gap(2).children(|ui| {
            // 固定顶部品牌区
            ui.row().w_fill().gap(10).items_center().px(8).pt(2).pb(4).children(|ui| {
                crate::warmth::draw_brand_logo(ui);
                ui.column().w_fill().gap(1).children(|ui| {
                    ui.text("澄净").font_bold().text_size(20);
                    ui.text("Mac 的温柔小帮手").text_sm().muted();
                });
            });
            ui.text(format!("fxClear v{}", fxcore::self_update::CURRENT_VERSION)).text_sm().muted().mx(8).mb(4);

            // 中间菜单区：可弹性伸缩，窗口偏矮时内部平滑滚动，绝不再把底部菜单挤出屏幕
            ui.column().w_fill().h_fill().children(|ui| {
                ui.scroll().w_fill().h_fill().children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.sidebar_label("日常整理");
                        ui.sidebar_item(&mut self.page, 0usize, "应用卸载").icon(IconName::Layers);
                        let brew_up_n = self.updates.iter().filter(|u| u.upgradable_via_brew()).count();
                        if brew_up_n > 0 && self.updates_loaded {
                            ui.sidebar_item(&mut self.page, 1usize, "应用更新").icon(IconName::ArrowUp).badge(brew_up_n);
                        } else {
                            ui.sidebar_item(&mut self.page, 1usize, "应用更新").icon(IconName::ArrowUp);
                        }
                        ui.sidebar_item(&mut self.page, 15usize, "软件市场").icon(IconName::ShoppingBag);
                        ui.sidebar_item(&mut self.page, 2usize, "开发清理").icon(IconName::Hammer);
                        ui.sidebar_item(&mut self.page, 16usize, "闲置工程").icon(IconName::Folder);
                        ui.sidebar_item(&mut self.page, 17usize, "重复文件").icon(IconName::Layers);
                        ui.sidebar_item(&mut self.page, 10usize, "助手缓存").icon(IconName::Terminal);
                        ui.sidebar_item(&mut self.page, 13usize, "社交缓存").icon(IconName::MessageSquare);

                        ui.sidebar_label("深入看看");
                        ui.sidebar_item(&mut self.page, 9usize, "仓库瘦身").icon(IconName::GitBranch);
                        ui.sidebar_item(&mut self.page, 3usize, "容器清理").icon(IconName::Containers);
                        ui.sidebar_item(&mut self.page, 4usize, "进程查看").icon(IconName::Cpu);
                        ui.sidebar_item(&mut self.page, 8usize, "端口查看").icon(IconName::Globe);
                        ui.sidebar_item(&mut self.page, 14usize, "上传监控").icon(IconName::ArrowUp);
                        ui.sidebar_item(&mut self.page, 11usize, "启动管理").icon(IconName::Play);
                        ui.sidebar_item(&mut self.page, 12usize, "权限开关").icon(IconName::ShieldCheck);
                        if self.orphan_items.iter().any(|i| i.verdict <= 1) {
                            let n = self.orphan_items.iter().filter(|i| i.verdict <= 1).count();
                            ui.sidebar_item(&mut self.page, 5usize, "孤儿残留").icon(IconName::Eraser).badge(n);
                        } else {
                            ui.sidebar_item(&mut self.page, 5usize, "孤儿残留").icon(IconName::Eraser);
                        }
                    });
                });
            });

            // 固定底部：暖心陪伴卡 + 偏好菜单（始终可见）
            self.draw_sidebar_companion(ui);

            ui.sidebar_label("个性偏好");
            ui.sidebar_item(&mut self.page, 6usize, "清理记录").icon(IconName::History);
            if self.update_info.as_ref().map(|r| r.is_newer_than_current()).unwrap_or(false) {
                ui.sidebar_item(&mut self.page, 7usize, "偏好设置").icon(IconName::Settings).badge(1);
            } else {
                ui.sidebar_item(&mut self.page, 7usize, "偏好设置").icon(IconName::Settings);
            }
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
                    ui.column().w_fill().bg_muted().rounded(8).p(10).gap(2).children(|ui| {
                        ui.text("已选项目").text_sm().muted();
                        ui.text(format!("{n_items} 项")).font_semibold().text_size(16);
                    });
                    ui.column().w_fill().bg_muted().rounded(8).p(10).gap(2).children(|ui| {
                        ui.text("预计大小").text_sm().muted();
                        ui.text(&est).font_semibold().text_size(16);
                    });
                    ui.column().w_fill().bg_muted().rounded(8).p(10).gap(2).children(|ui| {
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
                        ui.text("· 后悔随时能还原：打开「清理记录 → 时光机保险箱」点「一键全部放回原处」，精确回到原路径").text_sm().font_medium().w_fill();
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
        if let Some(gp) = self.git_pending_auto_scan.take() {
            self.start_git_scan(&gp, self.git_min_mb);
        }
        if self.page == 2 && !self.dev_started {
            self.start_dev_load();
        }
        if self.page == 5 && !self.orphan_started {
            self.start_orphan_scan();
        }
        if self.page == 7 && !self.update_checking && self.update_info.is_none() && self.update_msg.is_empty() {
            self.start_check_self_update();
        }
        if self.page == 15 && !self.brew_market_loaded && !self.brew_market_loading {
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
                self.git_path_input = ps.clone();
                self.page = 9;
                self.start_git_scan(&ps, self.git_min_mb);
            }
        }

        if let Some(paths) = ui.file_dialog_result("fxclear_git_dir") {
            if let Some(first) = paths.first().cloned() {
                let ps = first.to_string_lossy().to_string();
                self.git_path_input = ps.clone();
                self.page = 9;
                self.start_git_scan(&ps, self.git_min_mb);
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
                match self.page {
                    9 => git_repo::render_git_repo_page(self, ui),
                    10 => agents::render_agents_page(self, ui),
                    11 => launch_sys::render_launch_items_page(self, ui),
                    12 => launch_sys::render_privacy_tweaks_page(self, ui),
                    13 => social::render_social_page(self, ui),
                    0 => apps::render_apps_page(self, ui),
                    1 => updates::render_updates_page(self, ui),
                    2 => dev::render_dev_page(self, ui),
                    3 => docker::render_docker_page(self, ui),
                    4 => processes::render_processes_page(self, ui),
                    8 => ports::render_ports_page(self, ui),
                    14 => upload::render_upload_page(self, ui),
                    15 => brew_market::render_brew_market_page(self, ui),
                    16 => zombie::render_zombie_page(self, ui),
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
