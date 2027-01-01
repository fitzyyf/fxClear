//! 路由器分析与配置面板（嵌在现有「端口与网络」页内，不新增 Tab）。
//! 低文字密度：默认只给「型号 + 拓扑标签 + 状态胶囊 + 配置按钮」，详情与凭据表单按需展开。

use cpui::Ui;

use crate::state::{FxClearApp, RouterPendingAction};
use crate::views::kit;

/// tone: 0=绿（正常） 1=灰（中性） 2=琥珀（注意）
fn rpill(ui: &mut Ui<'_>, label: &str, value: String, tone: u8) {
    let raw = match tone {
        0 => ui.theme().success,
        2 => ui.theme().warning,
        _ => ui.theme().muted_foreground,
    };
    let dc = crate::theme::status_text_on_panels(raw, ui.theme());
    ui.row().px(9).py(5).gap(6).items_center().bg_muted().rounded(8).children(|ui| {
        ui.text("●").text_size(9).text_color(dc);
        ui.text(label).text_size(11).muted();
        ui.text(value).text_size(12).font_medium();
    });
}

fn short_vendor(v: &str) -> &str {
    if v.contains("华为") { "华为" }
    else if v.contains("小米") { "小米" }
    else if v.contains("TP-Link") { "TP-Link" }
    else { v }
}

fn short_topology(label: &str) -> &str {
    if label.contains("CGNAT") { "CGNAT 大内网" }
    else if label.contains("双重 NAT") { "双重 NAT" }
    else if label.contains("公网直连") { "公网直连" }
    else { label }
}

pub fn draw_router_panel(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.router_auto_started {
        app.router_auto_started = true;
        #[cfg(not(test))]
        app.start_router_info();
    }
    if !app.router_tune_auto_started {
        app.router_tune_auto_started = true;
        #[cfg(not(test))]
        app.start_router_tune();
    }

    kit::panel(ui, |ui| {
        ui.column().w_fill().gap(8).px(14).py(11).children(|ui| {
            let info = app.router_session_info.clone().or_else(|| app.router_info.clone());

            // ===== 第一行：标题 + 型号 + 拓扑标签 + 右侧按钮 =====
            ui.row().w_fill().items_center().gap(10).children(|ui| {
                ui.text("路由器分析").font_medium().text_size(14);
                if let Some(r) = &info {
                    ui.text(format!("{} {}", short_vendor(&r.vendor), r.model)).text_size(13).font_medium();
                    if !r.topology_label.is_empty() {
                        let tc = crate::theme::status_text_on_panels(ui.theme().warning, ui.theme());
                        ui.text(short_topology(&r.topology_label)).text_size(12).font_medium().text_color(tc).tooltip(&r.topology_advice);
                    }
                    if r.upnp_available {
                        ui.text("UPnP 已开").text_size(11).muted();
                    } else {
                        ui.text("UPnP 未开").text_size(11).muted();
                    }
                    if r.huawei_login_supported && app.router_session.is_none() {
                        ui.badge("可登录分析");
                    } else if app.router_session.is_some() {
                        ui.badge("管理员会话中").success();
                    }
                } else if app.router_info_loading {
                    ui.spinner();
                    ui.text("正在分析路由器…").text_size(12).muted();
                } else {
                    ui.text("未读取").text_size(12).muted();
                }

                ui.spacer();
                let btn_lbl = if info.is_some() { "重新分析" } else { "分析路由器" };
                if ui.button(btn_lbl).small().outline().disabled(app.router_info_loading || app.router_action_running || app.router_session_loading).clicked() {
                    app.start_router_info();
                }
                if let Some(r) = &info {
                    if ui.button("打开路由后台").small().ghost().tooltip("在浏览器打开路由器官方管理页，可改 Wi-Fi 密码/ DHCP 等全部设置").clicked() {
                        let url = format!("http://{}", r.gateway);
                        std::thread::spawn(move || { let _ = fxcore::fsutil::run_process("/usr/bin/open", &[&url], 5); });
                    }
                }
            });

            if let Some(r) = &info {
                // ===== 第二行：状态/参数胶囊（紧凑自然宽靠左，零大空白） =====
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    if let Some(ws) = &r.wan_status {
                        let ok = ws == "已连接";
                        rpill(ui, "WAN", ws.clone(), if ok { 0 } else { 2 });
                    }
                    if let Some(wip) = &r.wan_ip {
                        rpill(ui, "WAN IP", wip.clone(), 1);
                    }
                    if let Some(ut) = &r.wan_uptime_text {
                        rpill(ui, "在线", ut.clone(), 1);
                    }
                    if let Some(ver) = &r.version_text {
                        rpill(ui, "版本", ver.clone(), 1);
                    }
                    for w in r.wifi.iter().take(2) {
                        let v = if w.channel.is_empty() { w.ssid.clone() } else { format!("{} · {}", w.ssid, w.channel) };
                        rpill(ui, &w.band, v, if w.enabled { 0 } else { 1 });
                    }
                    if r.can_portmap_upnp {
                        rpill(ui, "映射", format!("{} 条", r.mappings.len()), if r.mappings.is_empty() { 1 } else { 2 });
                    }
                });

                // ===== 配置最优体检行（低文字密度胶囊 + 一键调优小按钮） =====
                draw_router_tune_row(app, ui);

                // ===== UPnP 端口映射删除闭环（只列前 6 条，标签极短） =====
                if r.can_portmap_upnp && !r.mappings.is_empty() {
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.text("公网映射:").text_size(11).muted();
                        for m in r.mappings.iter().take(6) {
                            if ui.button(format!("删映射 :{}", m.ext_port)).small().outline().tooltip(&format!("{} → {}:{}，点击删除并回读确认", m.description, m.internal_ip, m.internal_port)).clicked() {
                                app.router_confirm = Some(RouterPendingAction::DeleteMap { port: m.ext_port, proto: m.protocol.clone() });
                            }
                        }
                    });
                }

                // ===== 第三行：配置动作按钮（全部走确认框 → 后台执行 → 回读/恢复核验） =====
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    if app.router_action_running || app.router_session_loading {
                        ui.spinner();
                        ui.text(if app.router_session_loading { "正在登录路由器…" } else { "正在执行配置并核验…" }).text_size(12).muted();
                    } else {
                        if r.can_portmap_upnp {
                            if ui.button("添加端口映射").small().primary().clicked() {
                                app.router_show_add_map = !app.router_show_add_map;
                            }
                            if r.can_reboot_upnp && ui.button("重启路由器").small().outline().clicked() {
                                app.router_confirm = Some(RouterPendingAction::RebootUpnp);
                            }
                        } else if !r.upnp_available {
                            if app.router_session.is_some() {
                                if ui.button("重启光猫").small().outline().clicked() {
                                    app.router_confirm = Some(RouterPendingAction::RebootHuawei);
                                }
                                if ui.button("清除会话").small().ghost().tooltip("清除内存中的管理员会话与密码痕迹").clicked() {
                                    app.clear_router_session();
                                }
                            } else {
                                if ui.button("登录路由器").small().primary().tooltip("输入光猫背面标签上的管理员账号密码，读取真实拨号/固件/Wi-Fi 参数并解锁重启配置").clicked() {
                                    app.router_show_login = !app.router_show_login;
                                }

                            }
                        }
                    }
                });

                // ===== 展开：添加端口映射表单 =====
                if app.router_show_add_map && r.can_portmap_upnp {
                    ui.row().w_fill().gap(8).items_center().bg_muted().rounded(8).px(10).py(7).children(|ui| {
                        ui.text("外部端口").text_size(12).muted();
                        ui.text_input(&mut app.router_map_ext).placeholder("如 8080").w(90);
                        ui.text("内网端口").text_size(12).muted();
                        ui.text_input(&mut app.router_map_int).placeholder("默认同外部").w(120);
                        let is_tcp = app.router_map_proto_tcp;
                        let tcp_clicked = if is_tcp { ui.button("TCP").small().primary().clicked() } else { ui.button("TCP").small().outline().clicked() };
                        if tcp_clicked { app.router_map_proto_tcp = true; }
                        let udp_clicked = if !is_tcp { ui.button("UDP").small().primary().clicked() } else { ui.button("UDP").small().outline().clicked() };
                        if udp_clicked { app.router_map_proto_tcp = false; }
                        if ui.button("下发映射").small().primary().clicked() {
                            let ext = app.router_map_ext.trim().parse::<u16>().unwrap_or(0);
                            let int_p = app.router_map_int.trim().parse::<u16>().unwrap_or(ext);
                            let proto = if app.router_map_proto_tcp { "TCP" } else { "UDP" };
                            app.exec_router_add_mapping(ext, int_p, proto);
                        }
                        if ui.button("隐藏端口表单").small().ghost().clicked() {
                            app.router_show_add_map = false;
                        }
                    });
                }

                // ===== 展开：管理员密码登录表单（密码框遮罩、内存即用即清、绝不自动重试） =====
                if app.router_show_login && !r.upnp_available && app.router_session.is_none() {
                    ui.row().w_fill().gap(8).items_center().bg_muted().rounded(8).px(10).py(7).children(|ui| {
                        ui.text_input(&mut app.router_user).placeholder("管理员账号").w(160);
                        ui.text_input(&mut app.router_pass).password().placeholder("管理员密码（不落盘）").w(200);
                        if ui.button("登录分析").small().primary().clicked() {
                            app.exec_router_login();
                        }
                        ui.text("密码错会停，不自动重试").text_size(11).muted().tooltip("光猫通常连续输错 3 次会临时锁定，故本工具每次只尝试一次并立即停止");
                    });
                }
            }
        });
    });

    // 原生确认弹窗（每次只讲一件事，说明后果）
    if app.router_confirm.is_some() && !ui.is_dialog_open("fxclear_router_cfg_confirm") {
        ui.open_dialog("fxclear_router_cfg_confirm");
    }
    if let Some(act) = app.router_confirm.clone() {
        let (title, desc): (String, String) = match &act {
            RouterPendingAction::DeleteMap { port, proto } => (
                format!("删除公网映射 :{port}（{proto}）？"),
                "将通过路由器 UPnP 接口删除这条公网端口转发，并立即回读确认已不存在。对应外部设备将无法再从公网直接连入该端口。".into(),
            ),
            RouterPendingAction::RebootUpnp => (
                "重启这台路由器？".into(),
                "会向路由器下发重启指令，随后自动轮询网关直到恢复上线并报告真实恢复耗时。重启期间网络会短暂中断（约 1 分钟左右）。".into(),
            ),
            RouterPendingAction::RebootHuawei => {
                let m = app.router_session_info.as_ref().or(app.router_info.as_ref()).map(|r| r.model.clone()).unwrap_or_else(|| "华为光猫".into());
                (format!("重启这台光猫（{m}）？"), "将通过已登录的管理员会话提交光猫重启表单，随后自动轮询网关直到恢复上线并报告真实恢复耗时。重启期间全屋上网与 IPTV 会中断约 1~2 分钟，不会修改拨号与 Wi-Fi 配置。".into())
            },
        };
        if ui.alert_dialog("fxclear_router_cfg_confirm", &title)
            .description(&desc)
            .cancel("取消")
            .confirm("确认下发配置")
            .danger()
            .confirmed()
        {
            app.exec_router_confirmed_action(act);
            app.router_confirm = None;
        }
        if ui.dialog_dismissed("fxclear_router_cfg_confirm") {
            app.router_confirm = None;
        }
    }

    // 调优确认弹窗（网络配置修改一律先确认，说明后果）
    if app.tune_confirm.is_some() && !ui.is_dialog_open("fxclear_tune_action_confirm") {
        ui.open_dialog("fxclear_tune_action_confirm");
    }
    if let Some(act) = app.tune_confirm.clone() {
        use fxcore::router_tune::TuneAction as TA;
        let (title, desc): (String, String) = match act {
            TA::RenegotiateNic => (
                "重协商有线网口速率？".into(),
                "会把网卡 MTU 和链路速率恢复为自动协商并触发重连。有线网络会瞬断约 3~5 秒，随后自动回读协商速率核验是否恢复到千兆。".into(),
            ),
            TA::ApplyOptimalMtu => {
                let target_m = app.router_tune.as_ref().map(|t| t.path_mtu).unwrap_or(1492);
                let cur_m = app.router_tune.as_ref().map(|t| t.current_mtu).unwrap_or(1500);
                ("设置最优 MTU？".into(), format!("将本机网卡 MTU 从 {cur_m} 改为实测路径最优 {target_m}，执行后回读确认生效。原值会自动保存，可一键还原。"))
            }
            TA::RestoreMtu => {
                let orig = app.mtu_original.as_ref().map(|(_, m)| *m).unwrap_or(1500);
                ("还原 MTU 设置？".into(), format!("将本机网卡 MTU 恢复为修改前的 {orig} 并回读确认。"))
            }
            _ => ("执行配置调整？".into(), "执行后会回读核验结果。".into()),
        };
        if ui.alert_dialog("fxclear_tune_action_confirm", &title)
            .description(&desc)
            .cancel("取消")
            .confirm("执行调优")
            .confirmed()
        {
            app.exec_tune_action(act);
            app.tune_confirm = None;
        }
        if ui.dialog_dismissed("fxclear_tune_action_confirm") {
            app.tune_confirm = None;
        }
    }
}

fn draw_router_tune_row(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    use fxcore::router_tune::{TuneAction as TA, TuneStatus};
    ui.row().w_fill().gap(6).items_center().children(|ui| {
        ui.text("配置体检").text_size(12).muted();
        if app.router_tune_loading {
            ui.spinner();
            ui.text("体检中…").text_size(11).muted();
        } else if let Some(tr) = app.router_tune.clone() {
            for item in tr.items.iter().take(3) {
                let raw_c = match item.status {
                    TuneStatus::Good => ui.theme().success,
                    TuneStatus::Suggest => ui.theme().warning,
                    TuneStatus::Warn => ui.theme().danger,
                };
                let dc = crate::theme::status_text_on_panels(raw_c, ui.theme());
                ui.row().gap(5).items_center().bg_muted().rounded(8).px(8).py(4).children(|ui| {
                    ui.text("●").text_size(10).text_color(dc);
                    ui.text(&item.title).text_size(11).muted();
                    let pair = if item.status == TuneStatus::Good || item.key == "wifi_channel" { item.current_short.clone() } else { format!("{}→{}", item.current_short, item.optimal_short) };
                    ui.text(pair).text_size(12).font_medium().tooltip(&item.detail);
                });
                if let Some(act) = item.action {
                    let lbl = item.action_label.clone();
                    if !app.tune_action_running {
                        if ui.button(lbl).small().outline().tooltip(&item.detail).clicked() {
                            if act == TA::CopyWifiChannel {
                                let ca = &tr.channel_advice;
                                let text_copy = match ca.recommended_5g {
                                    Some(c5) => format!("2.4G 信道：{}，5G 信道：{}", ca.recommended_24g, c5),
                                    None => format!("2.4G 信道：{}", ca.recommended_24g),
                                };
                                ui.copy_text(&text_copy);
                                app.toasts.push(("已复制推荐信道值，可粘贴到路由后台无线设置".into(), 0));
                            } else {
                                app.tune_confirm = Some(act);
                            }
                        }
                    }
                }
            }
            if app.mtu_original.is_some() && !app.tune_action_running {
                if ui.button("还原 MTU").small().ghost().tooltip("把 MTU 恢复为修改前的值并回读核验").clicked() {
                    app.tune_confirm = Some(TA::RestoreMtu);
                }
            }
            ui.spacer();
            if ui.button("重新体检").small().ghost().disabled(app.tune_action_running).clicked() {
                app.start_router_tune();
            }
        } else {
            if ui.button("检查配置").small().outline().clicked() {
                app.start_router_tune();
            }
            ui.text("链路速率 / MTU / Wi-Fi 信道最优值").text_size(11).muted();
        }
    });
}
