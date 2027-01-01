//! 网络与路由诊断面板（整合进现有「端口与网络」页，不新增 Tab）。
//!
//! 低文字密度原则：默认只给「状态灯 + 5 个大数字指标胶囊 + 路由器标签条」，
//! 长解释与证据一律默认收起，点击「查看依据」才就地展开。

use cpui::{Color, Ui};

use crate::state::{FxClearApp, NetFixPending};
use crate::views::kit;

fn short_verdict(code: &str) -> &'static str {
    match code {
        "proxy_dead" => "代理假死",
        "dns_fail" => "DNS 故障",
        "dhcp_self_assigned" => "IP 获取异常",
        "no_route" => "未连网络",
        "gateway_down" => "网关不通",
        "wan_down" => "宽带断网",
        "https_issue" => "网页异常",
        _ => "网络正常",
    }
}

fn status_color(code: &str, theme: &cpui::Theme) -> Color {
    match code {
        "healthy" => theme.success,
        "proxy_dead" | "dns_fail" | "dhcp_self_assigned" => theme.warning,
        "gateway_down" | "wan_down" | "no_route" => theme.danger,
        _ => theme.accent,
    }
}

fn metric_pill(ui: &mut Ui<'_>, label: &str, value: String, ok: bool) {
    let raw_c = if ok { ui.theme().success } else { ui.theme().warning };
    let dot_c = crate::theme::status_text_on_panels(raw_c, ui.theme());
    ui.row().px(10).py(5).gap(6).items_center().bg_muted().rounded(8).children(|ui| {
        ui.text("●").text_size(10).text_color(dot_c);
        ui.text(label).text_size(12).muted();
        ui.text(value).text_size(13).font_medium();
    });
}

pub fn draw_network_diag_panel(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.net_snapshots_loaded {
        app.net_snapshots_loaded = true;
        #[cfg(not(test))]
        {
            app.net_snapshots = fxcore::net_diag::list_snapshot_records(&fxcore::net_diag::default_snapshot_root());
        }
    }

    kit::panel(ui, |ui| {
        ui.column().w_fill().gap(10).px(14).py(12).children(|ui| {
            let rep_opt = app.net_diag.clone();

            // ===== 第一行：标题 + 结论胶囊 + 动作按钮 =====
            ui.row().w_fill().items_center().justify_between().gap(8).children(|ui| {
                ui.row().gap(10).items_center().children(|ui| {
                    ui.text("网络与路由诊断").font_medium().text_size(14);
                    if app.net_diag_loading {
                        ui.spinner();
                    } else if let Some(rep) = &rep_opt {
                        let c = status_color(&rep.diagnosis.code, &ui.theme());
                        let tc = crate::theme::status_text_on_panels(c, ui.theme());
                        ui.text(short_verdict(&rep.diagnosis.code)).text_size(14).font_medium().text_color(tc).tooltip(&rep.diagnosis.title);
                    } else {
                        ui.text("未检测").text_size(12).muted();
                    }
                });

                ui.row().gap(6).items_center().children(|ui| {
                    if app.net_fix_running {
                        ui.spinner();
                    } else if let Some(rep) = &rep_opt {
                        if let Some(action) = rep.diagnosis.action {
                            if ui.button("执行网络修复方案").small().primary().clicked() {
                                app.net_fix_confirm = Some(NetFixPending::Action(action));
                            }
                        }
                        if !app.net_snapshots.is_empty() && ui.button("还原网络设置快照").small().outline().clicked() {
                            app.net_fix_confirm = Some(NetFixPending::RestoreLatest);
                        }
                    }
                    if rep_opt.is_some() {
                        let open = app.net_diag_detail_open;
                        if ui.button(if open { "隐藏依据" } else { "查看依据" }).small().ghost().clicked() {
                            app.net_diag_detail_open = !open;
                        }
                    }
                    if ui.button("开始网络与路由检测").small().primary().disabled(app.net_diag_loading || app.net_fix_running).clicked() {
                        app.start_network_diag();
                    }
                });
            });

            if let Some(rep) = rep_opt.clone() {
                // ===== 第二行：5 个数字指标胶囊（图形化状态灯 + 数字，零长句） =====
                ui.row().w_fill().gap(8).children(|ui| {
                    let gw_ok = rep.diagnosis.evidence.iter().any(|e| e.contains("网关段：可达"));
                    let gw_ms = find_ms_after_label(&rep.diagnosis.evidence, "网关段");
                    let gw_v = if gw_ok && gw_ms > 0 { format!("{gw_ms} ms") } else if gw_ok { "可达".into() } else { "丢包".into() };
                    metric_pill(ui, "网关", gw_v, gw_ok);

                    let pub_ok = rep.diagnosis.evidence.iter().any(|e| e.contains("公网 IP 直连段：可达"));
                    metric_pill(ui, "公网", if pub_ok { "通".into() } else { "断".into() }, pub_ok);

                    let dns_ok = rep.diagnosis.evidence.iter().any(|e| e.contains("DNS 解析段：正常"));
                    let dns_ms = find_ms_after_label(&rep.diagnosis.evidence, "DNS 解析段");
                    metric_pill(ui, "DNS", if dns_ok && dns_ms > 0 { format!("{dns_ms} ms") } else if dns_ok { "正常".into() } else { "失败".into() }, dns_ok);

                    let http_ok = rep.diagnosis.evidence.iter().any(|e| e.contains("HTTPS 访问段：正常"));
                    let http_ms = find_ms_after_label(&rep.diagnosis.evidence, "HTTPS 访问段");
                    metric_pill(ui, "网页", if http_ok && http_ms > 0 { format!("{http_ms} ms") } else if http_ok { "正常".into() } else { "慢/断".into() }, http_ok);

                    let proxy_dead = rep.diagnosis.code == "proxy_dead";
                    metric_pill(ui, "代理", if proxy_dead { "假死".into() } else if rep.diagnosis.evidence.iter().any(|e| e.contains("代理状态：已开启")) { "开启".into() } else { "直连".into() }, !proxy_dead);
                });

                // 公网暴露动作（仅真有暴露时才出现 1 个标签 + 定位按钮）
                if !rep.exposed_local_matches.is_empty() {
                    let tc = crate::theme::status_text_on_panels(ui.theme().danger, ui.theme());
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(format!("{} 个端口暴露公网", rep.exposed_local_matches.len())).text_size(12).font_medium().text_color(tc);
                        for m in rep.exposed_local_matches.iter().take(4) {
                            if ui.button(format!("定位 :{}", m.external_port)).small().outline().clicked() {
                                app.port.search = m.external_port.to_string();
                                app.port.star_collapsed = true;
                            }
                        }
                    });
                }

                // ===== 按需展开的依据详情（默认完全隐藏） =====
                if app.net_diag_detail_open {
                    ui.column().w_fill().gap(6).px(4).pt(4).children(|ui| {
                        ui.text(&rep.diagnosis.title).text_size(13).font_medium().w_fill();
                        ui.text(&rep.diagnosis.detail).text_size(13).line_height(20).w_fill();
                        for chunk in rep.diagnosis.evidence.chunks(2) {
                            ui.text(chunk.join("      ·      ")).text_size(12).line_height(18).muted().w_fill();
                        }
                        for h in &rep.diagnosis.hints {
                            ui.text(h).text_size(13).line_height(20).w_fill();
                        }
                        if let Some(rp) = &rep.router_profile {
                            ui.text(&rp.topology_detail).text_size(13).line_height(20).w_fill();
                            ui.text(&rp.topology_advice).text_size(13).line_height(20).w_fill();
                            ui.text(&rp.upnp_summary).text_size(12).line_height(18).muted().w_fill();
                        }
                    });
                }
            }
        });
    });

    // 原生确认弹窗
    if app.net_fix_confirm.is_some() && !ui.is_dialog_open("fxclear_net_fix_confirm") {
        ui.open_dialog("fxclear_net_fix_confirm");
    }
    if let Some(pending) = app.net_fix_confirm.clone() {
        let (title, desc) = match &pending {
            NetFixPending::Action(action) => {
                let t: (&str, &str) = match action {
                    fxcore::net_diag::NetworkActionKind::DisableDeadProxy => (
                        "关闭失效的系统代理？",
                        "将关闭当前网络服务下已开启但无进程监听的 HTTP / HTTPS / SOCKS / PAC 系统代理。修改前自动保存原设置快照，改完可一键还原。执行时系统最多弹出 1 次管理员密码框。",
                    ),
                    fxcore::net_diag::NetworkActionKind::DhcpRenew => (
                        "重新向路由器申请 IP（DHCP 续租）？",
                        "将在当前网卡重新获取 DHCP 地址（网络会瞬断几秒）。执行时系统最多弹出 1 次管理员密码框。",
                    ),
                    fxcore::net_diag::NetworkActionKind::SwitchPublicDns => (
                        "切换到公共 DNS（223.5.5.5 / 119.29.29.29）？",
                        "修改前自动备份原 DNS 快照，改完可随时还原。执行时系统最多弹出 1 次管理员密码框。",
                    ),
                };
                (t.0.to_string(), t.1.to_string())
            }
            NetFixPending::RestoreLatest => {
                let summary = app.net_snapshots.first().map(|s| s.summary.as_str()).unwrap_or("上次网络修改").to_string();
                ("还原最近一次网络设置快照？".to_string(), format!("恢复到「{summary}」之前保存的原设置，不影响其他未改过的项。执行时系统最多弹出 1 次管理员密码框。"))
            }
        };
        if ui.alert_dialog("fxclear_net_fix_confirm", &title)
            .description(&desc)
            .cancel("取消")
            .confirm("确认修改网络参数")
            .confirmed()
        {
            app.exec_net_fix_pending(pending);
        }
        if ui.dialog_dismissed("fxclear_net_fix_confirm") {
            app.net_fix_confirm = None;
        }
    }
}

fn find_ms_after_label(evidence: &[String], label: &str) -> u64 {
    for e in evidence {
        if e.starts_with(label) {
            if let Some(idx) = e.find("耗时 ") {
                let tail = &e[idx + "耗时 ".len()..];
                let num: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(v) = num.parse::<u64>() { return v; }
            }
            if let Some(idx) = e.find("平均延迟 ") {
                let tail = &e[idx + "平均延迟 ".len()..];
                let num: String = tail.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
                if let Ok(v) = num.parse::<f64>() { return v.round() as u64; }
            }
        }
    }
    0
}
