use std::time::Duration;

use cpui::{Color, Font, Rect, Sizing, Ui};
use fxcore::network_flow::format_throughput;
use fxcore::port_mgr::{PortBinding, PeerScope};

use crate::state::FxClearApp;

pub fn render_ports_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.ports_started && !app.ports_loading {
        app.start_port_refresh(true, false);
    }
    ui.request_repaint_after(Duration::from_millis(33));
    // 每 3.5 秒自动刷新一次端口与实时流量（后台异步执行，不卡动画）
    let due = app.last_port_refresh.map(|t| t.elapsed() >= Duration::from_millis(3500)).unwrap_or(true);
    if due && !app.ports_loading && app.port.pending_kill.is_none() && !app.port.auto_refresh_paused {
        app.start_port_refresh(false, false);
    }

    if app.lan_ips.is_empty() {
        app.refresh_lan_ips_now();
    }
    if app.public_ip_fetched_at.is_none() && !app.public_ip_loading {
        app.start_public_ip_refresh(false);
    }
    // 若列表中有端口尚未完成真实协议探测，间隔 10 秒节流后后台并发探测（绝不卡界面）
    let has_unconfirmed = app.port.list.iter().take(80).any(|b| {
        app.port.protocols.get(&b.id).map(|x| x.badge_label.contains("推断")).unwrap_or(true)
    });
    if has_unconfirmed && !app.port.protocol_probing && !app.port.auto_refresh_paused
        && app.port.proto_next_try.map(|t| t.elapsed() >= Duration::from_secs(10)).unwrap_or(true)
    {
        app.port.proto_next_try = Some(std::time::Instant::now());
        app.start_port_protocol_probe(true);
    }

    ensure_flow_sampler(app);
    if let Some(rx) = &app.flow_rx {
        while let Ok((r, t)) = rx.try_recv() {
            app.flow_monitor.push_sample(r, t);
        }
    }

    let external_count = app.port.list.iter().filter(|b| b.has_external_access).count();

    ui.column().w_fill().h_fill().px(20).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(10).items_center().children(|ui| {
                ui.column().gap(2).children(|ui| {
                    ui.text("端口与网络连接").font_bold().text_size(21);
                    ui.text("每一扇敞开的窗口都在替你和世界对话").text_sm().muted();
                });
                if external_count > 0 {
                    ui.badge(format!("⚠ 有 {} 个端口正被外部设备访问", external_count)).warning();
                } else {
                    ui.badge("当前无外部设备连入").success();
                }
            });
            ui.row().gap(10).items_center().children(|ui| {
                let t_succ_c = ui.theme().success;
                let t_acc_c = ui.theme().accent;
                ui.text(format!("↓ {}", format_throughput(app.flow_monitor.rx_bps))).text_sm().font_semibold().mono().text_color(t_succ_c);
                ui.text(format!("↑ {}", format_throughput(app.flow_monitor.tx_bps))).text_sm().font_semibold().mono().text_color(t_acc_c);
                if ui.button(if app.port.auto_refresh_paused { "继续自动刷新" } else { "暂停刷新" }).small().ghost().tooltip("锁定当前端口快照，方便慢慢查看详情（不影响手动刷新）").clicked() {
                    app.port.auto_refresh_paused = !app.port.auto_refresh_paused;
                }
                if ui.button(if app.port.star_collapsed { "展开全球地图 ▾" } else { "收起全球地图 ▴" }).small().ghost().clicked() {
                    app.port.star_collapsed = !app.port.star_collapsed;
                }
                if app.ports_loading {
                    ui.spinner();
                }
                if ui.button("立即刷新").small().outline().disabled(app.ports_loading).clicked() {
                    app.refresh_lan_ips_now();
                    app.start_port_refresh(true, true);
                    app.start_port_protocol_probe(true);
                }
            });
        });

        // ===== 全球地图作为主背景，端口节点、代理跳转与出口 IP 悬浮层直接显示在地图上 =====
        if !app.port.star_collapsed {
            draw_world_map_ports_view(app, ui);
        }

        // 过滤栏（单行整合：搜索框 + Tab + 外部访问 + 常用端口快捷胶囊 + 两个过滤勾选）
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.port.search).placeholder("搜索端口、进程或 IP…").icon(cpui::IconName::Search).w_fill();
            if !app.port.search.is_empty() && ui.button("✕").small().ghost().tooltip("清除搜索，显示全部端口").clicked() {
                app.port.search.clear();
                app.port.map_selected.clear();
            }
            ui.tabs(&mut app.port.listen_tab, &[(0usize, "全部"), (1, "仅监听")]);
            if ui.button(if app.port.only_external { "✓ 外部访问" } else { "外部访问" }).small().outline().clicked() {
                app.port.only_external = !app.port.only_external;
            }
            for (pnum, label) in [(3000, "3000"), (8080, "8080"), (3306, "MySQL"), (22, "SSH")] {
                if ui.button(label).small().ghost().clicked() {
                    app.port.search = pnum.to_string();
                }
            }
            ui.checkbox(&mut app.port.only_lan, "局域网");
            ui.checkbox(&mut app.port.flow_only, "有流量");
        });
        if (app.port.listen_tab == 1) != app.port.only_listen {
            app.port.only_listen = app.port.listen_tab == 1;
            app.start_port_refresh(true, false);
        }

        let q = app.port.search.trim().to_lowercase();
        let port_exact: Option<u16> = q.parse::<u16>().ok();
        let filtered: Vec<PortBinding> = app.port.list.iter().filter(|b| {
            if app.port.only_external && !b.has_external_access { return false; }
            if app.port.only_lan && !b.exposed_lan { return false; }
            if app.port.flow_only && (b.rx_bps + b.tx_bps) < 1.0 { return false; }
            if q.is_empty() { return true; }
            if port_exact == Some(b.port) { return true; }
            if b.port.to_string().contains(&q) { return true; }
            if b.peers.iter().any(|p| p.ip.to_lowercase().contains(&q)) { return true; }
            b.processes.iter().any(|p| {
                p.name.to_lowercase().contains(&q)
                    || p.command.to_lowercase().contains(&q)
                    || p.cwd.to_lowercase().contains(&q)
                    || p.exe_path.to_lowercase().contains(&q)
                    || p.pid.to_string() == q
            })
        }).cloned().collect();

        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.text(format!("端口与进程详情（{} 项）", filtered.len())).font_semibold().text_sm();
            ui.text("点击「复制」按钮可一键复制完整命令或目录路径").text_sm().muted();
        });

        ui.column().w_fill().h_fill().bordered().rounded_md().children(|ui| {
            ui.scroll().w_fill().h_fill().px(10).py(4).children(|ui| {
                for b in filtered.iter().take(120) {
                    draw_port_detail_block(app, ui, b);
                }
            });
        });
    });

    // 端口「强制结束」二次确认弹窗在页面根级渲染：绝不因列表刷新/筛选/滚动而丢失弹窗
    if let Some((pid, port_no)) = app.port.pending_kill {
        if !ui.is_dialog_open("fxclear_port_kill_confirm") {
            ui.open_dialog("fxclear_port_kill_confirm");
        }
        if ui.alert_dialog("fxclear_port_kill_confirm", format!("强制结束占用 :{} 的进程（PID {}）？", port_no, pid))
            .description("将向该进程发送 SIGKILL 立即终止，进程内尚未保存的数据可能丢失。建议优先点击「优雅退出」让程序自己保存并关闭。确认强制结束？")
            .cancel("取消")
            .confirm("确认强制结束")
            .danger()
            .confirmed()
        {
            app.exec_signal_process(pid, true);
            app.port.pending_kill = None;
            app.toasts.push((format!("已向 PID {} 发送强制结束信号", pid), 1));
            app.start_port_refresh(true, true);
        }
        if ui.dialog_dismissed("fxclear_port_kill_confirm") {
            app.port.pending_kill = None;
        }
    }
}


/// 全球地图直接作为背景层，端口节点、代理跳转弧线与出口 IP/代理状态悬浮层统一呈现在同一张画布上
fn draw_world_map_ports_view(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    use crate::views::world_map::{
        bezier_point, layout_port_pills, paint_location_beacon,
        paint_world_map_base, pulse_rings, project_into_map,
    };

    let mut topo: Vec<PortBinding> = app.port.list.iter()
        .filter(|b| b.state == "LISTEN" || b.proto == "UDP")
        .cloned()
        .collect();
    topo.sort_by(|a, b| {
        b.has_external_access.cmp(&a.has_external_access)
            .then(b.exposed_lan.cmp(&a.exposed_lan))
            .then(a.port.cmp(&b.port))
    });
    topo.truncate(26);

    let now_s = ui.elapsed().as_secs_f32();
    let dt_raw = (now_s - app.flow_last_elapsed).clamp(0.0, 0.08);
    app.flow_last_elapsed = now_s;
    let dt = if dt_raw <= 0.0 { 0.033 } else { dt_raw };

    let rx_bps = app.flow_monitor.rx_bps;
    let tx_bps = app.flow_monitor.tx_bps;
    let mut seed_base = (now_s * 1000.0) as u64 + 7;

    let rx_rate = (2.5 + (rx_bps / (1024.0 * 1024.0)) * 4.0).min(45.0) as f32;
    let tx_rate = (1.8 + (tx_bps / (1024.0 * 1024.0)) * 4.0).min(35.0) as f32;
    app.flow_spawn_rx_accum += dt * rx_rate;
    app.flow_spawn_tx_accum += dt * tx_rate;

    while app.flow_spawn_rx_accum >= 1.0 {
        app.flow_spawn_rx_accum -= 1.0;
        let spd = (0.45 + (rx_bps as f32 / (1024.0 * 1024.0)).min(50.0) * 0.02) * (0.85 + next_rand_fn(&mut seed_base) * 0.3);
        if !topo.is_empty() {
            let idx = (next_rand_fn(&mut seed_base) * topo.len() as f32).floor() as usize % topo.len();
            app.flow_particles.push(crate::state::FlowParticle {
                port_id: topo[idx].id.clone(), progress: 0.0, inbound: true, speed: spd, lane: 0.0,
            });
        }
    }
    while app.flow_spawn_tx_accum >= 1.0 {
        app.flow_spawn_tx_accum -= 1.0;
        let spd = (0.4 + (tx_bps as f32 / (1024.0 * 1024.0)).min(40.0) * 0.02) * (0.85 + next_rand_fn(&mut seed_base) * 0.3);
        if !topo.is_empty() {
            let idx = (next_rand_fn(&mut seed_base) * topo.len() as f32).floor() as usize % topo.len();
            app.flow_particles.push(crate::state::FlowParticle {
                port_id: topo[idx].id.clone(), progress: 0.0, inbound: false, speed: spd, lane: 0.0,
            });
        }
    }
    for p in &mut app.flow_particles { p.progress += dt * p.speed; }
    let valid_ids: std::collections::HashSet<&str> = topo.iter().map(|t| t.id.as_str()).collect();
    app.flow_particles.retain(|p| p.progress < 1.0 && valid_ids.contains(p.port_id.as_str()));
    if app.flow_particles.len() > 320 {
        let excess = app.flow_particles.len() - 320;
        app.flow_particles.drain(0..excess);
    }

    let routes = app.net_routes.clone();
    let active_exit = routes.as_ref().and_then(|r| r.active_exit()).cloned().or_else(|| app.public_ip_info.clone());
    let direct_exit = routes.as_ref().and_then(|r| r.direct.clone());
    let show_direct_beacon = routes.as_ref().map(|r| r.direct_differs_from_proxy()).unwrap_or(false);
    let use_proxy_exit = routes.as_ref().map(|r| r.is_using_proxy()).unwrap_or(false);
    let proxy_status = routes.as_ref().map(|r| r.proxy.clone());

    let sel_id = app.port.map_selected.clone();
    let search_q = app.port.search.clone();
    let particles = app.flow_particles.clone();
    let animate_on = app.config.warm_animations;
    let lan_list = app.lan_ips.clone();
    let pub_loading = app.public_ip_loading;

    let mut copy_toast: Option<String> = None;
    let mut do_refresh_ip = false;
    let map_h = 296.0f32;

    // 统一的胶囊轨道计算参数（绘制与鼠标命中完全共用同一套公式）

    ui.column().w_fill().bordered().rounded_md().children(|ui| {
        ui.stack().w_fill().items_start().children(|ui| {
            let topo_for_paint = topo.clone();
            let active_for_paint = active_exit.clone();
            let direct_for_paint = direct_exit.clone();
            let show_direct_for_paint = show_direct_beacon;
            let use_proxy_for_paint = use_proxy_exit;
            let sel_for_paint = sel_id.clone();
            let search_for_paint = search_q.clone();
            let particles_for_paint = particles.clone();
            let anim_for_paint = animate_on;
            let hover_for_paint = app.port.map_hovered.clone();
            let ports_for_bubble = topo.clone();

            let map_resp = ui.canvas(Sizing::FILL, map_h).track_pointer().paint(move |p| {
                let (w, h) = p.size();
                if w < 200.0 || h < 120.0 {
                    p.rounded(Rect::new(0.0, 0.0, w.max(1.0), h.max(1.0)), 6.0, Color::hex(0x1D1920));
                    return;
                }
                // 暖夜渐变背景：暮蓝到暖梅棕
                p.fill_gradient(
                    Rect::new(0.0, 0.0, w, h),
                    6.0,
                    cpui::GradientShape::Linear(150.0),
                    &[
                        cpui::ColorStop::new(Color::hex(0x171D2B), 0.0),
                        cpui::ColorStop::new(Color::hex(0x26202C), 1.0),
                    ],
                );

                // ===== 背景层：全球地图铺满整张画布（暖沙海岸、柔和网格） =====
                let land_fill = Color::hex(0x2A3045);
                let coast_col = Color::hex(0xEBC99A).alpha(0.30);
                let grid_col = Color::hex(0x3D3A52).alpha(0.42);
                let (mx, my, mw, mh) = crate::views::world_map::map_fit_rect(w, h, 6.0);
                paint_world_map_base(p, mx, my, mw, mh, land_fill, coast_col, grid_col, true);

                let t_anim = if anim_for_paint { now_s } else { 0.5 };
                let br = 0.625 + 0.375 * (t_anim * 1.4).sin();
                let glow_a = project_into_map(
                    active_for_paint.as_ref().map(|i| i.longitude).unwrap_or(112.0),
                    active_for_paint.as_ref().map(|i| i.latitude).unwrap_or(30.0),
                    mx, my, mw, mh,
                );
                crate::views::world_map::paint_warm_glow(p, glow_a.0, glow_a.1, 185.0 + 14.0 * br, Color::hex(0xF2A65A), 0.20 + 0.06 * br);
                crate::views::world_map::paint_warm_glow(p, w * 0.72, h * 0.72, 230.0, Color::hex(0x7BC9A6), 0.10);
                for m in crate::views::world_map::warm_map_motes(t_anim, 22, w, h) {
                    p.rounded(Rect::new(m.x - m.r, m.y - m.r, m.r * 2.0, m.r * 2.0), m.r, Color::hex(0xF5D9A8).alpha(m.alpha));
                }
                let (ax, ay) = if let Some(ref info) = active_for_paint {
                    project_into_map(info.longitude, info.latitude, mx, my, mw, mh)
                } else {
                    project_into_map(112.0, 30.0, mx, my, mw, mh)
                };

                let accent = Color::hex(0xA5B4FC);
                let gold = Color::hex(0xF5D9A8);
                let mint = Color::hex(0x6EE7B7);
                let amber = Color::hex(0xE8D4B0);
                let red_c = Color::hex(0xFCA5A5);

                // 代理跳转弧线（跨区流光）
                if show_direct_for_paint {
                    if let Some(ref d) = direct_for_paint {
                        let (dx, dy) = project_into_map(d.longitude, d.latitude, mx, my, mw, mh);
                        let dist = (dx - ax).hypot(dy - ay);
                        let lift = (dist * 0.30).clamp(24.0, 95.0);
                        let mid_ctrl = ((dx + ax) * 0.5, (dy + ay) * 0.5 - lift);
                        // 弧线发光底层（粗淡线）+ 上层虚线芯
                        for s in 0..40 {
                            let t0 = s as f32 / 40.0;
                            let t1 = (s + 1) as f32 / 40.0;
                            let a0 = bezier_point((dx, dy), mid_ctrl, (ax, ay), t0);
                            let a1 = bezier_point((dx, dy), mid_ctrl, (ax, ay), t1);
                            p.line(a0, a1, 4.0, mint.alpha(0.08));
                            if s % 2 == 0 {
                                p.line(a0, a1, 1.8, mint.alpha(0.80));
                            }
                        }
                        let pkt_t = (t_anim * 0.35).fract();
                        for trail in 0..4 {
                            let tt = (pkt_t - trail as f32 * 0.03).rem_euclid(1.0);
                            let (px_p, py_p) = bezier_point((dx, dy), mid_ctrl, (ax, ay), tt);
                            let r = 3.0 - trail as f32 * 0.5;
                            p.rounded(Rect::new(px_p - r, py_p - r, r * 2.0, r * 2.0), r, mint.alpha(0.9 - trail as f32 * 0.22));
                        }

                        // 直连真实位置信标
                        for (r, al) in pulse_rings(t_anim, 24.0, 2.4) {
                            p.circle((dx, dy), r, 1.3, mint.alpha(al * 0.75));
                        }
                        p.rounded(Rect::new(dx - 4.8, dy - 4.8, 9.6, 9.6), 4.8, mint);
                        if mw > 200.0 && mh > 120.0 {
                            let dlbl = format!("Direct {}", d.ip);
                            let dw = p.measure(Font::mono(10.5), &dlbl) + 14.0;
                            let bx = (dx - dw * 0.5).max(mx + 4.0).min((mx + mw - dw - 4.0).max(mx + 4.0));
                            let by = (dy + 11.0).max(my + 4.0).min((my + mh - 24.0).max(my + 4.0));
                            p.rounded(Rect::new(bx, by, dw, 20.0), 4.0, Color::hex(0x0A1E1B).alpha(0.92));
                            p.text(Font::mono(10.5), (bx + 7.0, by + 4.5), &dlbl, mint);
                        }
                    }
                }

                // 主生效出口信标（高亮闪烁）
                let active_lbl = if let Some(ref info) = active_for_paint {
                    let city_ascii: String = info.city.chars().filter(|c| c.is_ascii() && c.is_ascii_alphabetic()).collect();
                    format!("{} {} {}", if use_proxy_for_paint { "Proxy" } else { "IP" }, info.ip, city_ascii)
                } else { "Locating...".into() };

                paint_location_beacon(
                    p, mx, my, mw, mh,
                    active_for_paint.as_ref().map(|i| i.longitude).unwrap_or(112.0),
                    active_for_paint.as_ref().map(|i| i.latitude).unwrap_or(30.0),
                    t_anim, anim_for_paint,
                    Color::hex(0xF2A65A), Color::hex(0xFFD79A), Color::hex(0x231A14).alpha(0.95), Color::hex(0xFFD79A),
                    &active_lbl,
                );

                // ===== 端口星群胶囊：从信标周围辐射分布，绝不重叠 =====
                // 若信标位于地图上边缘（如北美），轨道锚点稍微下移一点让胶囊更舒展
                let anchor_for_pills = (ax.max(340.0).min(w - 220.0), ay.clamp(45.0, (h - 45.0).max(45.0)));
                let ports_in: Vec<(String, u16, bool)> = topo_for_paint.iter().map(|b| {
                    (b.id.clone(), b.port, sel_for_paint == b.id || (!search_for_paint.is_empty() && search_for_paint == b.port.to_string()))
                }).collect();
                let avoids = compute_avoid_rects_for_map(w, h, &active_for_paint, use_proxy_for_paint);
                let pills = layout_port_pills(&ports_in, anchor_for_pills, &avoids, w, h);
                let mut pill_center: std::collections::HashMap<&str, (f32, f32)> = std::collections::HashMap::new();
                for pl in &pills {
                    pill_center.insert(pl.id.as_str(), (pl.cx, pl.cy));
                }

                // 第一层：从本机信标辐射到每个端口胶囊的细柔连线（把端口和本机地理连接直接表达出来）
                for pl in &pills {
                    let is_exposed = topo_for_paint.iter().find(|b| b.id == pl.id).map(|b| b.exposed_lan || b.has_external_access).unwrap_or(false);
                    let line_c = if is_exposed { amber.alpha(0.20) } else { accent.alpha(0.18) };
                    p.line((ax, ay), (pl.cx, pl.cy), 1.0, line_c);
                }

                // 流量粒子：沿信标与端口胶囊连线流动
                for part in &particles_for_paint {
                    if let Some(&(cx, cy)) = pill_center.get(part.port_id.as_str()) {
                        let frac = if part.inbound { part.progress } else { 1.0 - part.progress };
                        let px2 = cx * (1.0 - frac) + ax * frac;
                        let py2 = cy * (1.0 - frac) + ay * frac;
                        let col = if part.inbound { mint } else { accent };
                        let trail = 0.04;
                        let tf = if part.inbound { (frac - trail).max(0.0) } else { (frac + trail).min(1.0) };
                        let tx2 = cx * (1.0 - tf) + ax * tf;
                        let ty2 = cy * (1.0 - tf) + ay * tf;
                        p.line((tx2, ty2), (px2, py2), 2.4, col.alpha(0.55));
                        p.rounded(Rect::new(px2 - 2.0, py2 - 2.0, 4.0, 4.0), 2.0, col);
                    }
                }

                // 第二层：绘制高对比度毛玻璃胶囊标签
                let mut hovered_pl: Option<crate::views::world_map::PortPillLayout> = None;
                for b in &topo_for_paint {
                    if let Some(pl) = pills.iter().find(|pl| pl.id == b.id) {
                        let is_hov = hover_for_paint.as_deref() == Some(b.id.as_str());
                        if is_hov { hovered_pl = Some(pl.clone()); }
                        let is_exposed = b.exposed_lan || b.has_external_access;
                        let is_sel = sel_for_paint == b.id || (!search_for_paint.is_empty() && search_for_paint == b.port.to_string());
                        let accent_c = if b.has_external_access { red_c } else if is_exposed { amber } else { mint };

                        if b.has_external_access {
                            let ph = (t_anim * 1.3).fract();
                            p.circle((pl.cx, pl.cy), 12.0 + ph * 14.0, 1.6, red_c.alpha(0.65 * (1.0 - ph)));
                        }
                        if is_sel {
                            // 选中态外发光圈
                            p.rounded(Rect::new(pl.cx - pl.w * 0.5 - 3.0, pl.cy - pl.h * 0.5 - 3.0, pl.w + 6.0, pl.h + 6.0), 14.0, gold.alpha(0.25));
                        }

                        if is_hov {
                            crate::views::world_map::paint_warm_glow(p, pl.cx, pl.cy, 36.0, Color::hex(0xF2A65A), 0.42);
                        }
                        let cap_bg = Color::hex(0x211B21).alpha(0.94);
                        let border_c = if is_sel || is_hov { gold } else { accent_c.alpha(0.72) };
                        p.rounded(Rect::new(pl.cx - pl.w * 0.5 - 1.2, pl.cy - pl.h * 0.5 - 1.2, pl.w + 2.4, pl.h + 2.4), (pl.h + 2.4) * 0.5, border_c);
                        p.rounded(Rect::new(pl.cx - pl.w * 0.5, pl.cy - pl.h * 0.5, pl.w, pl.h), pl.h * 0.5, cap_bg);

                        // 胶囊内：左侧状态圆点 + 右侧粗体等宽端口号（白字清晰高对比）
                        let txt = format!("{}", b.port);
                        let font = Font::mono(11.5);
                        let tw = p.measure(font, &txt);
                        let dot_cx = pl.cx - tw * 0.5 - 3.0;
                        p.rounded(Rect::new(dot_cx - 3.0, pl.cy - 3.0, 6.0, 6.0), 3.0, accent_c);
                        p.text(font, (pl.cx - tw * 0.5 + 3.0, pl.cy - 6.2), &txt, Color::hex(0xF8FAFC));
                    }
                }

                // 悬停小提示泡：显示进程名 + 端口 + 协议
                if let Some(hr) = hovered_pl {
                    if let Some(b) = ports_for_bubble.iter().find(|b| b.id == hr.id) {
                        let pname: String = b.processes.first().map(|p| p.name.as_str()).unwrap_or("").chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(16).collect();
                        let label = if pname.is_empty() { format!(":{} {}", b.port, b.proto) } else { format!("{} :{}", pname, b.port) };
                        let font = Font::mono(10.5);
                        let tw = p.measure(font, &label) + 22.0;
                        let bx = (hr.cx - tw * 0.5).max(8.0).min((w - tw - 8.0).max(8.0));
                        let by = (hr.top() - 30.0).max(8.0);
                        p.rounded(Rect::new(bx, by, tw, 24.0), 12.0, Color::hex(0x2E241C).alpha(0.96));
                        p.circle((bx + 10.0, by + 12.0), 2.5, 0.0, Color::hex(0xF2A65A));
                        p.text(font, (bx + 17.0, by + 6.0), &label, Color::hex(0xFFF3DE));
                    }
                }
            });

            // 画布鼠标点击命中：精确复用同一布局函数（基于 map_resp.rect() 的宽高）
            {
                let w = map_resp.rect().w;
                let h = map_resp.rect().h;
                app.port.map_screen_nodes.clear();
                if w >= 200.0 && h >= 120.0 {
                    let (mx, my, mw, mh) = crate::views::world_map::map_fit_rect(w, h, 6.0);
                    let (ax, ay) = if let Some(ref info) = active_exit {
                        project_into_map(info.longitude, info.latitude, mx, my, mw, mh)
                    } else {
                        project_into_map(112.0, 30.0, mx, my, mw, mh)
                    };
                    let anchor_for_pills = (ax.max(340.0).min(w - 220.0), ay.clamp(45.0, (h - 45.0).max(45.0)));
                    let ports_in: Vec<(String, u16, bool)> = topo.iter().map(|b| {
                        (b.id.clone(), b.port, sel_id == b.id || (!search_q.is_empty() && search_q == b.port.to_string()))
                    }).collect();
                    let avoids = compute_avoid_rects_for_map(w, h, &active_exit, use_proxy_exit);
                    let pills = layout_port_pills(&ports_in, anchor_for_pills, &avoids, w, h);
                    app.port.map_screen_nodes = pills.iter().map(|pl| (pl.id.clone(), map_resp.rect().x + pl.cx, map_resp.rect().y + pl.cy)).collect();

                    let mut hit_port: Option<String> = None;
                    if map_resp.hovered() {
                        if let Some((mx_p, my_p)) = ui.pointer() {
                            for pl in &pills {
                                let px_s = map_resp.rect().x + pl.cx;
                                let py_s = map_resp.rect().y + pl.cy;
                                if (mx_p - px_s).abs() <= pl.w * 0.5 + 3.0 && (my_p - py_s).abs() <= pl.h * 0.5 + 3.0 {
                                    hit_port = Some(pl.id.clone());
                                    break;
                                }
                            }
                        }
                    }
                    if map_resp.hovered() && hit_port.is_some() {
                        ui.set_cursor(cpui::CursorIcon::Pointer);
                    }
                    app.port.map_hovered = hit_port.clone();
                    if map_resp.clicked() {
                        if let Some(hid) = hit_port {
                            // 再点一次当前已选中的胶囊 → 取消筛选恢复全部显示（体验闭环）
                            if app.port.map_selected == hid {
                                app.port.map_selected.clear();
                                app.port.search.clear();
                            } else if let Some(b) = topo.iter().find(|b| b.id == hid) {
                                app.port.map_selected = b.id.clone();
                                app.port.search = b.port.to_string();
                            }
                        }
                    }
                }
            }

            // ===== 悬浮在地图左上角的精简信息卡 =====
            ui.row().w_fill().justify_between().items_start().px(10).pt(10).children(|ui| {
                let hud_bg = Color::hex(0x111827).alpha(0.90);
                ui.column().w(318.0).bg(hud_bg).bordered().rounded_md().p(9).gap(4).children(|ui| {
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        if use_proxy_exit {
                            ui.badge("代理出口").primary();
                        } else {
                            ui.badge("直连出口").success();
                        }
                        if let Some(ref info) = active_exit {
                            ui.text(&info.ip).font_bold().text_size(15).mono();
                            let cp_ip = info.ip.clone();
                            if ui.button("复制").small().ghost().clicked() {
                                ui.copy_text(&cp_ip);
                                copy_toast = Some(format!("出口 IP {} 已复制", cp_ip));
                            }
                        } else if pub_loading {
                            ui.text("探测中…").text_sm().muted();
                        } else {
                            ui.text("未获取").text_sm().muted();
                        }
                    });

                    if let Some(ref info) = active_exit {
                        ui.text(format!("位置：{}", info.place_text())).text_sm().font_medium().w_fill().truncate();
                    }

                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.text("系统代理").text_sm().font_semibold();
                        if let Some(ref ps) = proxy_status {
                            if ps.enabled {
                                ui.badge("已开启").warning();
                                let short_addr = ps.https_proxy.clone().or(ps.http_proxy.clone()).unwrap_or_else(|| "PAC".into());
                                let addr_short = short_addr.trim_start_matches("http://").trim_start_matches("socks5://").to_string();
                                ui.text(format!("({})", addr_short)).text_sm().mono().muted().truncate();
                            } else {
                                ui.badge("未开启 · 直连");
                            }
                        }
                    });

                    if show_direct_beacon {
                        if let Some(ref d) = direct_exit {
                            ui.text(format!("直连 IP：{} ({})", d.ip, d.place_text()))
                                .text_sm().text_color(Color::hex(0x6EE7B7)).line_clamp(1).w_fill().tooltip(&d.place_text());
                        }
                    }

                    if let Some(pl) = lan_list.iter().find(|l| l.is_primary).or_else(|| lan_list.first()).cloned() {
                        ui.row().w_fill().gap(6).items_center().children(|ui| {
                            ui.text("局域网").text_sm().font_semibold().muted();
                            ui.text(&pl.ip).text_sm().mono().font_semibold();
                            ui.text(format!("({})", pl.iface)).text_sm().muted();
                            ui.spacer();
                            if ui.button("复制").small().ghost().clicked() {
                                ui.copy_text(&pl.ip);
                                copy_toast = Some(format!("局域网 IP {} 已复制", pl.ip));
                            }
                        });
                    }
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text("点击端口胶囊可筛选").text_sm().muted();
                        if ui.button("刷新出口与代理").small().outline().disabled(pub_loading).clicked() {
                            do_refresh_ip = true;
                        }
                    });
                });

                // 右上角精简图例
                ui.column().w(178.0).bg(Color::hex(0x111827).alpha(0.88)).rounded_md().p(8).gap(3).children(|ui| {
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.text("●").text_sm().text_color(Color::hex(0x6EE7B7));
                        ui.text("仅本机访问").text_sm().muted();
                    });
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.text("●").text_sm().text_color(Color::hex(0xE8D4B0));
                        ui.text("局域网开放").text_sm().muted();
                    });
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.text("●").text_sm().text_color(Color::hex(0xFCA5A5));
                        ui.text("外部设备连入").text_sm().muted();
                    });
                    ui.text(format!("星图显示 {} 个监听端口", topo.len())).text_sm().muted();
                });
            });
        });
    });

    if do_refresh_ip {
        app.refresh_lan_ips_now();
        app.start_public_ip_refresh(true);
    }
    if let Some(m) = copy_toast {
        app.toasts.push((m, 0));
    }
}

fn compute_avoid_rects_for_map(w: f32, h: f32, active: &Option<fxcore::net_info::PublicIpInfo>, use_proxy: bool) -> Vec<(f32, f32, f32, f32)> {
    let hud_left = (10.0f32, 10.0f32, 318.0f32, 196.0f32);
    let hud_right = (w - 10.0 - 178.0, 10.0, 178.0, 124.0);
    let mut rects = vec![hud_left, hud_right];
    if let Some(info) = active {
        let city_ascii: String = info.city.chars().filter(|c| c.is_ascii() && c.is_ascii_alphabetic()).collect();
        let s = format!("{} {} {}", if use_proxy { "Proxy" } else { "IP" }, info.ip, city_ascii);
        let tw_px = s.chars().count() as f32 * 6.7;
        let (mx, my, mw, mh) = crate::views::world_map::map_fit_rect(w, h, 6.0);
        rects.push(crate::views::world_map::beacon_label_rect(info.longitude, info.latitude, mx, my, mw, mh, tw_px));
    }
    rects
}



fn open_in_browser(url: &str) {
    if !fxcore::net_info::is_safe_http_url(url) {
        return;
    }
    let _ = fxcore::fsutil::run_process("/usr/bin/open", &[url], 8);
}

fn ensure_flow_sampler(app: &mut FxClearApp) {
    if app.flow_rx.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        fxcore::network_flow::spawn_flow_sampler(tx, cancel.clone());
        app.flow_rx = Some(rx);
        app.flow_cancel = Some(cancel);
    }
}

fn next_rand_fn(seed: &mut u64) -> f32 {
    *seed = seed.wrapping_add(1);
    hash_rand(*seed)
}

fn hash_rand(seed: u64) -> f32 {
    let mut x = seed.wrapping_mul(0x9E3779B97F4A7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D049BB133111EB);
    x ^= x >> 31;
    ((x & 0xFFFF) as f32) / 65536.0
}

fn draw_port_detail_block(app: &mut FxClearApp, ui: &mut Ui<'_>, b: &PortBinding) {
    let b = b.clone();
    let mut term_pid = None;
    let mut kill_pid = None;
    let mut jump_app: Option<String> = None;
    let mut open_dir: Option<String> = None;
    let mut toast_copy: Option<String> = None;

    // 端口主卡片
    ui.column().w_fill().bordered().rounded_md().p(10).gap(7).children(|ui| {
        // 第一行：端口 + 状态 + 实时流量
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(format!(":{} {}", b.port, b.proto)).font_bold().text_size(16).mono();
            if b.state == "LISTEN" {
                ui.badge("监听中").success();
            } else {
                ui.badge(&b.state);
            }
            if b.exposed_lan {
                ui.badge("对局域网开放 *").warning();
            } else {
                ui.text(format!("绑定 {}", b.addr)).text_sm().muted();
            }
            if b.has_external_access {
                let mut label = String::new();
                if b.external_lan_count > 0 { label.push_str(&format!("局域网外部连入 ×{}", b.external_lan_count)); }
                if b.external_public_count > 0 {
                    if !label.is_empty() { label.push_str(" · "); }
                    label.push_str(&format!("公网外部连入 ×{}", b.external_public_count));
                }
                ui.badge(label).danger();
            }

            ui.spacer();

            // 实时流量速率显示
            if b.rx_bps + b.tx_bps >= 1.0 {
                ui.text(format!("↓ {}", format_throughput(b.rx_bps))).text_sm().font_medium().mono();
                ui.text(format!("↑ {}", format_throughput(b.tx_bps))).text_sm().font_medium().mono();
            } else {
                ui.text("流量空闲 0 B/s").text_sm().muted().mono();
            }
        });

        // ===== 协议分析与快捷测试命令（HTTP 可点击/curl，TCP 给 telnet/nc 等工具命令） =====
        if let Some(info) = app.port.protocols.get(&b.id).cloned() {
            let mut open_url: Option<String> = None;
            let mut copy_cmd: Option<String> = None;

            ui.column().w_fill().bordered().rounded_md().p(8).gap(6).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("协议分析").text_sm().font_semibold().w(54);
                    match info.kind {
                        fxcore::net_info::ProtocolKind::Http => { ui.badge(&info.badge_label).success(); }
                        fxcore::net_info::ProtocolKind::Https => { ui.badge(&info.badge_label).primary(); }
                        fxcore::net_info::ProtocolKind::Ssh => { ui.badge(&info.badge_label).warning(); }
                        _ => { ui.badge(&info.badge_label); }
                    };
                    ui.text(&info.summary).text_sm().muted().w_fill().line_clamp(2);
                });

                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    match info.kind {
                        fxcore::net_info::ProtocolKind::Http | fxcore::net_info::ProtocolKind::Https => {
                            if let Some(ref u) = info.open_url {
                                let btn_label = format!("浏览器打开 {}", u.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/'));
                                if ui.button(btn_label).small().primary().clicked() {
                                    open_url = Some(u.clone());
                                }
                                let u2 = u.clone();
                                if ui.button("复制链接").small().outline().clicked() {
                                    copy_cmd = Some(u2);
                                }
                            }
                            if let Some(ref cu) = info.curl_cmd {
                                let cu2 = cu.clone();
                                if ui.button("复制 curl 命令").small().outline().clicked() {
                                    copy_cmd = Some(cu2);
                                }
                            }
                            if let Some(ref lu) = info.lan_open_url {
                                if ui.button("局域网地址打开").small().outline().clicked() {
                                    open_url = Some(lu.clone());
                                }
                            }
                        }
                        fxcore::net_info::ProtocolKind::Tcp | fxcore::net_info::ProtocolKind::Ssh | fxcore::net_info::ProtocolKind::Udp => {
                            if let Some(ref sc) = info.ssh_cmd {
                                let s2 = sc.clone();
                                if ui.button("复制 ssh 命令").small().primary().clicked() {
                                    copy_cmd = Some(s2);
                                }
                            }
                            if let Some(ref tc) = info.telnet_cmd {
                                let t2 = tc.clone();
                                if ui.button("复制 telnet 命令").small().outline().clicked() {
                                    copy_cmd = Some(t2);
                                }
                            }
                            if let Some(ref nc) = info.nc_cmd {
                                let n2 = nc.clone();
                                if ui.button("复制 nc 测试命令").small().outline().clicked() {
                                    copy_cmd = Some(n2);
                                }
                            }
                            if let (Some(lbl), Some(ec)) = (&info.extra_label, &info.extra_cmd) {
                                let ec2 = ec.clone();
                                if ui.button(format!("复制 {}", lbl)).small().outline().clicked() {
                                    copy_cmd = Some(ec2);
                                }
                            }
                        }
                    };
                    ui.spacer();
                    ui.text("点击按钮复制到剪贴板，粘贴到终端运行").text_sm().muted();
                });
            });

            if let Some(u) = open_url {
                open_in_browser(&u);
                toast_copy = Some(format!("已在默认浏览器打开 {}", u));
            }
            if let Some(c) = copy_cmd {
                ui.copy_text(&c);
                toast_copy = Some(format!("已复制：{}", c));
            }
        }

        // 每个占用进程详情
        for p in &b.processes {
            ui.column().w_fill().bg_muted().rounded_md().p(8).gap(5).children(|ui| {
                // 进程头行
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text(format!("{}  (PID {})", p.name, p.pid)).font_semibold().text_sm();
                    ui.text(format!("用户 {} · 内存 {}", p.user, format_bytes_local(p.rss_bytes))).text_sm().muted();
                    ui.spacer();
                    if p.protected {
                        ui.text("系统关键进程保护").text_sm().muted().tooltip(&p.protect_reason);
                    } else {
                        if ui.button("优雅退出").small().outline().clicked() { term_pid = Some(p.pid); }
                        if ui.button("强制结束").small().danger().clicked() { kill_pid = Some(p.pid); }
                        if p.app_bundle.is_some() && ui.button("卸载软件").small().ghost().clicked() {
                            jump_app = p.app_bundle.clone();
                        }
                    }
                });

                // 工作目录（cwd）
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("工作目录").text_sm().font_medium().w(62);
                    if p.cwd.is_empty() {
                        ui.text("（无法读取：进程已退出或受系统权限保护）").text_sm().muted().w_fill();
                    } else {
                        let short = shorten_path(&p.cwd);
                        ui.text(&short).text_sm().mono().truncate().tooltip(&p.cwd);
                        ui.spacer();
                        let cp = p.cwd.clone();
                        if ui.button("复制目录").small().ghost().clicked() {
                            ui.copy_text(&cp);
                            toast_copy = Some("工作目录路径已复制".into());
                        }
                        let od = p.cwd.clone();
                        if ui.button("Finder 打开").small().ghost().clicked() {
                            open_dir = Some(od);
                        }
                    }
                });

                // 可执行文件位置（若与 cwd 不同）
                if !p.exe_path.is_empty() {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text("程序路径").text_sm().font_medium().w(62);
                        ui.text(&p.exe_path).text_sm().mono().muted().truncate().tooltip(&p.exe_path);
                        ui.spacer();
                    });
                }

                // 完整启动命令（换行完整显示，不截断）
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.row().w_fill().justify_between().items_center().children(|ui| {
                        ui.text("启动命令").text_sm().font_medium();
                        let cmd_c = p.command.clone();
                        if ui.button("复制完整命令").small().ghost().clicked() {
                            ui.copy_text(&cmd_c);
                            toast_copy = Some(format!("已复制 :{} 的完整启动命令", b.port));
                        }
                    });
                    ui.text(&p.command).text_sm().mono().line_clamp(6).selectable().w_fill();
                });
            });
        }

        // 对端连接明细：谁正在访问这个端口 / 本机正在访问谁
        if !b.peers.is_empty() {
            ui.column().w_fill().gap(3).children(|ui| {
                ui.text(format!("对端连接明细（当前 {} 条对端，按访问方向区分）", b.peers.iter().map(|p| p.count).sum::<u32>())).text_sm().font_medium().muted();
                for peer in b.peers.iter().take(8) {
                    let (scope_txt, tone) = match peer.scope {
                        PeerScope::Local => ("本机内部", 0),
                        PeerScope::Lan => ("局域网外部设备", 1),
                        PeerScope::Public => ("公网远程地址", 2),
                    };
                    let dir_txt = if peer.inbound_to_me { "← 对方连入本端口" } else { "→ 本机主动外连" };
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(format!("{}:{}", peer.ip, peer.port)).text_sm().mono().w(200);
                        match tone {
                            0 => { ui.badge(scope_txt); }
                            1 => { ui.badge(scope_txt).warning(); }
                            _ => { ui.badge(scope_txt).primary(); }
                        };
                        ui.text(dir_txt).text_sm().muted();
                        if peer.count > 1 {
                            ui.text(format!("{} 条连接", peer.count)).text_sm().muted();
                        }
                    });
                }
                if b.peers.len() > 8 {
                    ui.text(format!("… 其余 {} 个对端未展开（可用上方搜索框按 IP 过滤）", b.peers.len() - 8)).text_sm().muted();
                }
            });
        }
    });

    if let Some(msg) = toast_copy {
        app.toasts.push((msg, 0));
    }
    if let Some(d) = open_dir {
        fxcore::macos::open_in_finder(&d);
    }
    if let Some(pid) = term_pid { app.exec_signal_process(pid, false); app.start_port_refresh(true, true); }
    if let Some(pid) = kill_pid {
        app.port.pending_kill = Some((pid, b.port));
    }
    if let Some(a) = jump_app { app.open_app_uninstall_by_path(&a); }
}

fn format_bytes_local(b: u64) -> String {
    fxcore::models::format_bytes(b)
}

fn shorten_path(p: &str) -> String {
    if let Some(h) = std::env::home_dir() {
        let hs = h.to_string_lossy();
        if let Some(rest) = p.strip_prefix(hs.as_ref()) {
            return format!("~{rest}");
        }
    }
    p.to_string()
}
