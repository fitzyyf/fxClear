use cpui::Ui;
use fxcore::models::{format_bytes, AgentCacheItem, AgentCacheKind, RemovalMode, RiskLevel};

use crate::state::FxClearApp;
use crate::views::common::{mode_from_index, shorten_home};
use crate::views::shell::{bay_container, foundation_beam, load_strip, top_beam};
use crate::worker::{ExecKind, PendingExec};

pub fn render_agents_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.agent_started {
        app.agent_started = true;
        app.start_agent_load();
    }

    // ===== 1. 顶梁 =====
    let mut do_rescan = false;
    top_beam(ui, "", "Coding Agent 缓存", "", |ui| {
        if ui.button("重新扫描").small().outline().disabled(app.agent_loading || app.exec_running).clicked() {
            do_rescan = true;
        }
    });
    if do_rescan {
        app.start_agent_load();
    }

    // ===== 2. 荷载横梁 =====
    let total_size: u64 = app.agent_items.iter().map(|i| i.size_bytes).sum();
    let sel_items: Vec<AgentCacheItem> = app.agent_items.iter().filter(|i| app.agent_checked.contains(&i.id)).cloned().collect();
    let sel_size: u64 = sel_items.iter().map(|i| i.size_bytes).sum();
    let pure_size: u64 = app.agent_items.iter().filter(|i| i.kind == AgentCacheKind::PureCache || i.kind == AgentCacheKind::Log).map(|i| i.size_bytes).sum();
    let active_agents: std::collections::HashSet<&str> = app.agent_items.iter().map(|i| i.agent_name.as_str()).collect();

    load_strip(ui, &[
        ("本机检测到的 Agent", format!("{} 个生态", active_agents.len())),
        ("可管理数据合计", if app.agent_loading { "统计中…".into() } else { format_bytes(total_size) }),
        ("纯缓存与日志（安全）", if app.agent_loading { "…".into() } else { format_bytes(pure_size) }),
        ("当前已勾选大小", format_bytes(sel_size)),
    ]);

    // ===== 3. 柱网工作区 =====
    let mut retention_pick: Option<u32> = None;
    let mut quick_pick_safe = false;
    let mut clear_all = false;

    bay_container(ui, |ui| {
        // 参数横梁：会话保留天数 + 快捷勾选
        ui.row().w_fill().justify_between().items_center().gap(12).children(|ui| {
            ui.row().gap(10).items_center().children(|ui| {
                ui.text("会话历史保留策略").text_sm().font_medium();
                let mut r_idx = match app.agent_retention_days {
                    7 => 0usize, 14 => 1, 90 => 3, _ => 2,
                };
                ui.tabs(&mut r_idx, &[(0usize, "仅清 7 天前"), (1, "14 天前"), (2, "30 天前"), (3, "90 天前")]);
                retention_pick = match r_idx {
                    0 => Some(7), 1 => Some(14), 2 => Some(30), _ => Some(90),
                };
                let _ = app.agent_retention_days; // 保留值稍后下方对齐
            });
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button("只勾纯缓存与日志").small().outline().clicked() { quick_pick_safe = true; }
                if ui.button("清空勾选").small().ghost().clicked() { clear_all = true; }
            });
        });
        // 修正 r_idx 只在大于/不等于当前值时才触发重算（注意上面 r_idx 用当前值映射初始化后不会变化，只有用户点击新 tab 才变）

        ui.text("密钥、Token、规则配置与插件目录受保护，不会列出。会话历史按保留天数筛选。").text_sm().muted().w_fill();

        if app.agent_loading {
            ui.row().gap(8).items_center().py(12).children(|ui| {
                ui.spinner();
                ui.text("正在扫描 AI Agent 目录并并发统计大小…").text_sm().muted();
            });
        }

        let agents_order = ["Claude Code", "Codex (OpenAI)", "OpenCode", "Gemini CLI", "Cursor", "Trae (字节 AI IDE)", "Qoder (阿里 AI IDE)", "Pi Coding Agent", "Oh My Pi (OMP)"];
        for ag in agents_order {
            let group: Vec<AgentCacheItem> = app.agent_items.iter().filter(|i| i.agent_name == ag).cloned().collect();
            if group.is_empty() {
                continue;
            }
            let gsize: u64 = group.iter().map(|i| i.size_bytes).sum();
            ui.column().w_fill().gap(6).children(|ui| {
                ui.row().w_fill().justify_between().items_center().pt(4).children(|ui| {
                    ui.text(ag).font_bold().text_size(15);
                    ui.text(format!("组内合计约 {}", format_bytes(gsize))).text_sm().muted();
                });
                ui.column().w_fill().children(|ui| {
                    for (idx, it) in group.iter().enumerate() {
                        let mut c = app.agent_checked.contains(&it.id);
                        let iid = it.id.clone();
                        let paths_preview = if !it.scan_extensions.is_empty() {
                            format!("将清理 {} 个符合天数的会话文件（仅 .jsonl）", it.paths.len())
                        } else {
                            let ps: Vec<String> = it.paths.iter().take(2).map(|p| shorten_home(p)).collect();
                            let more = if it.paths.len() > 2 { format!(" 等 {} 处", it.paths.len()) } else { String::new() };
                            format!("{}{}", ps.join(" · "), more)
                        };
                        let kind_tone = match it.kind {
                            AgentCacheKind::PureCache | AgentCacheKind::Log => 0,
                            AgentCacheKind::SessionHistory => 1,
                            AgentCacheKind::FileSnapshot => 2,
                        };
                        let detail = it.detail.clone();
                        let title = it.title.clone();
                        let risk = it.risk;
                        let kind_label = it.kind.label();

                        ui.row().w_fill().py(10).gap(12).items_center().children(|ui| {
                            ui.checkbox(&mut c, "");
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.row().w_fill().gap(8).items_center().children(|ui| {
                                    ui.text(&title).font_medium().w_fill().truncate();
                                    match kind_tone {
                                        0 => { ui.badge(kind_label).success(); }
                                        1 => { ui.badge(kind_label).primary(); }
                                        _ => { ui.badge(kind_label).warning(); }
                                    };
                                    if risk == RiskLevel::Safe {
                                        ui.text("默认推荐").text_sm().muted();
                                    }
                                });
                                ui.text(&detail).text_sm().muted().line_clamp(2).w_fill();
                                ui.text(&paths_preview).text_sm().muted().mono().w_fill().truncate();
                            });
                            ui.text(if it.size_known { format_bytes(it.size_bytes) } else if it.paths.is_empty() { "0 个文件".to_string() } else { "统计中…".to_string() }).text_sm().mono().w(88).text_align(cpui::Align::End);
                        });
                        // 行间 1px 细缝（像建筑构件明细表）
                        if idx + 1 < group.len() {
                            hairline(ui);
                        } else {
                            hairline(ui);
                        }
                        if c { app.agent_checked.insert(iid); } else { app.agent_checked.remove(&iid); }
                    }
                });
            });
        }

        if app.agent_items.is_empty() && !app.agent_loading {
            ui.text("未检测到常见 Coding Agent 目录（Claude Code / Codex 等未在此用户目录下安装）。").muted();
        }
    });

    // 应用按钮动作（在工作区闭包外统一更新状态）
    let target_ret = retention_pick.unwrap_or(app.agent_retention_days);
    // 只有当 tab 与当前值不一致且确由点击导致时更新（tabs 初始值总是映射当前值，不变则相等）
    if target_ret != app.agent_retention_days && target_ret != 0 {
        // 保留映射：上面的 r_idx 用 app.agent_retention_days 构造所以默认相等
        app.agent_retention_days = target_ret;
        app.start_agent_load();
    }
    if quick_pick_safe {
        app.agent_checked = app.agent_items.iter().filter(|i| matches!(i.kind, AgentCacheKind::PureCache | AgentCacheKind::Log)).map(|i| i.id.clone()).collect();
    }
    if clear_all {
        app.agent_checked.clear();
    }

    // ===== 4. 基础地梁 =====
    foundation_beam(ui, |ui| {
        ui.column().w_fill().gap(4).children(|ui| {
            ui.text(format!("已选 {} 项 · 合计约 {}", sel_items.len(), format_bytes(sel_size))).font_semibold();
            let m = mode_from_index(app.agent_mode_idx);
            let tip = match m {
                RemovalMode::Vault => "默认保险箱暂存：删除的会话记录与快照记账进保险箱，可在「清理记录」一键放回原处".to_string(),
                RemovalMode::Trash => "移到系统废纸篓（会话文件多但体积小，通常都能正常入篓）".into(),
                RemovalMode::Permanent => "直接永久删除，不进保险箱不可恢复！".into(),
            };
            ui.text(tip).text_sm().muted();
        });

        let mut mv = app.agent_mode_idx;
        ui.tabs(&mut mv, &[(0usize, "保险箱暂存"), (1, "废纸篓"), (2, "彻底删除")]);
        if mv != app.agent_mode_idx {
            app.agent_mode_idx = mv;
        }

        if ui.button("清理选中的 Agent 数据").primary().disabled(sel_items.is_empty() || app.exec_running || app.agent_loading).clicked() {
            let mode = mode_from_index(app.agent_mode_idx);
            let mut planned = Vec::new();
            for it in &sel_items {
                planned.extend(fxcore::agent_cleaner::agent_item_to_planned(it));
            }
            let n_files = planned.len();
            app.pending_exec = Some(PendingExec {
                kind: ExecKind::CleanAgents,
                history_title: format!("AI Agent 缓存清理（{} 个文件项）", sel_items.len()),
                dialog_title: format!("确认清理选中的 {} 类 Agent 数据（共 {} 个文件路径）？", sel_items.len(), n_files),
                mode,
                items: planned,
                terminate_app: None,
                target: None,
                admin_count: 0,
                has_command: false,
                est_bytes: sel_size,
                extra_warning: None,
            });
            app.open_confirm_now = true;
        }
    });
}

fn hairline(ui: &mut Ui<'_>) {
    let c = ui.theme().border;
    ui.row().w_fill().h(1).bg(c).children(|_| {});
}
