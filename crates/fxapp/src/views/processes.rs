use std::time::Duration;

use cpui::{Color, Font, Rect, Sizing, Ui};
use fxcore::models::format_bytes;
use fxcore::process_mgr::ProcessInfo;

use crate::state::{ClusterPending, FxClearApp};
use crate::views::common::shorten_home;
use crate::views::kit;

fn total_ram_bytes() -> u64 { fxcore::fsutil::total_physical_memory_bytes() }

fn filtered_procs(app: &FxClearApp) -> Vec<ProcessInfo> {
    let q = app.proc_search.trim().to_lowercase();
    let mut list: Vec<ProcessInfo> = app
        .procs
        .iter()
        .filter(|p| {
            if app.proc_only_apps && p.app_bundle.is_none() { return false; }
            if q.is_empty() { return true; }
            p.name.to_lowercase().contains(&q) || p.path.to_lowercase().contains(&q) || p.pid.to_string() == q
        })
        .cloned()
        .collect();
    match app.proc_sort {
        0 => list.sort_by(|a, b| b.mem_bytes.cmp(&a.mem_bytes)),
        1 => list.sort_by(|a, b| b.cpu_percent.partial_cmp(&a.cpu_percent).unwrap_or(std::cmp::Ordering::Equal)),
        _ => list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
    }
    list
}

fn draw_bar_panel(
    ui: &mut Ui<'_>,
    title: &str,
    rows: &[(String, String, f32, Color)],
    clicked_band: &mut Option<usize>,
) {
    let rows_snapshot = rows.to_vec();
    let panel_rows = rows.to_vec();
    let surf = ui.theme().surface;
    ui.column().w_fill().bg(surf).rounded(14).px(14).py(10).gap(6).children(|ui| {
        ui.text(title).font_medium().text_size(13);
        let canvas_rows = panel_rows.clone();
        let resp = ui.canvas(Sizing::FILL, 176).track_pointer().paint(move |p| {
            let (w, _h) = p.size();
            let fg_c = p.theme().foreground;
            let muted_fg = p.theme().muted_foreground;
            let muted_bg = p.theme().muted;
            let label_w = 132.0;
            let val_w = 76.0;
            let bar_max = (w - label_w - val_w - 12.0).max(40.0);
            let step = 21.0;
            for (i, (name, val_s, frac, color)) in canvas_rows.iter().enumerate() {
                let y = 4.0 + i as f32 * step;
                let clipped: String = if name.chars().count() > 15 { name.chars().take(14).collect::<String>() + "…" } else { name.clone() };
                p.text(Font::ui(12.0), (0.0, y + 1.0), clipped, fg_c);
                // 底槽细条
                p.rounded(Rect::new(label_w, y + 3.0, bar_max, 10.0), 3.0, muted_bg);
                let bw = (bar_max * frac.clamp(0.02, 1.0)).max(3.0);
                p.rounded(Rect::new(label_w, y + 3.0, bw, 10.0), 3.0, *color);
                p.text(Font::mono(12.0), (label_w + bar_max + 8.0, y + 1.0), val_s.clone(), muted_fg);
            }
        });
        if resp.clicked() && resp.hovered() {
            if let Some((_mx, my)) = ui.pointer() {
                let ly = my - resp.rect().y;
                let idx = ((ly - 4.0) / 21.0).floor() as i32;
                if idx >= 0 && (idx as usize) < rows_snapshot.len() {
                    *clicked_band = Some(idx as usize);
                }
            }
        }
    });
}

pub fn render_processes_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if app.procs.is_empty() && !app.procs_loading {
        app.start_proc_refresh();
    }
    if app.proc_auto {
        ui.request_repaint_after(Duration::from_millis(500));
        let due = app.last_proc_refresh.map(|t| t.elapsed() >= Duration::from_secs(3)).unwrap_or(true);
        if due {
            app.start_proc_refresh();
        }
    }

    ui.column().w_fill().h_fill().px(20).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().pt(4).children(|ui| {
            ui.row().gap(16).items_center().children(|ui| {
                ui.text("进程查看").font_bold().text_size(20).line_height(26);
                crate::views::modern_ui::segmented_switch(ui, &mut app.proc_view_tab, &[(0usize, "资源占用", cpui::IconName::Cpu), (1, "线程与死锁", cpui::IconName::GitBranch)]);
            });
            if app.proc_view_tab == 0 {
            ui.row().gap(10).items_center().children(|ui| {
                let before = app.proc_auto;
                ui.switch(&mut app.proc_auto, "自动刷新（3 秒）");
                if before != app.proc_auto {
                    app.config.proc_auto_refresh = app.proc_auto;
                    app.save_cfg();
                }
                if ui.button("刷新").small().outline().disabled(app.procs_loading).clicked() {
                    app.start_proc_refresh();
                }
            });
            }
            if app.proc_view_tab == 1 {
                ui.text("全程不暂停程序").text_size(12).muted();
            }
        });

        draw_cluster_dialog_always(app, ui);
        if app.proc_view_tab == 1 {
            ui.column().w_fill().h_fill().children(|ui| {
                crate::views::threads::render_threads_analysis(app, ui);
            });
            // 若从线程页点击了「结束这个卡死进程」，复用本页根级强杀确认弹窗
            if app.confirm_kill.is_some() && !ui.is_dialog_open("fxclear_kill_proc") {
                ui.open_dialog("fxclear_kill_proc");
            }
            if let Some((pid, _, name)) = app.confirm_kill.clone() {
                if ui.alert_dialog("fxclear_kill_proc", format!("强制结束进程 {name}？"))
                    .description(format!("将向 PID {pid} 发送 SIGKILL 立即终止进程，未保存的数据可能丢失。确认继续？"))
                    .cancel("取消")
                    .confirm("强制结束")
                    .danger()
                    .confirmed()
                {
                    app.exec_signal_process(pid, true);
                    app.confirm_kill = None;
                }
            }
            if ui.dialog_dismissed("fxclear_kill_proc") {
                app.confirm_kill = None;
            }
            return;
        }

        if app.proc_list_mode == 1 {
        // ===== 1. 顶部双排行条形图（CPU 与 内存） =====
        let ram_total = total_ram_bytes();
        let mut cpu_sorted: Vec<&ProcessInfo> = app.procs.iter().collect();
        cpu_sorted.sort_by(|a, b| b.cpu_percent.partial_cmp(&a.cpu_percent).unwrap_or(std::cmp::Ordering::Equal));
        let max_cpu = cpu_sorted.first().map(|p| p.cpu_percent).unwrap_or(1.0).max(10.0);
        let cpu_accent = ui.theme().accent;

        let cpu_rows: Vec<(String, String, f32, Color)> = cpu_sorted.iter().take(8).map(|p| {
            (p.name.clone(), format!("{:.0}%", p.cpu_percent), p.cpu_percent / max_cpu, cpu_accent)
        }).collect();

        let mut mem_sorted: Vec<&ProcessInfo> = app.procs.iter().collect();
        mem_sorted.sort_by(|a, b| b.mem_bytes.cmp(&a.mem_bytes));
        let max_mem = mem_sorted.first().map(|p| p.mem_bytes as f32).unwrap_or(1.0).max(1.0);
        let mem_color = Color::hex(0xB5E8B0);
        let mem_rows: Vec<(String, String, f32, Color)> = if app.proc_list_mode == 0 {
            let mut cls = fxcore::mem_mgr::build_app_clusters(&app.procs, &app.proc_footprints, &|p| fxcore::models::path_exists(p));
            cls.sort_by(|a, b| b.footprint_bytes.cmp(&a.footprint_bytes));
            let max_c = cls.first().map(|c| c.footprint_bytes).unwrap_or(1).max(1) as f32;
            cls.iter().take(8).map(|c| (c.name.clone(), format_bytes(c.footprint_bytes), (c.footprint_bytes as f32) / max_c, mem_color)).collect()
        } else {
            mem_sorted.iter().take(8).map(|p| (p.name.clone(), format_bytes(p.mem_bytes), (p.mem_bytes as f32) / max_mem, mem_color)).collect()
        };

        let mut cpu_bar_click: Option<usize> = None;
        let mut mem_bar_click: Option<usize> = None;
        ui.row().w_fill().gap(12).children(|ui| {
            ui.column().w_fill().children(|ui| {
                draw_bar_panel(ui, "CPU 占用排行 Top 8（点击色条定位进程）", &cpu_rows, &mut cpu_bar_click);
            });
            ui.column().w_fill().children(|ui| {
                let mem_title = if app.proc_list_mode == 0 { format!("内存占用排行 Top 8（应用簇真实内存 · 物理内存共 {}）", format_bytes(ram_total)) } else { format!("内存占用排行 Top 8（物理内存共 {}）", format_bytes(ram_total)) };
                draw_bar_panel(ui, &mem_title, &mem_rows, &mut mem_bar_click);
            });
        });
        if let Some(i) = cpu_bar_click {
            if let Some(p) = cpu_sorted.get(i) {
                app.proc_search = p.name.clone();
            }
        }
        if let Some(i) = mem_bar_click {
            if app.proc_list_mode == 1 {
                if let Some(p) = mem_sorted.get(i) {
                    app.proc_search = p.name.clone();
                }
            }
        }
        }

        let due_mp = app.mem_pressure_last.map(|t| t.elapsed() >= Duration::from_secs(5)).unwrap_or(true);
        if due_mp && !app.mem_pressure_loading && !cfg!(test) {
            app.start_mem_pressure_refresh();
        }
        // 单行紧凑内存压力条（建议文案放 tooltip，不占版面）
        ui.row().w_fill().px(4).py(2).gap(12).items_center().children(|ui| {
            if let Some(mp) = &app.mem_pressure {
                let c = match mp.status_label.as_str() {
                    "轻松" | "正常" => ui.theme().success,
                    "偏紧" => ui.theme().warning,
                    _ => ui.theme().danger,
                };
                let tc = crate::theme::status_text_on_panels(c, ui.theme());
                let tip = mp.advice.clone();
                ui.row().gap(12).items_center().children(|ui| {
                    ui.text(format!("● 内存{}", mp.status_label)).text_size(13).font_medium().text_color(tc).tooltip(&tip);
                    ui.text(format!("余量 {}%", mp.headroom_pct)).text_size(12).muted();
                    ui.text(format!("Swap {}", format_bytes(mp.swap_used_bytes))).text_size(12).muted();
                    ui.text(format!("压缩 {}", format_bytes(mp.compressed_bytes))).text_size(12).muted();
                });
            } else {
                ui.text("● 内存压力未采样").text_size(12).muted();
            }
            if ui.button("刷新内存状态").small().ghost().disabled(app.mem_pressure_loading).clicked() {
                app.start_mem_pressure_refresh();
            }
        });

        // ===== 2. 过滤栏 =====
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text_input(&mut app.proc_search).placeholder("搜索进程名 / PID / 路径…").icon(cpui::IconName::Search).w_fill();
            ui.tabs(&mut app.proc_list_mode, &[(0usize, "按应用聚合"), (1, "单进程列表")]);
            ui.tabs(&mut app.proc_sort, &[(0usize, "按内存"), (1, "按 CPU"), (2, "按名称")]);
            ui.checkbox(&mut app.proc_only_apps, "仅 App 进程");
        });

        // 按应用簇聚合模式：渲染完直接 return（闭包内 return，仅跳过下方单进程列表）
        if app.proc_list_mode == 0 {
            let all_clusters = fxcore::mem_mgr::build_app_clusters(&app.procs, &app.proc_footprints, &|p| fxcore::models::path_exists(p));
            let q = app.proc_search.trim().to_lowercase();
            let mut clusters: Vec<fxcore::mem_mgr::AppCluster> = all_clusters.into_iter().filter(|c| {
                if app.proc_only_apps && c.app_path.is_none() { return false; }
                if q.is_empty() { return true; }
                c.name.to_lowercase().contains(&q)
                    || c.app_path.as_deref().map(|p| p.to_lowercase().contains(&q)).unwrap_or(false)
                    || c.pids.iter().any(|pid| pid.to_string() == q)
            }).collect();
            match app.proc_sort {
                0 => clusters.sort_by(|a, b| b.is_ghost.cmp(&a.is_ghost).then(b.footprint_bytes.cmp(&a.footprint_bytes))),
                1 => clusters.sort_by(|a, b| b.cpu_percent.partial_cmp(&a.cpu_percent).unwrap_or(std::cmp::Ordering::Equal)),
                _ => clusters.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            }
            let max_mem = clusters.iter().map(|c| c.footprint_bytes).max().unwrap_or(1).max(1) as f32;
            let max_cpu_c = clusters.iter().map(|c| c.cpu_percent).fold(1.0f32, f32::max).max(10.0);
            ui.column().w_fill().h_fill().children(|ui| {
                ui.row().w_fill().px(12).pb(4).gap(8).items_center().children(|ui| {
                    let mc = ui.theme().muted_foreground;
                    ui.text("应用簇").text_size(12).text_color(mc).w_fill();
                    ui.text("进程数").text_size(12).text_color(mc).w(52);
                    ui.text("CPU").text_size(12).text_color(mc).w(104);
                    ui.text("真实内存").text_size(12).text_color(mc).w(136);
                    ui.text("操作").text_size(12).text_color(mc).w(232);
                });
                let mut pending_cluster: Option<ClusterPending> = None;
                let mut thread_jump: Option<(i32, String)> = None;
                ui.scroll().w_fill().h_fill().children(|ui| {
                    ui.column().w_fill().gap(2).px(4).pb(16).children(|ui| {
                        for c in clusters.iter().take(300) {
                            let green = kit::hue_on(0x2FBF8F, ui.theme().surface);
                            let accent = ui.theme().accent;
                            let title = if c.protected {
                                format!("[保护] {}", c.name)
                            } else if c.is_ghost {
                                format!("{}（App 已删除·驻留）", c.name)
                            } else {
                                c.name.clone()
                            };
                            let p_cnt = format!("{} 个", c.pids.len());
                            let fp_txt = format_bytes(c.footprint_bytes);
                            let cpu_txt = format!("{:.1}%", c.cpu_percent);
                            let cpu_frac = (c.cpu_percent / max_cpu_c).clamp(0.0, 1.0);
                            let mem_frac = (c.footprint_bytes as f32 / max_mem).clamp(0.0, 1.0);
                            let tip = if c.is_ghost {
                                "所属 App 或可执行文件已不在磁盘上，但进程仍驻留在内存中，可安全整簇退出。".to_string()
                            } else {
                                format!("PID 列表：{:?}", &c.pids[..c.pids.len().min(20)])
                            };
                            kit::clean_row(ui, c.is_ghost, |ui| {
                                ui.row().w_fill().gap(8).items_center().children(|ui| {
                                    ui.text(title).text_size(13).font_medium().truncate().tooltip(&tip).w_fill();
                                    ui.text(p_cnt).text_size(12).mono().muted().w(52);
                                    ui.row().w(104).gap(6).items_center().children(|ui| {
                                        ui.column().w(56).children(|ui| {
                                            kit::meter_bar(ui, ("cl_cpu", c.pids.first().copied().unwrap_or(0)), cpu_frac, 5.0, accent, false);
                                        });
                                        ui.text(cpu_txt).text_size(12).mono().muted();
                                    });
                                    ui.row().w(136).gap(8).items_center().pr(8).children(|ui| {
                                        ui.column().w(46).children(|ui| {
                                            kit::meter_bar(ui, ("cl_mem", c.pids.first().copied().unwrap_or(0)), mem_frac, 5.0, green, false);
                                        });
                                        ui.text(fp_txt).text_size(12).mono().muted().w(78);
                                    });
                                    ui.row().w(232).gap(8).items_center().children(|ui| {
                                        if ui.button("线程").small().outline().tooltip("查看主进程的线程与死锁分析").clicked() {
                                            thread_jump = Some((c.pids[0], c.name.clone()));
                                        }
                                        if c.protected {
                                            ui.text("系统保护").text_size(12).muted().tooltip(&c.protect_reason);
                                        } else {
                                            if c.can_restart {
                                                if ui.button("优雅重启").small().ghost().tooltip("正常退出该 App 全部进程并重新打开（不强杀未保存数据）").clicked() {
                                                    pending_cluster = Some(ClusterPending::Restart { name: c.name.clone(), app_path: c.app_path.clone().unwrap_or_default() });
                                                }
                                            }
                                            if ui.button("退出").small().ghost().tooltip("向该簇全部非保护进程发送 SIGTERM 优雅退出").clicked() {
                                                pending_cluster = Some(ClusterPending::Quit { name: c.name.clone(), pids: c.pids.clone(), force: false });
                                            }

                                        }
                                    });
                                });
                            });
                        }
                    });
                });
                if let Some(p) = pending_cluster {
                    app.cluster_confirm = Some(p);
                }
                if let Some((pid, name)) = thread_jump {
                    app.select_thread_target(pid, name);
                    app.proc_view_tab = 1;
                    app.start_thread_live_refresh();
                }
            });
            return;
        }

        // ===== 3. 紧凑图形化进程列表（每行带迷你占用条） =====
        let filtered = filtered_procs(app);
        let shown: Vec<ProcessInfo> = filtered.into_iter().take(300).collect();
        let max_cpu = shown.iter().map(|p| p.cpu_percent).fold(10.0f32, f32::max);
        let max_mem = shown.iter().map(|p| p.mem_bytes).max().unwrap_or(1).max(1) as f32;


        ui.column().w_fill().h_fill().children(|ui| {
            ui.row().w_fill().px(12).pb(4).gap(8).items_center().children(|ui| {
                let mc = ui.theme().muted_foreground;
                ui.text("进程名称").text_size(12).text_color(mc).w_fill();
                ui.text("PID").text_size(12).text_color(mc).w(46);
                ui.text("CPU").text_size(12).text_color(mc).w(104);
                ui.text("内存").text_size(12).text_color(mc).w(110);
                ui.text("操作").text_size(12).text_color(mc).w(248);
            });

            let mut term_pid: Option<i32> = None;
            let mut kill_target: Option<(i32, String)> = None;
            let mut jump_bundle: Option<String> = None;
            let mut jump_threads_pid: Option<(i32, String)> = None;

            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(2).px(4).pb(16).children(|ui| {
                    for p in &shown {
                        let mut do_term = false;
                        let mut do_kill = false;
                        let mut do_jump = false;
                        let mut do_threads = false;
                        let cpu_frac = (p.cpu_percent / max_cpu as f32).clamp(0.0, 1.0);
                        let mem_frac = ((p.mem_bytes as f32) / max_mem).clamp(0.0, 1.0);
                        let cpu_txt = format!("{:.1}%", p.cpu_percent);
                        let mem_txt = format_bytes(p.mem_bytes);
                        let prot_reason = p.protect_reason.clone();
                        let bundle_opt = p.app_bundle.clone();
                        let name = p.name.clone();
                        let name2 = name.clone();
                        let pid = p.pid;
                        let path = shorten_home(&p.path);
                        let protected = p.protected;
                        let accent = ui.theme().accent;
                        let green = kit::hue_on(0x2FBF8F, ui.theme().surface);

                        kit::clean_row(ui, protected, |ui| {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.column().w_fill().gap(2).children(|ui| {
                                    let shown_name = if protected { format!("[保护] {}", name2) } else { name2 };
                                    ui.text(shown_name).text_size(13).font_medium().truncate().tooltip(&path);
                                });
                                ui.text(pid.to_string()).text_size(12).mono().muted().w(46);
                                ui.row().w(104).gap(6).items_center().children(|ui| {
                                    ui.column().w(56).children(|ui| {
                                        kit::meter_bar(ui, ("proc_cpu", pid), cpu_frac, 5.0, accent, false);
                                    });
                                    ui.text(cpu_txt).text_size(12).mono().muted();
                                });
                                ui.row().w(110).gap(6).items_center().children(|ui| {
                                    ui.column().w(56).children(|ui| {
                                        kit::meter_bar(ui, ("proc_mem", pid), mem_frac, 5.0, green, false);
                                    });
                                    ui.text(mem_txt).text_size(12).mono().muted();
                                });
                                ui.row().w(248).gap(4).items_center().children(|ui| {
                                    if ui.button("线程").small().outline().tooltip("查看该进程的线程状态与死锁分析").clicked() { do_threads = true; }
                                    if protected {
                                        ui.text("系统保护").text_size(12).muted().tooltip(&prot_reason);
                                    } else {
                                        if ui.button("退出").small().ghost().clicked() { do_term = true; }
                                        if ui.button("强杀").small().ghost().clicked() { do_kill = true; }
                                        if bundle_opt.is_some() && ui.button("卸载").small().ghost().clicked() { do_jump = true; }
                                    }
                                });
                            });
                        });

                        if do_threads { jump_threads_pid = Some((pid, name.clone())); }
                        if do_term { term_pid = Some(pid); }
                        if do_kill { kill_target = Some((pid, name.clone())); }
                        if do_jump { if let Some(b) = &bundle_opt { jump_bundle = Some(b.clone()); } }
                    }
                });
            });

            if let Some(pid) = term_pid {
                app.exec_signal_process(pid, false);
            }
            if let Some((pid, n)) = kill_target {
                app.confirm_kill = Some((pid, true, n));
            }
            if let Some(b) = jump_bundle {
                app.open_app_uninstall_by_path(&b);
            }
            if let Some((pid, name)) = jump_threads_pid {
                app.select_thread_target(pid, name);
                app.proc_view_tab = 1;
                app.start_thread_live_refresh();
            }
        });
    });

    if app.confirm_kill.is_some() && !ui.is_dialog_open("fxclear_kill_proc") {
        ui.open_dialog("fxclear_kill_proc");
    }
    if let Some((pid, _, name)) = app.confirm_kill.clone() {
        if ui.alert_dialog("fxclear_kill_proc", format!("强制结束进程 {name}？"))
            .description(format!("将向 PID {pid} 发送 SIGKILL 立即终止进程，未保存的数据可能丢失。确认继续？"))
            .cancel("取消")
            .confirm("强制结束")
            .danger()
            .confirmed()
        {
            app.exec_signal_process(pid, true);
            app.confirm_kill = None;
        }
    }
    if ui.dialog_dismissed("fxclear_kill_proc") {
        app.confirm_kill = None;
    }
}


fn draw_cluster_dialog_always(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if app.cluster_confirm.is_none() {
        if ui.is_dialog_open("fxclear_cluster_confirm") {
            ui.close_dialog("fxclear_cluster_confirm");
        }
        return;
    }
    if !ui.is_dialog_open("fxclear_cluster_confirm") {
        ui.open_dialog("fxclear_cluster_confirm");
    }
    if let Some(p) = app.cluster_confirm.clone() {
        let (title, desc, confirm_lbl, danger): (String, String, &str, bool) = match &p {
            ClusterPending::Quit { name, pids, force } => {
                if *force {
                    (format!("强制结束「{name}」整簇 {} 个进程？", pids.len()), "将向该应用簇所有非保护进程发送 SIGKILL，未保存的数据可能丢失。确认继续？".to_string(), "确认整组强杀", true)
                } else {
                    (format!("优雅退出「{name}」整簇？"), format!("将向「{name}」相关的 {} 个非保护进程发送退出请求（允许正常保存），完成后会核验是否真实退出并记入清理记录。", pids.len()), "确认整组退出", false)
                }
            }
            ClusterPending::Restart { name, .. } => (
                format!("优雅重启「{name}」？"),
                "会先尝试让该 App 正常退出全部进程（等待最多 5 秒，若你在保存弹窗中点取消则不会强杀也不会重开），确认全部退出后自动重新打开它，并对比重启前后的真实内存占用。".to_string(),
                "确认重启应用", false,
            ),
        };
        let mut dlg = ui.alert_dialog("fxclear_cluster_confirm", &title).description(&desc).cancel("取消").confirm(confirm_lbl);
        if danger { dlg = dlg.danger(); }
        if dlg.confirmed() {
            app.exec_cluster_pending(p.clone());
            app.cluster_confirm = None;
        }
        if ui.dialog_dismissed("fxclear_cluster_confirm") {
            app.cluster_confirm = None;
        }
    }
}
