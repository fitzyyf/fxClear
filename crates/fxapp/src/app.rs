use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, RemovalMode};

use crate::state::FxClearApp;
use crate::views::{agents, apps, dev, docker, git_repo, history, launch_sys, orphans, ports, processes, settings, social, updates};
use crate::theme;

impl FxClearApp {
    fn draw_sidebar(&mut self, ui: &mut Ui<'_>) {
        // Alma Tundra 柱网：侧栏与主区共享背景色，仅靠右侧 1px 结构缝分柱，无花哨色块卡片
        ui.column().w_fill().h_fill().px(12).py(16).gap(4).children(|ui| {
            ui.row().w_fill().gap(8).items_center().px(8).children(|ui| {
                ui.canvas(26, 26).paint(|p| {
                    let bg = p.theme().accent;
                    p.rounded(cpui::Rect::new(0.0, 0.0, 26.0, 26.0), 6.0, bg);
                    let fg = p.theme().accent_foreground;
                    p.rounded(cpui::Rect::new(15.2, 4.8, 4.0, 10.0), 2.0, fg);
                    p.rounded(cpui::Rect::new(5.2, 12.2, 12.2, 9.0), 2.6, fg);
                });
                ui.text("澄净").font_bold().text_size(20).w_fill();
            });


            ui.text(format!("fxClear v{}", fxcore::self_update::CURRENT_VERSION)).text_sm().muted().mx(8).mb(6);
            ui.sidebar_label("清理与开发");
            ui.sidebar_item(&mut self.page, 0usize, "应用卸载").icon(IconName::Layers);
            let brew_up_n = self.updates.iter().filter(|u| u.upgradable_via_brew()).count();
            if brew_up_n > 0 && self.updates_loaded {
                ui.sidebar_item(&mut self.page, 1usize, "应用更新").icon(IconName::ArrowUp).badge(brew_up_n);
            } else {
                ui.sidebar_item(&mut self.page, 1usize, "应用更新").icon(IconName::ArrowUp);
            }
            ui.sidebar_item(&mut self.page, 2usize, "开发包清理").icon(IconName::Hammer);
            ui.sidebar_item(&mut self.page, 10usize, "Agent 缓存").icon(IconName::Terminal);
            ui.sidebar_item(&mut self.page, 13usize, "社交聊天缓存").icon(IconName::MessageSquare);

            ui.sidebar_label("专项分析");
            ui.sidebar_item(&mut self.page, 9usize, "Git 大文件").icon(IconName::GitBranch);
            ui.sidebar_item(&mut self.page, 3usize, "Docker 清理").icon(IconName::Containers);
            ui.sidebar_item(&mut self.page, 4usize, "进程查看").icon(IconName::Cpu);
            ui.sidebar_item(&mut self.page, 8usize, "端口查看").icon(IconName::Globe);
            ui.sidebar_item(&mut self.page, 11usize, "启动项管理").icon(IconName::Play);
            ui.sidebar_item(&mut self.page, 12usize, "权限与开关").icon(IconName::ShieldCheck);
            if self.orphan_items.iter().any(|i| i.verdict <= 1) {
                let n = self.orphan_items.iter().filter(|i| i.verdict <= 1).count();
                ui.sidebar_item(&mut self.page, 5usize, "孤儿残留").icon(IconName::Eraser).badge(n);
            } else {
                ui.sidebar_item(&mut self.page, 5usize, "孤儿残留").icon(IconName::Eraser);
            }

            ui.spacer();

            // 基础参数区：纯文本行式（不用盒子），克制清爽
            let free_gb = self.disk_bytes as f64 / 1024.0 / 1024.0 / 1024.0;
            ui.column().w_fill().px(8).pb(8).gap(4).children(|ui| {
                let bc = ui.theme().border; ui.row().w_fill().h(1).bg(bc).children(|_| {});
                ui.row().w_fill().justify_between().children(|ui| {
                    ui.text("可用磁盘").text_sm().muted();
                    ui.text(format!("{free_gb:.1} GB")).text_sm().mono();
                });
                ui.row().w_fill().gap(6).pt(4).children(|ui| {
                    if ui.button("磁盘权限").small().ghost().tooltip("打开完全磁盘访问设置").clicked() {
                        fxcore::macos::open_full_disk_access_settings();
                    }
                    if ui.button("App 管理").small().ghost().tooltip("打开 App 管理权限").clicked() {
                        fxcore::macos::open_app_management_settings();
                    }
                });
            });

            ui.sidebar_label("配置");
            ui.sidebar_item(&mut self.page, 6usize, "清理记录").icon(IconName::History);
            if self.update_info.as_ref().map(|r| r.is_newer_than_current()).unwrap_or(false) {
                ui.sidebar_item(&mut self.page, 7usize, "设置 · 有新版").icon(IconName::Settings);
            } else {
                ui.sidebar_item(&mut self.page, 7usize, "设置").icon(IconName::Settings);
            }
        });
    }

    fn draw_top_banners(&mut self, ui: &mut Ui<'_>) {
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
                    ui.text("提示：若长时间停在某一项，多半是系统弹了密码框或「App 管理」权限框（可按 Cmd+Tab 切换窗口查看）。超时未授权会自动跳过，不会永久卡死。").text_sm().muted();
                    if self.exec_total > 0 {
                        let frac = (self.exec_done as f64 / self.exec_total as f64).clamp(0.0, 1.0);
                        ui.progress(Some(frac));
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
                ui.column().w_fill().h_fill().gap(0).children(|ui| {
                self.draw_top_banners(ui);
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
                    5 => orphans::render_orphans_page(self, ui),
                    6 => history::render_history_page(self, ui),
                    _ => settings::render_settings_page(self, ui),
                }
                });
            });
        if (side_w.round() as u32) != self.config.sidebar_width {
            self.config.sidebar_width = side_w.round() as u32;
            self.save_cfg();
        }

        self.draw_confirm_dialog(ui);
    }
}
