use cpui::{IconName, Ui};
use fxcore::models::{format_bytes, RemovalMode};

use crate::state::FxClearApp;
use crate::theme;
use crate::views::{agents, apps, brew_market, dedup, dev, docker, git_repo, history, launch_sys, orphans, ports, processes, scan_hub, settings, social, updates, upload};
/// 左侧 6 大场景（0=管家首页 1=清理空间 2=应用管理 3=运行加速 4=隐私权限 5=保险箱 6=偏好设置）
/// 内部保留原有全部 page 编号，代码内 `app.page = X` 跳转自动归到所属场景并高亮。
pub fn scene_of_page(page: usize) -> usize {
    match page {
        20 => 0,
        19 | 5 | 2 | 13 | 10 | 17 | 3 | 9 => 1,
        0 | 1 | 15 => 2,
        4 | 8 | 14 | 11 => 3,
        12 => 4,
        6 => 5,
        7 => 6,
        _ => 0,
    }
}

impl FxClearApp {
    /// 任务进行中退出确认弹窗：默认「继续任务」留在当前进度，只有明确点「仍然退出」才真正结束进程。
    fn draw_quit_task_guard_dialog(&mut self, ui: &mut Ui<'_>) {
        if !self.quit_confirm_open {
            return;
        }
        // 弹窗期间若任务已全部跑完，自动收起确认框，不再打扰用户
        let Some(summary) = self.active_task_summary() else {
            self.quit_confirm_open = false;
            if ui.is_dialog_open("fxclear_quit_task_guard") {
                ui.close_dialog("fxclear_quit_task_guard");
            }
            return;
        };

        let dlg_id = "fxclear_quit_task_guard";
        if !ui.is_dialog_open(dlg_id) {
            ui.open_dialog(dlg_id);
        }

        let mut notes: Vec<String> = Vec::new();
        if self.exec_running {
            if self.exec_mode_label_vault {
                notes.push("已经进入保险箱的文件安全无损，但正在搬运中的目录可能只处理了一半。".to_string());
            } else {
                notes.push("正在清理的项目可能只处理了一部分，目录或记录会处于未收尾状态。".to_string());
            }
        }
        if self.upgrading || self.brew.action_running {
            notes.push("正在下载或替换的软件包会中断，下次需要重新下载安装或升级。".to_string());
        }

        let banner_bg = ui.theme().accent.alpha(0.14);
        let accent_c = ui.theme().accent;
        let warn_txt = crate::theme::status_text_on_panels(ui.theme().warning, ui.theme());

        let mut do_quit = false;
        let mut do_stay = false;

        ui.dialog(dlg_id).title("任务还在进行中，确定要退出吗？").children(|ui| {
            ui.column().w_fill().gap(12).py(4).children(|ui| {
                // 状态摘要横幅
                ui.column().w_fill().bg(banner_bg).rounded(12.0).px(14.0).py(11.0).gap(4.0).children(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        ui.spinner();
                        ui.text("后台任务正在运行").font_medium().text_size(13).text_color(accent_c);
                    });
                    ui.text(summary).text_size(13).line_height(20).w_fill();
                });

                // 后果说明（每行独立 text 明确行高，杜绝重叠）
                ui.column().w_fill().gap(7.0).pl(2.0).children(|ui| {
                    for n in &notes {
                        ui.text(n).text_size(13).line_height(20).w_fill();
                    }
                    ui.text("现在退出会直接中止后台进程，建议点「继续任务」让它跑完。").text_size(12).line_height(19).w_fill().text_color(warn_txt);
                });

                // 按钮行
                ui.row().w_fill().justify_end().gap(10.0).pt(4.0).children(|ui| {
                    if ui.button("继续任务").outline().clicked() {
                        do_stay = true;
                    }
                    if ui.button("仍然退出").danger().clicked() {
                        do_quit = true;
                    }
                });
            });
        });

        if do_quit {
            self.quit_confirm_open = false;
            self.force_quit_approved = true;
            ui.close_dialog(dlg_id);
            ui.quit();
            return;
        }
        if do_stay || ui.dialog_dismissed(dlg_id) {
            ui.close_dialog(dlg_id);
            self.quit_confirm_open = false;
        }
    }

    /// 顶部悬浮玻璃 Dock 岛（无左侧菜单、无顶栏长条边框）：居中的磨砂胶囊承载 7 枚手绘渐变宝石图标砖。
    /// 图标砖纯自绘 Squircle 渐变 + 白矢量图标；选中态只亮底部一颗琥珀指示灯（无厚重框、无文字），悬停弹性放大上浮。
    fn draw_top_scene_bar(&mut self, ui: &mut Ui<'_>) {
        let cur_scene = scene_of_page(self.page);
        let anim_on = self.config.warm_animations;
        let theme = ui.theme();
        let is_dark = theme.background.r < 0.4;
        let muted_c = theme.muted_foreground;
        let accent_c = theme.accent;

        let mut go_scene: Option<usize> = None;

        ui.row().w_fill().px(26).pt(14).pb(12).items_center().justify_between().gap(16).children(|ui| {
            // 左：极轻品牌水印（1/3 弹性宽）
            ui.row().w_fill().items_center().gap(9).children(|ui| {
                let logo_resp = ui.canvas(26, 26).focusable().aria_role(cpui::accesskit::Role::Button).aria_label("回管家首页").paint(|p| {
                    p.fill_gradient(
                        cpui::Rect::new(1.0, 1.0, 24.0, 24.0),
                        8.0,
                        cpui::GradientShape::Linear(135.0),
                        &[cpui::ColorStop::new(cpui::Color::hex(0xFFBD63), 0.0), cpui::ColorStop::new(cpui::Color::hex(0xE9822B), 1.0)],
                    );
                    p.icon(IconName::Sparkle, cpui::Rect::new(6.0, 6.0, 14.0, 14.0), cpui::Color::hex(0xFFFFFF));
                });
                if logo_resp.clicked() {
                    go_scene = Some(0);
                }
                let gt = crate::warmth::greeting_for_hour(crate::warmth::local_hour_now()).0;
                ui.text(format!("{gt} · Mac 的温柔小帮手")).text_size(12).text_color(muted_c.alpha(0.85));
            });

            // 中：悬浮磨砂玻璃 Dock 岛 + 底部液态融合滑轨（严格居中）
            let dock_bg = if is_dark { cpui::Color::hex(0x2A2623).alpha(0.88) } else { cpui::Color::hex(0xFFFFFF).alpha(0.88) };
            let dock_border = if is_dark { cpui::Color::hex(0xFFFFFF).alpha(0.07) } else { cpui::Color::hex(0x000000).alpha(0.06) };

            let mut hover_idx: Option<usize> = None;
            // 先算 hover 记录（图标砖内部会写入 LAST_HOVER_IDX 静态缓存供同帧/下一帧液态层读取）
            ui.row().w(454.0).h(76.0).justify_center().items_center().children(|ui| {
                ui.stack().w(454.0).h(76.0).items_center().justify_center().children(|ui| {
                    // 底层：胶囊底座 + 液态融合层（自绘底座与流动液滴、液柱、颈桥）
                    let dock_bg_c = dock_bg;
                    let dock_bd_c = dock_border;
                    let accent_c = ui.theme().accent;
                    draw_liquid_stack_base(ui, cur_scene, dock_bg_c, dock_bd_c, accent_c, anim_on);

                    // 上层：7 枚彩色图标砖（点击与无障碍与之前完全一致）
                    ui.row().w(454.0).h(76.0).items_center().justify_center().gap(4).px(14).children(|ui| {
                        for (val, label, icon, c0, c1) in [
                            (0usize, "管家首页", IconName::Sparkle, 0xFFBE5C, 0xF0872C),
                            (1, "清理空间", IconName::Brush, 0x48E0A8, 0x15A46E),
                            (2, "应用管理", IconName::Layers, 0x6CC2FF, 0x3B75F2),
                            (3, "运行加速", IconName::Cpu, 0xFF817A, 0xE54368),
                            (4, "隐私权限", IconName::ShieldCheck, 0xBA96FF, 0x7C55EA),
                            (5, "保险箱", IconName::Archive, 0x6E97FF, 0x445CD0),
                            (6, "偏好设置", IconName::Settings, 0xA3AAB5, 0x5B626E),
                        ] {
                            let (clicked, hovered) = draw_dock_tile(ui, cur_scene == val, val, label, icon, c0, c1, anim_on);
                            if hovered {
                                hover_idx = Some(val);
                                if let Ok(mut g) = liquid_hover_slot().lock() { *g = (val, true); }
                            }
                            if clicked {
                                go_scene = Some(val);
                            }
                        }
                        if hover_idx.is_none() {
                            if let Ok(mut g) = liquid_hover_slot().lock() { g.1 = false; }
                        }
                    });
                });
            });

            // 右：磁盘余量迷你圆环（1/3 弹性宽右对齐，可点击直达清理）
            ui.row().w_fill().justify_end().items_center().gap(9).children(|ui| {
                let free_gb = self.disk_bytes as f64 / 1024.0 / 1024.0 / 1024.0;
                let frac = (free_gb / 120.0).clamp(0.05, 1.0) as f32;
                let ring_c = if free_gb < 30.0 { theme.warning } else { accent_c };
                let r_ring = ui.canvas(24, 24).paint(move |p| {
                    p.circle((12.0, 12.0), 9.0, 2.6, p.theme().border.alpha(0.7));
                    let mut path = cpui::Path::new();
                    let s = -std::f32::consts::FRAC_PI_2;
                    path.arc((12.0, 12.0), 9.0, s, s + frac * std::f32::consts::TAU * 0.999);
                    p.stroke_path(&path, cpui::StrokeStyle::new(2.6).cap(cpui::LineCap::Round), ring_c);
                    p.icon(IconName::HardDrive, cpui::Rect::new(8.0, 8.0, 8.0, 8.0), p.theme().muted_foreground);
                });
                if r_ring.clicked() {
                    go_scene = Some(1);
                }
                ui.text(format!("{free_gb:.0} GB 可用")).text_size(12).mono().text_color(muted_c.alpha(0.85));
            });
        });

        if let Some(sc) = go_scene {
            self.page = match sc {
                0 => 20,
                1 => 19,
                2 => 0,
                3 => 4,
                4 => 12,
                5 => 6,
                _ => 7,
            };
        }
    }

    /// 场景内二级横跳胶囊（仅在多工具场景显示；应用管理、隐私权限、保险箱自带内部子标签不重复画）
    fn draw_scene_sub_tabs(&mut self, ui: &mut Ui<'_>) {
        const CLEAN_TABS: [(usize, &str, usize); 8] = [
            (0, "智能扫描", 19), (1, "卸载残留", 5), (2, "开发清理", 2), (3, "社交缓存", 13),
            (4, "助手缓存", 10), (5, "重复文件", 17), (6, "容器清理", 3), (7, "仓库瘦身", 9),
        ];
        const RUN_TABS: [(usize, &str, usize); 4] = [
            (0, "进程查看", 4), (1, "端口查看", 8), (2, "上传监控", 14), (3, "启动管理", 11),
        ];
        match scene_of_page(self.page) {
            1 => {
                let cur = CLEAN_TABS.iter().find(|(_, _, p)| *p == self.page).map(|(i, _, _)| *i).unwrap_or(0);
                let mut sel = cur;
                ui.column().w_fill().px(20).pt(4).pb(4).children(|ui| {
                    ui.tabs(&mut sel, &[(0usize, "智能扫描"), (1, "卸载残留"), (2, "开发清理"), (3, "社交缓存"), (4, "助手缓存"), (5, "重复文件"), (6, "容器清理"), (7, "仓库瘦身")]);
                });
                if sel != cur {
                    if let Some((_, _, pg)) = CLEAN_TABS.iter().find(|(i, _, _)| *i == sel) {
                        self.page = *pg;
                    }
                }
            }
            3 => {
                let cur = RUN_TABS.iter().find(|(_, _, p)| *p == self.page).map(|(i, _, _)| *i).unwrap_or(0);
                let mut sel = cur;
                ui.column().w_fill().px(20).pt(4).pb(4).children(|ui| {
                    ui.tabs(&mut sel, &[(0usize, "进程查看"), (1, "端口查看"), (2, "上传监控"), (3, "启动管理")]);
                });
                if sel != cur {
                    if let Some((_, _, pg)) = RUN_TABS.iter().find(|(i, _, _)| *i == sel) {
                        self.page = *pg;
                    }
                }
            }
            _ => {}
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
                    ui.text(banner_text).text_sm().font_medium().w_fill().truncate();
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
            let visual_name = if self.exec_visual_name.trim().is_empty() { "选中的项目".to_string() } else { self.exec_visual_name.clone() };
            let visual_path = self.exec_visual_path.clone();
            let stage = self.exec_stage.clone();
            let done_n = self.exec_done;
            let total_n = self.exec_total;
            let vault_mode = self.exec_mode_label_vault;
            let anim_on = self.config.warm_animations;
            let elapsed_s = self.exec_started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
            let real_frac = if total_n > 0 { (done_n as f32 / total_n as f32).clamp(0.0, 1.0) } else { 0.35 };
            let mut cancel_clicked = false;

            // 预取图标位图用于拆像素成彩色粒子
            let icon_bmp = if !visual_path.is_empty() { self.icons.get(&visual_path) } else { None };

            ui.column().w_fill().px(14).pt(10).children(|ui| {
                let card_bg = ui.theme().surface;
                let edge = ui.theme().accent.alpha(0.30);
                ui.column().w_fill().bg(card_bg).rounded(16.0).border(1, edge).px(14.0).py(10.0).gap(8.0).children(|ui| {
                            ui.row().w_fill().items_center().gap(16.0).children(|ui| {
                        // 左：粒子消散舞台画布（图标拆成彩色粒子随进度向右上方飞散蒸发）
                        draw_disintegration_canvas(ui, icon_bmp.as_ref(), &visual_path, real_frac, anim_on, elapsed_s as f32);

                        // 右：任务说明与进度
                        ui.column().w_fill().gap(6.0).children(|ui| {
                            ui.row().w_fill().justify_between().items_center().gap(10.0).children(|ui| {
                                ui.row().items_center().gap(8.0).children(|ui| {
                                    ui.spinner();
                                    ui.text(format!("粒子消散中 · {visual_name}")).font_medium().text_size(15).line_height(21);
                                });
                                if ui.button("取消剩余").small().outline().clicked() {
                                    cancel_clicked = true;
                                }
                            });
                            ui.row().w_fill().justify_between().items_center().children(|ui| {
                                ui.text(format!("{stage}（已耗时 {elapsed_s} 秒）")).text_size(13).muted().line_clamp(1).w_fill();
                                ui.text(format!("{done_n} / {total_n}")).text_size(13).mono().font_medium();
                            });
                            if total_n > 0 {
                                let smooth_frac = if anim_on {
                                    ui.animate_with("exec_progress_particle_bar", real_frac, cpui::Motion::new(0.35)) as f64
                                } else { real_frac as f64 };
                                ui.progress(Some(smooth_frac.clamp(0.0, 1.0)));
                            } else {
                                ui.progress(None::<f64>);
                            }
                            ui.text(if vault_mode {
                                "已消散入袋的文件已收入保险箱，随时可一键放回原处；遇到密码框输入密码即可继续。"
                            } else {
                                "正在安全移除选中文件，若遇系统密码框或「App 管理」权限弹窗，输入密码即可继续。"
                            }).text_size(12).muted().w_fill().line_clamp(1);
                        });
                    });
                });
            });
            if cancel_clicked {
                self.exec_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                self.exec_stage = "正在取消剩余未处理项目…".into();
            }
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
        let home_str = fxcore::safety::home_dir().to_string_lossy().into_owned();
        let pure_count = if is_vault {
            plan.items.iter().filter(|it| matches!(&it.action, fxcore::models::RemovalAction::Path(p) if fxcore::models::is_renewable_cache_path(p, &home_str))).count()
        } else { 0 };
        let has_term = plan.terminate_app.is_some();
        let admin_count = plan.admin_count;
        let has_command = plan.has_command;
        let extra_warning = plan.extra_warning.clone();

        let mut do_cancel = false;
        let mut do_confirm = false;
        ui.dialog("fxclear_confirm_exec").title(title).children(|ui| {
            ui.column().w_fill().gap(12).children(|ui| {
                ui.row().w_fill().px(4).py(6).gap(30).items_center().children(|ui| {
                    ui.column().gap(2).children(|ui| {
                        ui.text(format!("{n_items}")).font_bold().text_size(30).line_height(36);
                        ui.text("已选项目").text_size(12).muted();
                    });
                    ui.column().gap(2).children(|ui| {
                        ui.text(&est).font_bold().text_size(30).line_height(36);
                        ui.text("预计大小").text_size(12).muted();
                    });
                    ui.column().gap(4).children(|ui| {
                        if is_vault { ui.badge("保险箱 · 可还原").primary(); }
                        else if is_trash { ui.badge("废纸篓 · 可恢复"); }
                        else { ui.badge("彻底删除 · 不可恢复").danger(); }
                    });
                });
                ui.column().w_fill().gap(8).pl(2).children(|ui| {
                    if let Some(w) = &extra_warning {
                        ui.text(w).text_size(13).line_height(20).w_fill();
                    }
                    if has_term {
                        ui.text("· 会先自动退出目标应用及其后台进程").text_size(13).line_height(20);
                    }
                    if admin_count > 0 {
                        ui.text(format!("· {admin_count} 项系统文件需密码授权，合并为最多 1 次密码框")).text_size(13).line_height(20).w_fill();
                    }
                    if has_command {
                        ui.text("· 含官方清理命令（如 brew / docker），执行后立即生效").text_size(13).line_height(20).w_fill();
                    }
                    if pure_count > 0 {
                        let tip = if pure_count == n_items {
                            "· 所选均为可再生纯缓存：直接物理清理并立即释放空间（不进保险箱）".to_string()
                        } else {
                            format!("· 其中 {pure_count} 项纯缓存直接清理释放；其余配置与数据放入保险箱可还原")
                        };
                        ui.text(tip).text_size(13).line_height(20).w_fill();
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


/// 绘制一枚 macOS 风渐变圆角图标砖 + 下方 Dock 指示灯，返回是否被点击（支持鼠标与无障碍 Action::Click）。
fn draw_dock_tile(ui: &mut Ui<'_>, active: bool, val: usize, label: &str, icon: IconName, c0: u32, c1: u32, anim_on: bool) -> (bool, bool) {
    // 平滑弹簧插值尺寸：绘制时读取上帧值，绘制后根据本帧 hover/active 状态向目标值推进
    static SCALES: std::sync::OnceLock<std::sync::Mutex<[f32; 7]>> = std::sync::OnceLock::new();
    let store = SCALES.get_or_init(|| std::sync::Mutex::new([38.0, 38.0, 38.0, 38.0, 38.0, 38.0, 38.0]));

    // 读取上帧平滑值做插值（弹簧近似），target 根据 hover/active 计算
    let prev = store.lock().map(|g| g[val]).unwrap_or(38.0);

    let sz = prev;
    let resp = ui.canvas(54, 50).focusable().keys(&[cpui::Key::Enter, cpui::Key::Space]).aria_role(cpui::accesskit::Role::Button).aria_label(label).paint(move |p| {
        let cx = 27.0;
        let cy = 24.0;
        let isz = sz;

        // 柔和落地阴影（随尺寸微扩）
        p.rounded(
            cpui::Rect::new(cx - isz * 0.44, cy - isz * 0.44 + 4.0, isz * 0.88, isz * 0.88),
            isz * 0.26,
            cpui::Color::hex(0x000000).alpha(if active { 0.28 } else { 0.18 }),
        );

        // 渐变宝石底色（对角 135° 渐变）
        p.fill_gradient(
            cpui::Rect::new(cx - isz * 0.5, cy - isz * 0.5, isz, isz),
            isz * 0.27,
            cpui::GradientShape::Linear(135.0),
            &[
                cpui::ColorStop::new(cpui::Color::hex(c0), 0.0),
                cpui::ColorStop::new(cpui::Color::hex(c1), 1.0),
            ],
        );

        // 顶部高光内沿（macOS 玻璃图标质感）
        p.rounded(
            cpui::Rect::new(cx - isz * 0.42, cy - isz * 0.42, isz * 0.84, isz * 0.24),
            isz * 0.12,
            cpui::Color::hex(0xFFFFFF).alpha(0.14),
        );

        // 纯白矢量图标居中
        let icon_s = isz * 0.52;
        p.icon(icon, cpui::Rect::new(cx - icon_s * 0.5, cy - icon_s * 0.5, icon_s, icon_s), cpui::Color::hex(0xFFFFFF));


    });

    if resp.hovered() {
        ui.set_cursor(cpui::CursorIcon::Pointer);
    }

    // 更新弹簧缓存（hover 目标 45px，active 40px，普通 37px，弹性趋近）
    let goal = if resp.hovered() { 46.0 } else if active { 40.0 } else { 37.5 };
    if let Ok(mut guard) = store.lock() {
        if !anim_on {
            guard[val] = goal;
        } else {
            guard[val] += (goal - guard[val]) * 0.38;
            if resp.hovered() {
                ui.request_repaint_after(std::time::Duration::from_millis(16));
            }
        }
    }

    // 键盘 Enter/Space 也能触发
    let hovered_now = resp.hovered();
    let kb_click = resp.focused() && (ui.key_pressed_on(&resp, cpui::Key::Enter) || ui.key_pressed_on(&resp, cpui::Key::Space));
    (resp.clicked() || kb_click, hovered_now)
}

// ============================================================================
// 顶部液态融合滑轨（矢量液滴 + 凹颈贝塞尔液桥 + 速度体积守恒拉伸弹簧物理）
// ============================================================================

struct LiquidSim {
    x: f32,
    vx: f32,
    orbit_amp: f32,
    phase: f32,
    last_instant: std::time::Instant,
}

fn liquid_hover_slot() -> &'static std::sync::Mutex<(usize, bool)> {
    static H: std::sync::OnceLock<std::sync::Mutex<(usize, bool)>> = std::sync::OnceLock::new();
    H.get_or_init(|| std::sync::Mutex::new((0, false)))
}

fn liquid_tile_center_x(i: usize) -> f32 {
    14.0 + i as f32 * 58.0 + 27.0
}

fn draw_liquid_stack_base(ui: &mut Ui<'_>, active_scene: usize, dock_bg: cpui::Color, dock_border: cpui::Color, accent: cpui::Color, anim_on: bool) {
    let sel_x = liquid_tile_center_x(active_scene);
    let hov_info = liquid_hover_slot().lock().map(|g| *g).unwrap_or((0, false));
    let target_x = if hov_info.1 { liquid_tile_center_x(hov_info.0) } else { sel_x };

    static SIM: std::sync::OnceLock<std::sync::Mutex<LiquidSim>> = std::sync::OnceLock::new();
    let cell = SIM.get_or_init(|| std::sync::Mutex::new(LiquidSim {
        x: sel_x, vx: 0.0, orbit_amp: 0.0, phase: 0.0, last_instant: std::time::Instant::now(),
    }));

    let now = std::time::Instant::now();
    let (x, vx, orbit_amp, phase) = {
        let mut s = cell.lock().unwrap();
        let dt = (now - s.last_instant).as_secs_f32().clamp(0.001, 0.04);
        s.last_instant = now;
        if anim_on {
            let k = 320.0f32;
            let c = 22.0f32;
            let ax = -k * (s.x - target_x) - c * s.vx;
            s.vx += ax * dt;
            s.x += s.vx * dt;
            if (s.x - target_x).abs() < 0.12 && s.vx.abs() < 1.2 {
                s.x = target_x;
                s.vx = 0.0;
            }
            let want_amp = if hov_info.1 { 22.0 } else { 14.0 * (s.vx.abs() / 140.0).min(1.0) };
            s.orbit_amp += (want_amp - s.orbit_amp) * (dt * 9.0).min(1.0);
            if hov_info.1 || s.orbit_amp > 0.5 {
                s.phase += dt * 3.2;
            } else {
                s.orbit_amp = 0.0;
            }
        } else {
            s.x = target_x;
            s.vx = 0.0;
            s.orbit_amp = 0.0;
        }
        (s.x, s.vx, s.orbit_amp, s.phase)
    };

    let need_more = anim_on && (hov_info.1 || vx.abs() > 0.5 || orbit_amp > 0.05 || (x - target_x).abs() > 0.25);
    if need_more {
        ui.request_repaint_after(std::time::Duration::from_millis(16));
    }

    let stretch = 1.0 + (vx.abs() / 360.0).min(1.2);
    let s_fac = stretch.sqrt();
    let main_rx = 8.5 * s_fac;
    let main_ry = 7.0 / s_fac;
    let anc_r = 5.8f32;

    // 卫星小水珠位置
    let sat1_x = x - orbit_amp - orbit_amp * 0.3 * phase.cos();
    let sat1_y = 62.0 + (phase * 1.3).sin() * 3.0;
    let sat2_x = x + orbit_amp + orbit_amp * 0.25 * (phase * 1.2).cos();
    let sat2_y = 62.0 + (phase * 1.15 + 1.6).sin() * 3.0;
    let show_sats = orbit_amp > 0.4;

    // 图标下方的「液柱触手」（连接图标底部 y=42 与液池表面 y=56）：
    // 选中图标有一根常驻液柱；鼠标悬停图标（若与选中不同）升起第二根液态触手连到主液滴，两股液流在池内融合！
    let hov_x = if hov_info.1 { liquid_tile_center_x(hov_info.0) } else { x };
    let hov_pull = if hov_info.1 && (hov_x - sel_x).abs() > 4.0 { 1.0f32 } else { 0.0f32 };

    ui.canvas(454.0, 76.0).paint(move |p| {
        // 1) 胶囊磨砂玻璃底座（圆角渐变 + 极细描边）
        p.fill_gradient(
            cpui::Rect::new(0.0, 0.0, 454.0, 76.0),
            28.0,
            cpui::GradientShape::Linear(90.0),
            &[
                cpui::ColorStop::new(dock_bg.alpha(0.95), 0.0),
                cpui::ColorStop::new(dock_bg.alpha(0.80), 1.0),
            ],
        );
        p.fill_gradient(
            cpui::Rect::new(12.0, 74.5, 430.0, 1.5),
            1.0,
            cpui::GradientShape::Linear(90.0),
            &[
                cpui::ColorStop::new(accent.alpha(0.0), 0.0),
                cpui::ColorStop::new(accent.alpha(0.35), 0.5),
                cpui::ColorStop::new(accent.alpha(0.0), 1.0),
            ],
        );
        let _ = dock_border;

        // 2) 液态层：画在底座下半部，触手向上连向图标
        let cy = 62.0f32;

        // 收集球与桥：液池里的液滴 + 触手末端小球（贴在图标正下方 y=46）
        let mut blobs: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(8);
        // 选中锚点球（池底）
        blobs.push((sel_x, cy, anc_r, anc_r));
        // 主跟随球（池底，被鼠标牵引）
        blobs.push((x, cy, main_rx, main_ry));
        // 选中图标下方液柱中端球（让细柱连接平滑）
        blobs.push((sel_x, 52.5, 3.8, 5.2));
        blobs.push((sel_x, 45.5, 4.2, 3.4));
        if show_sats {
            blobs.push((sat1_x, sat1_y, 3.8, 3.8));
            blobs.push((sat2_x, sat2_y, 3.6, 3.6));
        }
        // 悬停位置上升的液柱小球链（引向目标图标）
        if hov_pull > 0.0 {
            blobs.push((hov_x, 53.0, 4.0, 4.8));
            blobs.push((hov_x, 45.5, 4.4, 3.6));
        }

        // 粘稠液珠链：锚点与主液滴拉开距离时，中间拉出一串随流动摆动的小液珠（间距 18px 保证液桥不断）
        let span = x - sel_x;
        let n_beads = ((span.abs() / 18.0).floor() as usize).min(22);
        if n_beads >= 2 {
            for k in 1..n_beads {
                let f = k as f32 / n_beads as f32;
                // 两端粗中间细的纺锤形 + 流动正弦摆动
                let r = 2.2 + 2.6 * (f - 0.5).abs() * 2.0 * 0.55;
                let wob = (phase * 2.2 + f * 9.0).sin() * 1.8 * (1.0 - (f - 0.5).abs() * 2.0);
                blobs.push((sel_x + span * f, cy + wob, r, r));
            }
        }

        // 辅助：画液态球群（光晕层 + 本体层 + 高光）
        for layer in [0u8, 1u8] {
            let is_glow = layer == 0;
            let color = if is_glow { accent.alpha(0.20) } else { accent };
            let sc = if is_glow { 1.55 } else { 1.0 };
            for i in 0..blobs.len() {
                for j in (i + 1)..blobs.len() {
                    if let Some(path) = goo_bridge_path(blobs[i], blobs[j], sc) {
                        p.fill_path(&path, cpui::FillRule::NonZero, color);
                    }
                }
            }
            for &(cx, cyc, rx, ry) in &blobs {
                p.fill_path(&oval_path(cx, cyc, rx * sc, ry * sc), cpui::FillRule::NonZero, color);
            }
        }

        // 高光点（主液滴和选中液滴顶部果冻反光）
        p.fill_path(&oval_path(x - main_rx * 0.25, cy - main_ry * 0.42, main_rx * 0.36, main_ry * 0.24), cpui::FillRule::NonZero, cpui::Color::hex(0xFFFFFF).alpha(0.55));
        p.fill_path(&oval_path(sel_x - 1.5, cy - anc_r * 0.42, 1.8, 1.1), cpui::FillRule::NonZero, cpui::Color::hex(0xFFFFFF).alpha(0.42));
    });
}

fn oval_path(cx: f32, cy: f32, rx: f32, ry: f32) -> cpui::Path {
    let k = 0.5522848f32;
    let mut p = cpui::Path::new();
    p.move_to(cx - rx, cy);
    p.cubic_to(cx - rx, cy - ry * k, cx - rx * k, cy - ry, cx, cy - ry);
    p.cubic_to(cx + rx * k, cy - ry, cx + rx, cy - ry * k, cx + rx, cy);
    p.cubic_to(cx + rx, cy + ry * k, cx + rx * k, cy + ry, cx, cy + ry);
    p.cubic_to(cx - rx * k, cy + ry, cx - rx, cy + ry * k, cx - rx, cy);
    p.close();
    p
}

fn goo_bridge_path(b1: (f32, f32, f32, f32), b2: (f32, f32, f32, f32), scale: f32) -> Option<cpui::Path> {
    let (x1, y1, rx1, ry1) = (b1.0, b1.1, b1.2 * scale, b1.3 * scale);
    let (x2, y2, rx2, ry2) = (b2.0, b2.1, b2.2 * scale, b2.3 * scale);
    let dx = x2 - x1;
    let dy = y2 - y1;
    let d = (dx * dx + dy * dy).sqrt();
    let avg_r = (rx1.min(ry1) + rx2.min(ry2)) * 0.5;
    let max_span = avg_r * 2.0 + avg_r * 4.4 * scale.min(1.2);
    if d > max_span || avg_r <= 0.1 {
        return None;
    }

    let surface_gap = (d - (rx1 + rx2) * 0.72).max(0.0);
    let strength = (1.0 - surface_gap / (avg_r * 4.4 * scale.min(1.2))).clamp(0.0, 1.0).powf(0.7);
    if strength <= 0.02 {
        return None;
    }

    let ux = if d > 0.001 { dx / d } else { 1.0 };
    let uy = if d > 0.001 { dy / d } else { 0.0 };
    let nx = -uy;
    let ny = ux;

    let inset1 = rx1 * 0.32;
    let inset2 = rx2 * 0.32;
    let t1_up = (x1 + ux * inset1 + nx * ry1 * 0.92, y1 + uy * inset1 + ny * ry1 * 0.92);
    let t1_dn = (x1 + ux * inset1 - nx * ry1 * 0.92, y1 + uy * inset1 - ny * ry1 * 0.92);
    let t2_up = (x2 - ux * inset2 + nx * ry2 * 0.92, y2 - uy * inset2 + ny * ry2 * 0.92);
    let t2_dn = (x2 - ux * inset2 - nx * ry2 * 0.92, y2 - uy * inset2 - ny * ry2 * 0.92);

    let mid_x = (x1 + x2) * 0.5;
    let mid_y = (y1 + y2) * 0.5;
    let neck_off = avg_r * (2.0 * strength - 0.85);
    let c_up = (mid_x + nx * neck_off, mid_y + ny * neck_off);
    let c_dn = (mid_x - nx * neck_off, mid_y - ny * neck_off);

    let mut path = cpui::Path::new();
    path.move_to(t1_up.0, t1_up.1);
    path.quad_to(c_up.0, c_up.1, t2_up.0, t2_up.1);
    path.line_to(t2_dn.0, t2_dn.1);
    path.quad_to(c_dn.0, c_dn.1, t1_dn.0, t1_dn.1);
    path.close();
    Some(path)
}





// ============================================================================
// 卸载清理「粒子消散」舞台：把真实 App 图标拆成 26×26 像素微粒，随清理进度化作彩色星尘飘散
// ============================================================================

#[derive(Clone, Copy)]
struct IconParticle {
    col: f32,  // 网格列归一化 0..1
    row: f32,  // 网格行归一化 0..1
    r: f32,
    g: f32,
    b: f32,
    s1: f32,   // 确定性伪随机种子 1
    s2: f32,   // 确定性伪随机种子 2
}

fn hash_seed(i: usize, salt: usize) -> f32 {
    let mut x = (i as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ ((salt as u64).wrapping_mul(0xBF58476D1CE4E5B9));
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D049BB133111EB);
    x ^= x >> 31;
    ((x >> 40) as f32) / ((1u64 << 24) as f32)
}

fn build_icon_particles(bmp: Option<&cpui::Bitmap>, key: &str) -> Vec<IconParticle> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<(String, Vec<IconParticle>)>> = std::sync::OnceLock::new();
    let cell_store = CACHE.get_or_init(|| std::sync::Mutex::new((String::new(), Vec::new())));
    {
        let g = cell_store.lock().unwrap();
        if g.0 == key && !g.1.is_empty() {
            return g.1.clone();
        }
    }

    let mut out: Vec<IconParticle> = Vec::with_capacity(640);
    if let Some(bmp) = bmp {
        let (w, h) = bmp.size();
        let px = bmp.rgba();
        if w > 0 && h > 0 && px.len() >= (w as usize) * (h as usize) * 4 {
            let n = 24usize;
            for gy in 0..n {
                for gx in 0..n {
                    // 每格采样中心附近 2×2 像素求平均，抗锯齿更自然
                    let sx = (((gx as f32 + 0.5) / n as f32) * w as f32) as usize;
                    let sy = (((gy as f32 + 0.5) / n as f32) * h as f32) as usize;
                    let idx = (sy.min(w.min(h) as usize - 1) * (w as usize) + sx.min(w as usize - 1)) * 4;
                    let (r, g, b, a) = (px[idx], px[idx + 1], px[idx + 2], px[idx + 3]);
                    if a < 50 { continue; } // 透明像素直接跳过，不变成粒子
                    let af = (a as f32) / 255.0;
                    out.push(IconParticle {
                        col: gx as f32 / (n as f32 - 1.0),
                        row: gy as f32 / (n as f32 - 1.0),
                        r: (r as f32) / 255.0 * af + 0.02,
                        g: (g as f32) / 255.0 * af + 0.02,
                        b: (b as f32) / 255.0 * af + 0.02,
                        s1: hash_seed(gy * n + gx, 11),
                        s2: hash_seed(gy * n + gx, 29),
                    });
                }
            }
        }
    }

    // 若图标不可用（非 App 目录清理），生成一枚琥珀色渐变方块图标粒子模型
    if out.is_empty() {
        let n = 20usize;
        for gy in 0..n {
            for gx in 0..n {
                let in_core = gx >= 3 && gx < n - 3 && gy >= 3 && gy < n - 3;
                if !in_core { continue; }
                let u = gy as f32 / n as f32;
                out.push(IconParticle {
                    col: gx as f32 / (n as f32 - 1.0),
                    row: gy as f32 / (n as f32 - 1.0),
                    r: 0.98,
                    g: 0.75 - u * 0.24,
                    b: 0.36 - u * 0.18,
                    s1: hash_seed(gy * n + gx, 11),
                    s2: hash_seed(gy * n + gx, 29),
                });
            }
        }
    }

    if let Ok(mut w) = cell_store.lock() {
        w.0 = key.to_string();
        w.1 = out.clone();
    }
    out
}

fn draw_disintegration_canvas(ui: &mut Ui<'_>, bmp: Option<&cpui::Bitmap>, path_key: &str, real_frac: f32, anim_on: bool, elapsed: f32) {
    let key = format!("{}:{}", if path_key.is_empty() { "generic" } else { path_key }, bmp.map(|b| b.size().0).unwrap_or(0));
    let particles = build_icon_particles(bmp, &key);

    if anim_on {
        ui.request_repaint_after(std::time::Duration::from_millis(16));
    }

    let t = elapsed;
    // 消散波前：真实进度推进 + 随时间缓慢的呼吸推进，首帧与慢步骤也有粒子在飘散
    let wave = (0.10 + real_frac * 0.92 + (t * 0.10).min(0.16)).clamp(0.0, 1.12);

    ui.row().w(178.0).h(124.0).justify_center().items_center().children(|ui| {
        ui.canvas(178.0, 124.0).paint(move |p| {
            // 暖色径向光晕底座
            p.fill_gradient(
                cpui::Rect::new(12.0, 16.0, 154.0, 104.0),
                52.0,
                cpui::GradientShape::Radial,
                &[
                    cpui::ColorStop::new(cpui::Color::hex(0xF09A3E).alpha(0.20), 0.0),
                    cpui::ColorStop::new(cpui::Color::hex(0xF09A3E).alpha(0.0), 1.0),
                ],
            );

            let base_x = 34.0f32;
            let base_y = 20.0f32;
            let grid_px = 90.0f32;
            let base_sz = grid_px / 24.0;

            // 波前扫描光带：沿消散前沿画一条斜向流动的金色光线
            if wave < 0.98 {
                let mut prev: Option<(f32, f32)> = None;
                for step in 0..=20 {
                    let row = step as f32 / 20.0;
                    let col = 1.0 - (wave / 0.76 - row * 0.58) / 0.42;
                    if (0.0..=1.0).contains(&col) {
                        let x = base_x + col * grid_px;
                        let y = base_y + row * grid_px;
                        if let Some((px_, py_)) = prev {
                            p.line((px_, py_), (x, y), 7.0, cpui::Color::hex(0xFFC46B).alpha(0.10));
                            p.line((px_, py_), (x, y), 2.0, cpui::Color::hex(0xFFD08A).alpha(0.42));
                        }
                        prev = Some((x, y));
                    } else {
                        prev = None;
                    }
                }
            }

            for pt in &particles {
                let thr = ((1.0 - pt.col) * 0.42 + pt.row * 0.58) * 0.76 + pt.s1 * 0.18;
                let local = ((wave - thr) / 0.24).clamp(0.0, 1.0);
                let x0 = base_x + pt.col * grid_px;
                let y0 = base_y + pt.row * grid_px;

                if local <= 0.002 {
                    // 未消散部分：严丝合缝拼成完整原图标
                    p.rounded(
                        cpui::Rect::new(x0 - base_sz * 0.54, y0 - base_sz * 0.54, base_sz * 1.08, base_sz * 1.08),
                        0.9,
                        cpui::Color { r: pt.r, g: pt.g, b: pt.b, a: 1.0 },
                    );
                    continue;
                }

                // 消散中的粒子：分 4 个时间切片画拖尾（越早越淡越小），再画发光圆尘本体
                for tail in 0..4u32 {
                    let l = (local - tail as f32 * 0.07).clamp(0.0, 1.0);
                    if l <= 0.002 { continue; }
                    let ease = l.powf(1.25);
                    let sway = (l * 5.2 + pt.s2 * 6.283).sin() * 8.0 * l;
                    let dx = ease * (24.0 + pt.s1 * 46.0) + sway + l * l * 18.0;
                    let dy = -ease * (26.0 + pt.s2 * 54.0);
                    let fade = 1.0 - tail as f32 * 0.24;
                    let s = (base_sz * 1.08) * (1.0 - l * 0.82) * (if tail == 0 { 1.0 } else { 0.78 });
                    if s <= 0.2 { continue; }

                    let alpha = (1.0 - l).powf(1.35).clamp(0.0, 1.0) * fade;
                    // 初段染上暖金高光，像被点燃分解成光尘
                    let glow_mix = (1.0 - (l * 2.6)).clamp(0.0, 0.6);
                    let r = (pt.r * (1.0 - glow_mix) + 1.0 * glow_mix).clamp(0.0, 1.0);
                    let g = (pt.g * (1.0 - glow_mix) + 0.76 * glow_mix).clamp(0.0, 1.0);
                    let b = (pt.b * (1.0 - glow_mix) + 0.34 * glow_mix).clamp(0.0, 1.0);

                    let cx = x0 + dx;
                    let cy = y0 + dy;
                    if tail == 0 {
                        // 外圈柔光晕
                        let hs = s * 2.5;
                        p.rounded(
                            cpui::Rect::new(cx - hs * 0.5, cy - hs * 0.5, hs, hs),
                            hs * 0.5,
                            cpui::Color { r, g, b, a: alpha * 0.20 },
                        );
                    }
                    // 圆尘本体（圆角拉满 = 正圆）
                    p.rounded(
                        cpui::Rect::new(cx - s * 0.5, cy - s * 0.5, s, s),
                        s * 0.5,
                        cpui::Color { r, g, b, a: alpha },
                    );
                }
            }

            // 漫天金色微火星（独立于图标粒子的环境光尘）
            for k in 0..26usize {
                let sp = ((t * 0.75 + k as f32 * 0.137) % 1.0).clamp(0.0, 1.0);
                let fx = base_x + (1.0 - wave * 0.85) * grid_px * (0.5 + hash_seed(k, 71) * 0.8) + sp * 48.0;
                let fy = base_y + hash_seed(k, 83) * grid_px - sp * 62.0;
                let fa = (1.0 - sp) * 0.6;
                let fs = 2.0 + hash_seed(k, 97) * 1.6;
                p.rounded(cpui::Rect::new(fx, fy, fs, fs), fs * 0.5, cpui::Color::hex(0xFFC46B).alpha(fa));
            }
        });
    });
}

impl cpui::App for FxClearApp {
    /// 拦截窗口红叉关闭、菜单退出、⌘Q 与 Dock 退出：若卸载/清理、软件升级或市场安装仍在进行，先弹窗确认。
    fn close_requested(&mut self, _window: cpui::Window) -> bool {
        let allow = self.request_quit_guard();
        if !allow {
            if let Some(w) = &self.waker {
                w.wake();
            }
        }
        allow
    }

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

        ui.column().w_fill().h_fill().gap(0).children(|ui| {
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

            self.draw_top_scene_bar(ui);
            self.draw_top_banners(ui);
            match self.page {
                1 => { self.apps_sub_tab = 1; self.page = 0; }
                15 => { self.apps_sub_tab = 2; self.page = 0; }
                16 => { self.dev.sub_tab = 1; self.page = 2; }
                18 => { self.dev.sub_tab = 2; self.page = 2; }
                _ => {}
            }
            self.draw_scene_sub_tabs(ui);

            ui.column().w_fill().h_fill().gap(0).opacity(page_alpha).children(|ui| {
                match self.page {
                    20 => crate::views::home::render_home_page(self, ui),
                    19 => scan_hub::render_scan_hub_page(self, ui),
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

        self.draw_confirm_dialog(ui);
        self.draw_quit_task_guard_dialog(ui);
    }
}



/// 「应用管理」统一容器页：顶部 4 字子标签切换「应用卸载 / 应用更新 / 软件市场」，三者数据完全独立
/// 「应用管理」场景容器页：三张横向「生命周期阶段场景卡」（软件库 / 可升级 / 软件市场）替代传统 Tab 条。
fn render_apps_hub_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let cur = app.apps_sub_tab;
    let upd_n = app.updates.iter().filter(|c| c.can_one_click()).count();
    let app_n = app.apps.len();

    ui.column().w_fill().h_fill().pt(8).children(|ui| {
        // 三张横向阶段卡（按钮 label 精确为 应用卸载 / 应用更新 / 软件市场，装饰图形在旁边独立绘制）
        ui.row().w_fill().px(22).pb(10).gap(12).children(|ui| {
            // 卡 1：应用卸载（管理本机）
            draw_app_stage_card(ui, cur == 0, 0, "应用卸载", IconName::Layers, 0xFF9A62, 0xE5633C,
                &format!("{app_n} 款已装"), &mut app.apps_sub_tab);
            // 卡 2：应用更新（升级）
            draw_app_stage_card(ui, cur == 1, 1, "应用更新", IconName::ArrowUp, 0x5CC8FF, 0x3B6EF6,
                &if upd_n > 0 { format!("{upd_n} 个可升级") } else { "已是最新".to_string() }, &mut app.apps_sub_tab);
            // 卡 3：软件市场（发现 Brew 软件）
            draw_app_stage_card(ui, cur == 2, 2, "软件市场", IconName::ShoppingBag, 0xC098FF, 0x8655E8,
                "Brew 官方精选", &mut app.apps_sub_tab);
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

fn draw_app_stage_card(
    ui: &mut Ui<'_>,
    active: bool,
    tab_idx: usize,
    label: &str,
    icon: IconName,
    c0: u32,
    c1: u32,
    sub: &str,
    sub_tab: &mut usize,
) {
    let is_dark = ui.theme().background.r < 0.4;
    let bg = if active {
        if is_dark { ui.theme().accent.alpha(0.13) } else { ui.theme().accent.alpha(0.10) }
    } else {
        ui.theme().surface.alpha(0.85)
    };
    let sub_c = ui.theme().muted_foreground;
    let mut hit = false;
    let mut tile_clicked = false;

    let (_, resp) = ui.container(
        cpui::Style::row().w_fill().h(64.0).bg(bg).rounded(16.0).px(14.0).gap(12.0).items_center()
    ).children_with_response(|ui| {
        // 左侧渐变彩色图标砖（canvas 画，增强视觉张力）
        ui.canvas(36, 36).paint(move |p| {
            p.fill_gradient(
                cpui::Rect::new(0.0, 0.0, 36.0, 36.0),
                10.0,
                cpui::GradientShape::Linear(135.0),
                &[cpui::ColorStop::new(cpui::Color::hex(c0), 0.0), cpui::ColorStop::new(cpui::Color::hex(c1), 1.0)],
            );
            p.icon(icon, cpui::Rect::new(9.0, 9.0, 18.0, 18.0), cpui::Color::hex(0xFFFFFF));
        });
        ui.column().w_fill().gap(3).items_start().children(|ui| {
            if ui.button(label).small().ghost().clicked() {
                tile_clicked = true;
            }
            ui.text(sub.to_string()).text_size(12).text_color(sub_c).line_clamp(1);
        });
        if active {
            // 右侧小琥珀圆点标记当前场景
            let dot_c = ui.theme().accent;
            ui.canvas(8, 8).paint(move |p| {
                p.rounded(cpui::Rect::new(0.0, 0.0, 8.0, 8.0), 4.0, dot_c);
            });
        }
    });
    if resp.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
    if resp.clicked() { hit = true; }
    if hit || tile_clicked {
        *sub_tab = tab_idx;
    }
}
