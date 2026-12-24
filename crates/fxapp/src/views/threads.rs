use std::time::Duration;

use cpui::Ui;
use fxcore::thread_analyzer::{build_deadlock_mermaid, DeadlockDiagnosis, DeadlockVerdict, ThreadWaitClass};
use fxcore::process_mgr::ProcessInfo;

use crate::state::FxClearApp;

pub fn render_threads_analysis(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    // 默认自动挑一个值得看的进程：优先 CPU 最高的非保护用户进程，其次当前进程自身之外的第一个 App 进程
    if app.thread_target_pid.is_none() && !app.procs.is_empty() {
        let pick = app.procs.iter()
            .filter(|p| !p.protected)
            .max_by(|a, b| a.cpu_percent.partial_cmp(&b.cpu_percent).unwrap_or(std::cmp::Ordering::Equal))
            .or_else(|| app.procs.first());
        if let Some(p) = pick {
            let (pid, name) = (p.pid, p.name.clone());
            app.select_thread_target(pid, name);
        }
    }

    // 实时线程微秒级刷新（默认每 1.5 秒一次 proc_pidinfo，开销 < 2ms）
    if app.thread_live_auto && !app.thread_diag_loading {
        let due = app.thread_last_live_at.map(|t| t.elapsed() >= Duration::from_millis(1500)).unwrap_or(true);
        if due && !app.thread_live_loading && app.thread_target_pid.is_some() {
            app.start_thread_live_refresh();
        }
    }
    if app.thread_live_auto {
        ui.request_repaint_after(Duration::from_millis(250));
    }

    let mut do_pick_pid: Option<(i32, String)> = None;
    let mut do_live_once = false;
    let mut do_stacks_once = false;
    let mut do_diag_scan: Option<u64> = None;
    let mut copy_toast: Option<String> = None;
    let mut open_confirm_kill_thread_pid: Option<(i32, String)> = None;
    let mut sel_tid: Option<u64> = app.thread_selected_tid;
    let mut picked_from_left: Option<(u64, bool)> = None;
    let mut picked_chip_outer: Option<u64> = None;

    ui.column().w_fill().h_fill().gap(10).children(|ui| {
        // ===== 第 1 行：目标进程选择 + 搜索候选 =====
        draw_target_picker(app, ui, &mut do_pick_pid);

        let Some(pid) = app.thread_target_pid else {
            ui.column().w_fill().bg_muted().rounded_md().p(20).items_center().children(|ui| {
                ui.text("请在上方输入进程名或 PID 选择一个你要分析的进程").font_semibold().text_sm();
            });
            return;
        };
        let target_name = app.thread_target_name.clone();
        let current_proc_info = app.procs.iter().find(|p| p.pid == pid).cloned();

        // ===== 第 2 行：工具栏（刷新 / 抓栈 / 死锁侦探扫描） =====
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(8).items_center().children(|ui| {
                ui.text(format!("正在分析：{} (PID {})", target_name, pid)).font_semibold().text_size(14).w_fill().truncate();
                if let Some(pi) = &current_proc_info {
                    ui.text(format!("总 CPU {:.1}% · 内存 {}", pi.cpu_percent, fxcore::models::format_bytes(pi.mem_bytes))).text_sm().muted();
                } else if !app.thread_live_list.is_empty() {
                    ui.text(format!("{} 线程", app.thread_live_list.len())).text_sm().muted();
                }
            });
            ui.row().gap(8).items_center().children(|ui| {
                let mut la = app.thread_live_auto;
                ui.checkbox(&mut la, "自动刷新线程");
                app.thread_live_auto = la;
                if ui.button("刷新线程列表").small().outline().disabled(app.thread_live_loading || app.thread_target_pid.is_none()).clicked() {
                    do_live_once = true;
                }
                if ui.button("抓栈看调用栈").small().outline().icon(cpui::IconName::Layers).disabled(app.thread_stacks_loading || app.thread_diag_loading).clicked() {
                    do_stacks_once = true;
                }
                if ui.button("死锁侦探扫描").small().primary().icon(cpui::IconName::Search).disabled(app.thread_diag_loading).tooltip("连续抓取 2~3 次调用栈（间隔观察是否零推进），精准识别死锁并排除正常睡眠线程。不会暂停目标进程！").clicked() {
                    do_diag_scan = Some(1800);
                }
            });
        });

        // 进度提示条
        if app.thread_diag_loading {
            ui.row().w_fill().bg_muted().rounded_md().px(12).py(8).gap(8).items_center().children(|ui| {
                ui.spinner();
                ui.text(&app.thread_diag_stage).text_sm().font_semibold().w_fill();
            });
        } else if app.thread_stacks_loading {
            ui.row().w_fill().bg_muted().rounded_md().px(12).py(6).gap(8).items_center().children(|ui| {
                ui.spinner();
                ui.text("正在通过系统 sample 抓取一次全线程调用栈（约 0.2 秒）…").text_sm().muted().w_fill();
            });
        }

        if !app.thread_live_err.is_empty() {
            ui.row().w_fill().bg_muted().rounded_md().px(12).py(8).gap(8).items_center().children(|ui| {
                ui.badge("提示").warning();
                ui.text(&app.thread_live_err).text_sm().w_fill().line_clamp(2).tooltip(&app.thread_live_err);
            });
        }

        // ===== 第 3 部分：死锁诊断结论横幅（核心报告） =====
        if let Some(diag) = app.thread_diag.clone() {
            draw_deadlock_report_card(app, ui, &diag, &mut copy_toast);
        } else if !app.thread_diag_loading {
            ui.row().w_fill().bg_muted().rounded_md().px(12).py(7).gap(8).items_center().children(|ui| {
                ui.text("死锁侦探待命：平时下方线程实时列表每秒微秒级刷新 CPU 与休眠状态；点击「死锁侦探扫描」会进行多轮调用栈停滞比对，直接抓出互等锁死锁的线程与源码行号（不暂停程序）。").text_sm().muted().w_fill();
            });
        }

        // ===== 第 4 部分：左侧实时线程列表 + 右侧选中线程调用栈详情 =====
        ui.row().w_fill().h_fill().gap(12).children(|ui| {
            // 左：实时线程表
            ui.column().w_fill().h_fill().bordered().rounded_md().p(10).gap(8).children(|ui| {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text(format!("实时线程列表（{} 个）", app.thread_live_list.len())).font_semibold().text_sm();
                    ui.checkbox(&mut app.thread_only_active, "只看活跃/锁等待");
                });
                // 表头
                ui.row().w_fill().bg_muted().px(8).py(4).gap(8).items_center().children(|ui| {
                    ui.text("线程名 / TID").text_sm().muted().w_fill();
                    ui.text("CPU").text_sm().muted().w(56);
                    ui.text("状态").text_sm().muted().w(120);
                });

                let mut rows_to_render: Vec<(u64, String, String, String, String, f64, ThreadWaitClass, bool, bool)> = Vec::new();
                let diag_for_badges = app.thread_diag.clone();
                for t in &app.thread_live_list {
                    let diag_row = diag_for_badges.as_ref().and_then(|d| d.rows.iter().find(|r| r.tid == t.tid));
                    let wc = diag_row.map(|r| r.wait_class);
                    let is_ring = diag_row.map(|r| r.in_deadlock_ring).unwrap_or(false);
                    let is_coll = diag_row.map(|r| r.is_collateral_victim).unwrap_or(false);

                    if app.thread_only_active {
                        let active_ok = is_ring || is_coll || wc.map(|w| w.is_lock_contention()).unwrap_or(false) || t.cpu_percent >= 5.0 || t.run_state == 1;
                        if !active_ok { continue; }
                    }
                    let disp_name = if !t.name.is_empty() { t.name.clone() } else if app.thread_stacks.get(&t.tid).map(|st| st.is_main_thread()).unwrap_or(false) { "主线程 (main)".to_string() } else { format!("Thread {}", t.tid) };
                    let tid_str = format!("TID {}", t.tid);
                    let state_txt = if is_ring { "死锁环".to_string() }
                        else if is_coll { "连带阻塞".to_string() }
                        else if let Some(w) = wc { w.label().to_string() }
                        else { t.state_label.clone() };
                    rows_to_render.push((t.tid, disp_name, tid_str, state_txt, format!("{:.1}%", t.cpu_percent), t.cpu_percent, wc.unwrap_or(ThreadWaitClass::OtherWait), is_ring, is_coll));
                }
                // 死锁环排最前，其次按 CPU 降序
                rows_to_render.sort_by(|a, b| b.7.cmp(&a.7).then(a.8.cmp(&b.8)).then(b.5.partial_cmp(&a.5).unwrap_or(std::cmp::Ordering::Equal)));

                if rows_to_render.is_empty() && !app.thread_live_loading {
                    ui.text("暂无线程数据（若进程已退出或属系统保护进程，请换选其他进程）").text_sm().muted().my(10);
                }

                ui.scroll().w_fill().h_fill().children(|ui| {
                    ui.column().w_fill().gap(4).children(|ui| {
                        let mut want_tid: Option<(u64, bool)> = None;
                        for (tid, name, tid_str, state_txt, cpu_txt, cpu_val, _wc, is_ring, is_coll) in rows_to_render.iter() {
                            let selected = sel_tid == Some(*tid);
                            let row_bg = if *is_ring {
                                ui.theme().danger.alpha(0.12)
                            } else if selected {
                                ui.theme().accent.alpha(0.14)
                            } else {
                                ui.theme().surface
                            };
                            let tid_copy = *tid;
                            let mut do_inspect = false;
                            ui.container(cpui::Style::row().w_fill().bg(row_bg).rounded(8.0).px(8).py(6).items_center().gap(8))
                                .children(|ui| {
                                    ui.column().w_fill().gap(2).children(|ui| {
                                        ui.text(name).font_semibold().text_sm().truncate().w_fill();
                                        ui.text(tid_str).text_sm().mono().muted();
                                    });
                                    { let cc = if *cpu_val >= 50.0 { ui.theme().warning } else { ui.theme().muted_foreground }; ui.text(cpu_txt).text_sm().mono().w(48).text_color(cc); }
                                    if ui.button(if selected { "查看中" } else { "看栈" }).small().ghost().clicked() {
                                        do_inspect = true;
                                    }
                                    if *is_ring || *is_coll {
                                        ui.badge(state_txt).danger();
                                    } else {
                                        ui.badge(state_txt);
                                    }
                                });
                            if do_inspect {
                                want_tid = Some((tid_copy, !app.thread_stacks.contains_key(&tid_copy)));
                            }
                        }
                        if let Some((t, need_stacks)) = want_tid {
                            picked_from_left = Some((t, need_stacks));
                        }
                    });
                });
            });

            // 右：调用栈与锁分析详情面板（选择列表项的方式：上方下拉/分段或从线程列表按钮触发）
            ui.column().w_fill().h_fill().bordered().rounded_md().p(10).gap(8).children(|ui| {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text("线程调用栈分析").font_semibold().text_size(14);
                    if app.thread_stacks_at.is_some() {
                        ui.badge("已抓栈快照");
                    } else {
                        ui.badge("尚未抓栈");
                    }
                });

                // 选择要查看栈的线程（快速选择 Chips：默认展示死锁环线程优先，前 12 个）
                let mut chip_options: Vec<(u64, String, bool)> = Vec::new();
                if let Some(diag) = &app.thread_diag {
                    for r in &diag.rows {
                        if r.in_deadlock_ring || r.is_lock_stalled || r.is_collateral_victim {
                            chip_options.push((r.tid, r.name.clone(), r.in_deadlock_ring));
                        }
                    }
                }
                for t in &app.thread_live_list {
                    if chip_options.len() >= 14 { break; }
                    if chip_options.iter().any(|x| x.0 == t.tid) { continue; }
                    let nm = if t.name.is_empty() { format!("#{}", &t.tid.to_string()[t.tid.to_string().len().saturating_sub(4)..]) } else { t.name.chars().take(10).collect() };
                    chip_options.push((t.tid, nm, false));
                }

                let mut picked_tid: Option<u64> = None;
                ui.row().w_fill().gap(4).children(|ui| {
                    for (tid, label, is_ring) in chip_options.iter().take(5) {
                        let text = if *is_ring { format!("环·{}", label) } else { label.clone() };
                        if ui.button(text).small().ghost().clicked() { picked_tid = Some(*tid); }
                    }
                });
                if chip_options.len() > 5 {
                    ui.row().w_fill().gap(4).children(|ui| {
                        for (tid, label, is_ring) in chip_options.iter().skip(5).take(5) {
                            let text = if *is_ring { format!("环·{}", label) } else { label.clone() };
                            if ui.button(text).small().ghost().clicked() { picked_tid = Some(*tid); }
                        }
                    });
                }


                if let Some(pt) = picked_tid { picked_chip_outer = Some(pt); }
                let eff_tid = picked_chip_outer.or(sel_tid).or_else(|| app.thread_live_list.first().map(|t| t.tid));
                if let Some(tid) = eff_tid {
                    let sampled = app.thread_stacks.get(&tid);
                    if let Some(st) = sampled {
                        let stack_snapshot = st.clone();
                                                ui.column().w_fill().h_fill().bg_muted().rounded_md().p(8).gap(4).children(|ui| {
                            ui.text(format!("线程 {} · 共 {} 帧", st.display_name(), st.frames.len())).text_sm().font_semibold().w_fill().truncate();
                            ui.row().w_fill().justify_between().items_center().children(|ui| {
                                ui.text("业务位置").text_sm().muted();
                                ui.text(st.business_location()).text_sm().font_semibold().w_fill().truncate().tooltip(&st.business_location());
                            });
                            ui.separator();
                            ui.scroll().w_fill().h_fill().children(|ui| {
                                ui.column().w_fill().gap(2).children(|ui| {
                                    for (idx, f) in stack_snapshot.frames.iter().rev().enumerate() {
                                        // 倒序显示：栈顶叶子在最上面（最符合开发者阅读 gdb/sample 习惯），同时标明编号
                                        let is_biz = !f.source_loc.is_empty() || (!f.binary.starts_with("libsystem") && f.binary != "dyld" && !f.binary.contains("libdispatch"));
                                        let frame_txt = if f.source_loc.is_empty() {
                                            format!("#{}  {}  ({})", idx, f.symbol, f.binary)
                                        } else {
                                            format!("#{}  {}  ({}: {})", idx, f.symbol, f.binary, f.source_loc)
                                        };
                                        if is_biz {
                                            ui.text(frame_txt).text_sm().font_semibold().w_fill();
                                        } else {
                                            ui.text(frame_txt).text_sm().mono().muted().w_fill();
                                        }
                                    }
                                });
                            });
                        });
                        if ui.button("复制该线程完整调用栈").small().outline().clicked() {
                            let mut txt = format!("线程 {} (TID {}) 调用栈：\n", stack_snapshot.display_name(), tid);
                            for f in stack_snapshot.frames.iter().rev() {
                                txt.push_str(&format!("  {}  (in {}) {} {}\n", f.symbol, f.binary, f.addr, f.source_loc));
                            }
                            ui.copy_text(&txt);
                            copy_toast = Some("已复制该线程完整调用栈".into());
                        }
                                            } else {
                        ui.column().w_fill().h_fill().bg_muted().rounded_md().p(16).gap(8).items_center().justify_center().children(|ui| {
                            ui.text("尚未抓取此进程的调用栈").font_semibold().text_sm();
                            ui.text("点击上方「抓栈看调用栈」（约 0.2 秒）或「死锁侦探扫描」，即可在这里看到每个线程带源码行号的完整调用链。").text_sm().muted().w_fill();
                            if ui.button("立即抓栈看调用栈").small().primary().disabled(app.thread_stacks_loading || app.thread_diag_loading).clicked() {
                                do_stacks_once = true;
                            }
                            if let Some(pi) = app.procs.iter().find(|p| p.pid == pid) {
                                if !pi.protected && ui.button("结束这个卡死进程").small().danger().clicked() {
                                    open_confirm_kill_thread_pid = Some((pid, target_name.clone()));
                                }
                            }
                        });
                    }
                } else {
                    ui.text("暂无选中线程").text_sm().muted();
                }
            });
        });
    });

    if let Some(pt) = picked_chip_outer { sel_tid = Some(pt); }
        if let Some((t, need_stacks)) = picked_from_left {
            sel_tid = Some(t);
            if need_stacks { do_stacks_once = true; }
        }
        app.thread_selected_tid = sel_tid;

        if let Some((pid, name)) = do_pick_pid {
        app.select_thread_target(pid, name);
        app.thread_live_loading = false;
        app.start_thread_live_refresh();
    }
    if do_live_once {
        app.thread_live_loading = false;
        app.start_thread_live_refresh();
    }
    if do_stacks_once {
        app.thread_stacks_loading = false;
        app.start_thread_stack_snapshot();
    }
    if let Some(wms) = do_diag_scan {
        app.start_thread_deadlock_scan(wms);
    }
    if let Some(msg) = copy_toast {
        app.toasts.push((msg, 0));
    }
    if let Some((pid, name)) = open_confirm_kill_thread_pid {
        app.confirm_kill = Some((pid, true, name));
    }
    // 复用全局强杀确认弹窗（由外层 processes.rs 渲染，或在 threads.rs 内自己渲染根级确认）
}

fn draw_target_picker(app: &mut FxClearApp, ui: &mut Ui<'_>, do_pick: &mut Option<(i32, String)>) {
    ui.column().w_fill().bordered().rounded_md().p(10).gap(8).children(|ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("选择目标进程").text_sm().font_semibold().muted();
            ui.text_input(&mut app.thread_search).placeholder("输入进程名或 PID 快速定位（如 java、python、node 或 PID）…").icon(cpui::IconName::Search).w_fill();
            if !app.thread_search.is_empty() && ui.button("✕").small().ghost().clicked() {
                app.thread_search.clear();
            }
            if ui.button("刷新候选").small().ghost().disabled(app.procs_loading).clicked() {
                app.start_proc_refresh();
            }
        });

        // 候选快捷按钮：根据 thread_search 过滤 app.procs（按 CPU 排序前 8 个），没搜索词时展示运行中 App 或高 CPU 进程
        let q = app.thread_search.trim().to_lowercase();
        let mut candidates: Vec<&ProcessInfo> = app.procs.iter().filter(|p| {
            if q.is_empty() {
                // 无搜索词时优先展示非系统、非 root 的常见应用（排除 WindowServer/launchd 等不可抓栈的系统守护）
                !p.protected && !p.path.starts_with("/usr/libexec/") && !p.path.starts_with("/usr/sbin/")
            } else {
                p.name.to_lowercase().contains(&q) || p.pid.to_string() == q || p.path.to_lowercase().contains(&q)
            }
        }).collect();
        candidates.sort_by(|a, b| b.cpu_percent.partial_cmp(&a.cpu_percent).unwrap_or(std::cmp::Ordering::Equal));

        // 第一排候选（6 个）
        ui.row().w_fill().gap(6).children(|ui| {
            for p in candidates.iter().take(6) {
                let lbl = format!("{} ({})", p.name.chars().take(14).collect::<String>(), p.pid);
                let is_sel = app.thread_target_pid == Some(p.pid);
                let txt = if is_sel { format!("✓ {}", lbl) } else { lbl };
                if ui.button(txt).small().ghost().clicked() {
                    *do_pick = Some((p.pid, p.name.clone()));
                }
            }
        });
        if !q.is_empty() && candidates.len() > 6 {
            ui.row().w_fill().gap(6).children(|ui| {
                for p in candidates.iter().skip(6).take(6) {
                    let lbl = format!("{} ({})", p.name.chars().take(14).collect::<String>(), p.pid);
                    if ui.button(lbl).small().ghost().clicked() {
                        *do_pick = Some((p.pid, p.name.clone()));
                    }
                }
            });
        }
        if !q.is_empty() && candidates.is_empty() {
            ui.text("没有找到匹配的进程（也可以直接输入 PID 后按下方按钮添加）").text_sm().muted();
            if let Ok(direct_pid) = q.parse::<i32>() {
                if direct_pid > 1 && ui.button(format!("直接分析 PID {}", direct_pid)).small().primary().clicked() {
                    *do_pick = Some((direct_pid, format!("PID {}", direct_pid)));
                }
            }
        }
    });
}

fn draw_deadlock_report_card(app: &mut FxClearApp, ui: &mut Ui<'_>, diag: &DeadlockDiagnosis, copy_toast: &mut Option<String>) {
    let mut do_copy_mermaid = false;
    let mut do_copy_report = false;
    let mut pick_tid_focus: Option<u64> = None;

    ui.column().w_fill().bordered().rounded_lg().p(12).gap(8).children(|ui| {
        match diag.verdict {
            DeadlockVerdict::ConfirmedDeadlock => {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.badge("死锁警报").danger();
                        { let dc = ui.theme().danger; ui.text(diag.verdict.label()).font_bold().text_size(16).text_color(dc); }
                        ui.badge(format!("{} 个线程在死锁环中", diag.ring_tids.len())).warning();
                    });
                    ui.text(format!("比对窗口 {:.1}s · {} 轮采样", diag.window_secs, diag.sample_count_rounds)).text_sm().muted();
                });
            }
            DeadlockVerdict::SuspectedDeadlock => {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.badge("疑似死锁").warning();
                        { let dc = ui.theme().warning; ui.text(diag.verdict.label()).font_bold().text_size(15).text_color(dc); }
                    });
                    ui.text(format!("窗口 {:.1}s", diag.window_secs)).text_sm().muted();
                });
            }
            DeadlockVerdict::SingleLockBlock => {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.badge("锁阻塞提醒").warning();
                        ui.text(diag.verdict.label()).font_bold().text_size(15);
                    });
                    ui.text(format!("窗口 {:.1}s", diag.window_secs)).text_sm().muted();
                });
            }
            DeadlockVerdict::NoDeadlock => {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.badge("运行健康").success();
                        { let dc = ui.theme().success; ui.text("未发现死锁").font_bold().text_size(15).text_color(dc); }
                    });
                    ui.text(format!("窗口 {:.1}s · {} 轮采样比对", diag.window_secs, diag.sample_count_rounds)).text_sm().muted();
                });
            }
        }

        ui.text(&diag.summary_text).text_sm().font_medium().w_fill().line_clamp(3).tooltip(&diag.summary_text);

        // Java 官方死锁原文（若有）
        if !diag.java_deadlock_text.is_empty() {
            ui.column().w_fill().bg_muted().rounded_md().p(8).children(|ui| {
                ui.text(&diag.java_deadlock_text).text_sm().mono().w_fill().line_clamp(8);
            });
        }

        // 死锁环成员逐张展示：谁在哪个业务位置卡住 -> 等待下一个锁（清晰因果链）
        if diag.verdict != DeadlockVerdict::NoDeadlock {
            let ring_rows: Vec<_> = diag.rows.iter().filter(|r| r.in_deadlock_ring).collect();
            if !ring_rows.is_empty() {
                ui.text("锁等待环 / 停滞链（点击右侧「看栈」查看完整栈）").text_sm().font_semibold().muted();
                for (i, r) in ring_rows.iter().enumerate() {
                    let danger_c = ui.theme().danger;
                    ui.row().w_fill().bg_muted().rounded_md().px(10).py(6).gap(8).items_center().children(|ui| {
                        ui.badge(format!("环 #{}", i + 1)).danger();
                        ui.column().w_fill().gap(1).children(|ui| {
                            ui.text(format!("{}  ·  TID {}", r.name, r.tid)).font_bold().text_sm().w_fill().truncate();
                            ui.text(format!("卡在 {}  ·  {}", r.wait_class.label(), r.business_location)).text_sm().mono().text_color(danger_c).w_fill().truncate();
                        });
                        if ui.button("看栈").small().primary().clicked() {
                            pick_tid_focus = Some(r.tid);
                        }
                    });
                }
            }
            let collat: Vec<_> = diag.rows.iter().filter(|r| r.is_collateral_victim).collect();
            if !collat.is_empty() {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    ui.badge("连带阻塞").warning();
                    ui.text(format!("{} 个线程（如主线程 join）正在等死锁线程返回而被一起拖住，它们本身不是死锁发起者", collat.len())).text_sm().muted().w_fill().truncate();
                });
            }
        } else {
            // 健康时展示分类小统计条，让用户放心：原来那几十几十个睡眠线程是正常条件变量
            let mut counts: Vec<(ThreadWaitClass, usize)> = Vec::new();
            for r in &diag.rows {
                if let Some(e) = counts.iter_mut().find(|(k, _)| *k == r.wait_class) { e.1 += 1; }
                else { counts.push((r.wait_class, 1)); }
            }
            counts.sort_by(|a, b| b.1.cmp(&a.1));
            ui.row().w_fill().gap(6).children(|ui| {
                for (wc, n) in counts.iter().take(6) {
                    ui.badge(format!("{} × {}", wc.label(), n));
                }
            });
        }

        // 操作按钮（一键复制 Mermaid UML 死锁图 + 完整文本报告）
        ui.row().w_fill().justify_end().gap(8).items_center().children(|ui| {
            if ui.button("复制 Mermaid 死锁图").small().outline().tooltip("复制 UML 流程图代码，粘贴到支持 Mermaid 的文档/笔记里直接渲染").clicked() {
                do_copy_mermaid = true;
            }
            if ui.button("复制完整诊断报告").small().primary().clicked() {
                do_copy_report = true;
            }
        });
    });

    if let Some(tid) = pick_tid_focus {
        app.thread_selected_tid = Some(tid);
    }
    if do_copy_mermaid {
        let mm = build_deadlock_mermaid(diag);
        ui.copy_text(&mm);
        *copy_toast = Some("已复制 Mermaid 死锁流程图，直接粘贴到 Markdown 文档即可渲染".into());
    }
    if do_copy_report {
        let report = build_text_report(diag);
        ui.copy_text(&report);
        *copy_toast = Some("已复制完整线程死锁诊断报告（含调用栈），可直接发给同事或贴 Issue".into());
    }
}

pub fn build_text_report(diag: &DeadlockDiagnosis) -> String {
    let mut s = String::new();
    s.push_str(&format!("=== 澄净死锁侦探报告 (PID {}) ===\n", diag.pid));
    s.push_str(&format!("结论: {} | 窗口 {:.2}s | {} 轮采样\n", diag.verdict.label(), diag.window_secs, diag.sample_count_rounds));
    s.push_str(&format!("摘要: {}\n\n", diag.summary_text));
    if !diag.java_deadlock_text.is_empty() {
        s.push_str(&format!("Java 官方 jstack 死锁段:\n{}\n\n", diag.java_deadlock_text));
    }
    let interesting: Vec<_> = diag.rows.iter().filter(|r| r.in_deadlock_ring || r.is_collateral_victim || r.is_lock_stalled || r.wait_class.is_lock_contention()).collect();
    let target_rows = if interesting.is_empty() { diag.rows.iter().take(12).collect::<Vec<_>>() } else { interesting };
    for r in target_rows {
        let tag = if r.in_deadlock_ring { "【死锁环成员】" } else if r.is_collateral_victim { "【连带阻塞】" } else { "" };
        s.push_str(&format!("{} {} (TID {}) [{}] 业务位置: {}\n", tag, r.name, r.tid, r.wait_class.label(), r.business_location));
        for f in r.frames.iter().rev() {
            if f.source_loc.is_empty() {
                s.push_str(&format!("    at {} ({}, {})\n", f.symbol, f.binary, f.addr));
            } else {
                s.push_str(&format!("    at {} ({})\n", f.symbol, f.source_loc));
            }
        }
        s.push('\n');
    }
    s
}

