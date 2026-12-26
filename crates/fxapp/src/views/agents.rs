use cpui::{Color, IconName, Ui};
use fxcore::models::{format_bytes, AgentCacheItem, AgentCacheKind};

use crate::state::FxClearApp;
use crate::views::kit::{self, RowSpec};
use crate::views::common::mode_from_index;
use crate::views::shell::{foundation_beam, top_beam};
use crate::worker::{ExecKind, PendingExec};

fn kind_icon(k: AgentCacheKind) -> IconName {
    match k {
        AgentCacheKind::PureCache => IconName::Zap,
        AgentCacheKind::Log => IconName::FileText,
        AgentCacheKind::SessionHistory => IconName::History,
        AgentCacheKind::FileSnapshot => IconName::Archive,
    }
}

fn kind_color(k: AgentCacheKind, surface: Color) -> Color {
    let hex = match k {
        AgentCacheKind::PureCache => 0x2FBF8F,
        AgentCacheKind::Log => 0x4E9AF5,
        AgentCacheKind::SessionHistory => 0xE09138,
        AgentCacheKind::FileSnapshot => 0xEC6A5E,
    };
    kit::hue_on(hex, surface)
}

pub fn render_agents_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.agent_started {
        app.agent_started = true;
        app.start_agent_load();
    }

    let mut do_rescan = false;
    top_beam(ui, "", "助手缓存", "密钥与 Token 永不清理；纯缓存默认勾选，会话历史按需选择", |ui| {
        if app.agent_loading {
            ui.spinner();
        }
        if ui.button("重新扫描").small().outline().icon(IconName::Refresh).disabled(app.agent_loading || app.exec_running).clicked() {
            do_rescan = true;
        }
    });
    if do_rescan {
        app.start_agent_load();
    }

    let sel_items: Vec<AgentCacheItem> = app.agent_items.iter().filter(|i| app.agent_checked.contains(&i.id)).cloned().collect();
    let sel_size: u64 = sel_items.iter().map(|i| i.size_bytes).sum();
    let pure_size: u64 = app.agent_items.iter().filter(|i| matches!(i.kind, AgentCacheKind::PureCache | AgentCacheKind::Log)).map(|i| i.size_bytes).sum();
    let active_agents: std::collections::HashSet<&str> = app.agent_items.iter().map(|i| i.agent_name.as_str()).collect();

    // 顶部图形：4 类数据空间占比堆叠条 + 无框统计轨
    let k_pure: u64 = app.agent_items.iter().filter(|i| i.kind == AgentCacheKind::PureCache).map(|i| i.size_bytes).sum();
    let k_log: u64 = app.agent_items.iter().filter(|i| i.kind == AgentCacheKind::Log).map(|i| i.size_bytes).sum();
    let k_sess: u64 = app.agent_items.iter().filter(|i| i.kind == AgentCacheKind::SessionHistory).map(|i| i.size_bytes).sum();
    let k_snap: u64 = app.agent_items.iter().filter(|i| i.kind == AgentCacheKind::FileSnapshot).map(|i| i.size_bytes).sum();
    let surface = ui.theme().surface;

    ui.column().w_fill().px(24).pt(2).pb(2).gap(6).children(|ui| {
        kit::stacked_bar(ui, &[
            (k_pure, kit::hue_on(0x2FBF8F, surface)),
            (k_log, kit::hue_on(0x4E9AF5, surface)),
            (k_sess, kit::hue_on(0xE09138, surface)),
            (k_snap, kit::hue_on(0xEC6A5E, surface)),
        ], 8.0);
    });

    kit::stat_rail(ui, &[
        ("Agent 生态", format!("{}", active_agents.len()), IconName::Layers),
        ("纯缓存与日志", format_bytes(pure_size), IconName::Zap),
        ("当前已勾选", format_bytes(sel_size), IconName::Check),
    ]);

    let mut retention_pick: Option<u32> = None;
    let mut quick_pick_safe = false;
    let mut clear_all = false;

    // 参数工具行：保留天数 + 快捷勾选（无卡片框）
    ui.row().w_fill().px(24).pt(2).pb(4).justify_between().items_center().gap(12).children(|ui| {
        ui.row().gap(10).items_center().children(|ui| {
            let mc = ui.theme().muted_foreground;
            ui.text("会话保留").text_size(13).text_color(mc);
            let mut r_idx = match app.agent_retention_days {
                7 => 0usize, 14 => 1, 90 => 3, _ => 2,
            };
            ui.tabs(&mut r_idx, &[(0usize, "7 天前"), (1, "14 天前"), (2, "30 天前"), (3, "90 天前")]);
            retention_pick = match r_idx { 0 => Some(7), 1 => Some(14), 2 => Some(30), _ => Some(90) };
        });
        ui.row().gap(6).items_center().children(|ui| {
            if ui.button("只勾纯缓存与日志").small().outline().clicked() { quick_pick_safe = true; }
            if ui.button("清空勾选").small().ghost().clicked() { clear_all = true; }
        });
    });
    // 修正：只有用户真正改变 tabs 选中值才触发重扫（上面 r_idx 初始化自当前值，未变则相等，这里提前保存 orig 判断）
    // （在下方按原映射还原默认处理，使用 before_ret）

    ui.scroll().w_fill().h_fill().children(|ui| {
        ui.column().w_fill().px(20).pt(4).pb(16).gap(4).children(|ui| {
            if app.agent_loading {
                ui.row().gap(8).items_center().py(10).children(|ui| {
                    ui.spinner();
                    let mc = ui.theme().muted_foreground;
                    ui.text("正在统计 Agent 缓存体积…").text_size(13).text_color(mc);
                });
            }
            if app.agent_items.is_empty() && !app.agent_loading {
                ui.text("未检测到 Coding Agent 缓存目录").text_size(14).mt(16);
            }

            let agents_order = ["Claude Code", "Codex (OpenAI)", "OpenCode", "Gemini CLI", "Cursor", "Trae (字节 AI IDE)", "Qoder (阿里 AI IDE)", "Pi Coding Agent", "Oh My Pi (OMP)"];
            for ag in agents_order {
                let group: Vec<AgentCacheItem> = app.agent_items.iter().filter(|i| i.agent_name == ag).cloned().collect();
                if group.is_empty() { continue; }
                let gsize: u64 = group.iter().map(|i| i.size_bytes).sum();
                kit::section_title(ui, &format!("{ag}  ·  {}", format_bytes(gsize)));

                for it in group {
                    let iid = it.id.clone();
                    let mut c = app.agent_checked.contains(&iid);
                    let key = format!("ag:{}", it.id);
                    let surface = ui.theme().surface;
                    let kc = kind_color(it.kind, surface);
                    let tone = match it.kind {
                        AgentCacheKind::PureCache => 0,
                        AgentCacheKind::Log => 1,
                        AgentCacheKind::SessionHistory => 2,
                        AgentCacheKind::FileSnapshot => 3,
                    };
                    let detail_text = if it.scan_extensions.is_empty() {
                        format!("{}（共 {} 个目录/文件项）", it.detail, it.paths.len())
                    } else {
                        format!("{} · 仅清理保留天数之外的 .jsonl 会话文件（涉及 {} 处）", it.detail, it.paths.len())
                    };
                    let first_path = it.paths.first().map(|s| s.as_str());
                    let spec = RowSpec::new(kind_icon(it.kind), kc, &it.title)
                        .badge(it.kind.label(), tone)
                        .size(if it.size_known { format_bytes(it.size_bytes) } else { "统计中".to_string() })
                        .detail(&detail_text, first_path);

                    kit::info_row(ui, &key, &mut app.expanded_rows, &mut c, true, &spec);
                    if c { app.agent_checked.insert(iid); } else { app.agent_checked.remove(&iid); }
                }
            }
        });
    });

    let target_ret = retention_pick.unwrap_or(app.agent_retention_days);
    if target_ret != app.agent_retention_days && target_ret != 0 {
        app.agent_retention_days = target_ret;
        app.start_agent_load();
    }
    if quick_pick_safe {
        app.agent_checked = app.agent_items.iter().filter(|i| matches!(i.kind, AgentCacheKind::PureCache | AgentCacheKind::Log)).map(|i| i.id.clone()).collect();
    }
    if clear_all {
        app.agent_checked.clear();
    }

    foundation_beam(ui, |ui| {
        ui.text(format!("已选 {} 项 · {}", sel_items.len(), format_bytes(sel_size))).text_size(14).font_medium().w_fill();
        let mut mv = app.agent_mode_idx;
        ui.tabs(&mut mv, &[(0usize, "保险箱暂存"), (1, "移废纸篓"), (2, "彻底删除")]);
        app.agent_mode_idx = mv;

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
