use std::time::Duration;

use cpui::{Color, FillRule, Font, Path, Rect, Sizing, Ui};
use fxcore::network_flow::format_throughput;
use fxcore::port_mgr::{PortBinding, PeerScope};

use crate::state::FxClearApp;

const COMMON_PORTS: [(u16, &str); 10] = [
    (3000, "3000"), (5173, "5173"), (8000, "8000"), (8080, "8080"), (8888, "8888"),
    (3306, "MySQL"), (5432, "PG"), (6379, "Redis"), (27017, "Mongo"), (22, "SSH"),
];

pub fn render_ports_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.ports_started && !app.ports_loading {
        app.start_port_refresh(true);
    }
    ui.request_repaint_after(Duration::from_millis(33));
    // 每 3.5 秒自动刷新一次端口与实时流量（后台异步执行，不卡动画）
    let due = app.last_port_refresh.map(|t| t.elapsed() >= Duration::from_millis(3500)).unwrap_or(true);
    if due && !app.ports_loading {
        app.start_port_refresh(false);
    }

    ensure_flow_sampler(app);
    if let Some(rx) = &app.flow_rx {
        while let Ok((r, t)) = rx.try_recv() {
            app.flow_monitor.push_sample(r, t);
        }
    }

    let external_count = app.ports.iter().filter(|b| b.has_external_access).count();

    ui.column().w_fill().h_fill().px(20).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(10).items_center().children(|ui| {
                ui.text("端口与网络连接").font_bold().text_size(18);
                if external_count > 0 {
                    ui.badge(format!("⚠ 有 {} 个端口正被外部设备访问", external_count)).warning();
                } else {
                    ui.badge("当前无外部设备连入").success();
                }
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.ports_loading {
                    ui.spinner();
                    ui.text("采样流量中…").text_sm().muted();
                }
                if ui.button("立即刷新").small().outline().disabled(app.ports_loading).clicked() {
                    app.start_port_refresh(true);
                }
            });
        });

        // ===== 实时吞吐仪表条 =====
        ui.row().w_fill().bordered().rounded(6).px(14).py(8).items_center().gap(20).children(|ui| {
            ui.row().gap(6).items_center().children(|ui| {
                ui.badge("整机下行 ↓").success();
                ui.text(format_throughput(app.flow_monitor.rx_bps)).font_bold().text_size(16).mono();
            });
            ui.row().gap(6).items_center().children(|ui| {
                ui.badge("整机上行 ↑").primary();
                ui.text(format_throughput(app.flow_monitor.tx_bps)).font_bold().text_size(16).mono();
            });
            ui.text("每个端口实时流量来自系统差分采样（每约 3.5 秒更新）").text_sm().muted().w_fill();
        });

        // 过滤栏
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.port_search).placeholder("搜索端口、进程名、命令、目录或对端 IP…").icon(cpui::IconName::Search).w_fill();
            ui.tabs(&mut app.port_listen_tab, &[(0usize, "全部连接"), (1, "仅监听中")]);
            if ui.button(if app.port_only_external { "✓ 仅看外部访问" } else { "只看外部访问" }).small().primary().clicked() {
                app.port_only_external = !app.port_only_external;
            }
        });
        if (app.port_listen_tab == 1) != app.port_only_listen {
            app.port_only_listen = app.port_listen_tab == 1;
            app.start_port_refresh(true);
        }

        ui.row().w_fill().gap(4).items_center().children(|ui| {
            ui.text("常用：").text_sm().muted();
            let mut chip: Option<u16> = None;
            for (pnum, label) in COMMON_PORTS {
                if ui.button(label).small().ghost().clicked() { chip = Some(pnum); }
            }
            if let Some(c) = chip { app.port_search = c.to_string(); }
            ui.spacer();
            let mut lan_only = app.port_only_lan;
            ui.checkbox(&mut lan_only, "只看对局域网开放");
            if lan_only != app.port_only_lan { app.port_only_lan = lan_only; }
            ui.checkbox(&mut app.port_flow_only, "只看有流量");
            // 上面这行直接绑定字段（.checkbox 返回 builder，没有 .checked 方法则换标准写法）
        });

        // ===== 上半部分：流量星图 + 实时吞吐波形 =====
        draw_network_flow_canvas(app, ui);

        // ===== 下半部分：端口详情列表（目录、命令、对端、流量全展示） =====
        let q = app.port_search.trim().to_lowercase();
        let port_exact: Option<u16> = q.parse::<u16>().ok();
        let filtered: Vec<PortBinding> = app.ports.iter().filter(|b| {
            if app.port_only_external && !b.has_external_access { return false; }
            if app.port_only_lan && !b.exposed_lan { return false; }
            if app.port_flow_only && (b.rx_bps + b.tx_bps) < 1.0 { return false; }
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

        ui.column().w_fill().h_fill().bordered().rounded(6).children(|ui| {
            ui.scroll().w_fill().h_fill().px(10).py(4).children(|ui| {
                for b in filtered.iter().take(120) {
                    draw_port_detail_block(app, ui, b);
                }
            });
        });
    });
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

/// 紧凑绘制上半部分星图（复用粒子流，但有外部访问的节点画醒目橙环）
fn draw_network_flow_canvas(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let mut topo: Vec<PortBinding> = app.ports.iter().filter(|b| b.state == "LISTEN" || b.proto == "UDP").cloned().collect();
    // 有外部访问的节点优先放进星图！让用户第一时间看到被外部访问的端口
    topo.sort_by(|a, b| {
        b.has_external_access.cmp(&a.has_external_access)
            .then(b.exposed_lan.cmp(&a.exposed_lan))
            .then(a.port.cmp(&b.port))
    });
    topo.truncate(22);

    let now_s = ui.elapsed().as_secs_f32();
    let dt = (now_s - app.flow_last_elapsed).clamp(0.0, 0.08);
    app.flow_last_elapsed = now_s;
    let dt = if dt <= 0.0 { 0.033 } else { dt };

    let rx_bps = app.flow_monitor.rx_bps;
    let tx_bps = app.flow_monitor.tx_bps;
    let mut seed_base = (now_s * 1000.0) as u64 + 7;

    let rx_rate = (3.0 + (rx_bps / (1024.0 * 1024.0)) * 5.0).min(80.0) as f32;
    let tx_rate = (2.0 + (tx_bps / (1024.0 * 1024.0)) * 5.0).min(55.0) as f32;
    app.flow_spawn_rx_accum += rx_rate * dt;
    app.flow_spawn_tx_accum += tx_rate * dt;

    while app.flow_spawn_rx_accum >= 1.0 {
        app.flow_spawn_rx_accum -= 1.0;
        let spd = ((0.32 + (rx_bps / (1024.0 * 1024.0)).min(40.0) * 0.025) * (0.85 + next_rand_fn(&mut seed_base) as f64 * 0.3)) as f32;
        if !topo.is_empty() {
            let idx = (next_rand_fn(&mut seed_base) * topo.len() as f32).floor() as usize % topo.len();
            app.flow_particles.push(crate::state::FlowParticle {
                port_id: topo[idx].id.clone(), progress: 0.0, inbound: true, speed: spd,
                lane: (next_rand_fn(&mut seed_base) - 0.5) * 8.0,
            });
        }
    }
    while app.flow_spawn_tx_accum >= 1.0 {
        app.flow_spawn_tx_accum -= 1.0;
        let spd = ((0.30 + (tx_bps / (1024.0 * 1024.0)).min(40.0) * 0.025) * (0.85 + next_rand_fn(&mut seed_base) as f64 * 0.3)) as f32;
        if !topo.is_empty() {
            let idx = (next_rand_fn(&mut seed_base) * topo.len() as f32).floor() as usize % topo.len();
            app.flow_particles.push(crate::state::FlowParticle {
                port_id: topo[idx].id.clone(), progress: 0.0, inbound: false, speed: spd,
                lane: (next_rand_fn(&mut seed_base) - 0.5) * 8.0,
            });
        }
    }

    for p in &mut app.flow_particles { p.progress += dt * p.speed; }
    let valid_ids: std::collections::HashSet<&str> = topo.iter().map(|t| t.id.as_str()).collect();
    app.flow_particles.retain(|p| p.progress < 1.0 && valid_ids.contains(p.port_id.as_str()));
    if app.flow_particles.len() > 500 {
        let excess = app.flow_particles.len() - 500;
        app.flow_particles.drain(0..excess);
    }

    let sel_id = app.port_map_selected.clone();
    let particles_snapshot = app.flow_particles.clone();
    let hist_rx: Vec<f32> = app.flow_monitor.history_rx.iter().copied().collect();
    let hist_tx: Vec<f32> = app.flow_monitor.history_tx.iter().copied().collect();

    let map_h = 256.0;
    let topo_paint = topo.clone();
    let map_resp = ui.canvas(Sizing::FILL, map_h).track_pointer().paint(move |p| {
        let (w, h) = p.size();
        let split_x = w * 0.64;
        let cx = split_x * 0.5;
        let cy = h * 0.52;
        let r1 = 48.0;
        let r2 = 88.0;

        let t = *p.theme();
        let bg_panel = t.surface;
        let track_c = t.border;
        let accent = t.accent;
        let fg_c = t.foreground;
        let green = Color::hex(0xB5E8B0);
        let amber = t.warning;
        let red_c = t.danger;

        p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg_panel);
        p.circle((cx, cy), r1, 1.0, track_c);
        p.circle((cx, cy), r2, 1.0, track_c);

        let mut locals: Vec<&PortBinding> = Vec::new();
        let mut lans: Vec<&PortBinding> = Vec::new();
        for b in &topo_paint {
            if b.exposed_lan || b.has_external_access { lans.push(b); } else { locals.push(b); }
        }

        let mut node_pos: std::collections::HashMap<String, (f32, f32)> = std::collections::HashMap::new();
        for (list, radius) in [(&locals, r1), (&lans, r2)] {
            let n = list.len().max(1) as f32;
            for (i, b) in list.iter().enumerate() {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / n);
                let nx = cx + a.cos() * radius;
                let ny = cy + a.sin() * radius;
                node_pos.insert(b.id.clone(), (nx, ny));
                p.line((cx, cy), (nx, ny), 1.0, track_c.alpha(0.85));
            }
        }

        for part in &particles_snapshot {
            if let Some(&(nx, ny)) = node_pos.get(&part.port_id) {
                let dx = nx - cx; let dy = ny - cy;
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let px = -dy / len; let py = dx / len;
                let frac = if part.inbound { part.progress } else { 1.0 - part.progress };
                let pos_x = nx * (1.0 - frac) + cx * frac + px * part.lane;
                let pos_y = ny * (1.0 - frac) + cy * frac + py * part.lane;
                let mvx2 = (cx - nx) / len * (if part.inbound { 1.0 } else { -1.0 });
                let mvy2 = (cy - ny) / len * (if part.inbound { 1.0 } else { -1.0 });
                let color = if part.inbound { green } else { accent };
                p.line((pos_x - mvx2 * 12.0, pos_y - mvy2 * 12.0), (pos_x, pos_y), 2.2, color.alpha(0.55));
                p.rounded(Rect::new(pos_x - 2.2, pos_y - 2.2, 4.4, 4.4), 2.2, color);
            }
        }

        let mut draw_nodes = |list: &[&PortBinding], radius: f32, is_outer: bool| {
            let n = list.len().max(1) as f32;
            let col = if is_outer { amber } else { green };
            for (i, b) in list.iter().enumerate() {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / n);
                let x = cx + a.cos() * radius;
                let y = cy + a.sin() * radius;
                let is_sel = sel_id == b.id;
                // 外部访问警示脉冲环
                if b.has_external_access {
                    let pulse = (now_s * 1.5) % 1.0;
                    p.circle((x, y), 10.0 + pulse * 12.0, 1.8, red_c.alpha(0.65 * (1.0 - pulse)));
                    p.circle((x, y), 10.5, 1.8, red_c);
                }
                if is_sel {
                    p.circle((x, y), 11.5, 2.0, accent);
                }
                let nr = 5.8;
                p.rounded(Rect::new(x - nr, y - nr, nr * 2.0, nr * 2.0), nr, col);
                let lx = cx + a.cos() * (radius + 18.0) - 14.0;
                let ly = cy + a.sin() * (radius + 17.0) - 5.0;
                p.text(Font::mono(10.0), (lx.max(6.0).min(split_x - 44.0), ly.max(6.0).min(h - 15.0)), b.port.to_string(), if b.has_external_access { red_c } else { fg_c });
            }
        };
        draw_nodes(&locals, r1, false);
        draw_nodes(&lans, r2, true);

        let core_r = 21.0;
        p.rounded(Rect::new(cx - core_r, cy - core_r, core_r * 2.0, core_r * 2.0), core_r, accent);
        p.text(Font::mono(11.0), (cx - 10.0, cy - 5.5), "Mac", Color::hex(0x111827));

        // 右侧吞吐波形
        p.line((split_x, 12.0), (split_x, h - 12.0), 1.0, track_c);
        let gx = split_x + 20.0;
        let gw = (w - gx - 18.0).max(80.0);
        let gy_top = 36.0;
        let gh = (h - gy_top - 26.0).max(50.0);
        let bottom_y = gy_top + gh;
        for frac in [0.0f32, 0.5, 1.0] {
            let yy = bottom_y - gh * frac;
            p.line((gx, yy), (gx + gw, yy), 1.0, track_c.alpha(0.7));
        }
        let peak = hist_rx.iter().chain(hist_tx.iter()).copied().fold(1024.0f32, f32::max) * 1.15;
        if hist_rx.len() >= 2 {
            let mut poly = Path::new();
            poly.move_to(gx, bottom_y);
            let step = gw / (hist_rx.len() - 1) as f32;
            for (i, &v) in hist_rx.iter().enumerate() {
                poly.line_to(gx + i as f32 * step, bottom_y - (v / peak).clamp(0.0, 1.0) * gh);
            }
            poly.line_to(gx + gw, bottom_y);
            poly.close();
            p.fill_path(&poly, FillRule::NonZero, green.alpha(0.16));
            for i in 1..hist_rx.len() {
                let x1 = gx + (i - 1) as f32 * step; let x2 = gx + i as f32 * step;
                let y1 = bottom_y - (hist_rx[i - 1] / peak).clamp(0.0, 1.0) * gh;
                let y2 = bottom_y - (hist_rx[i] / peak).clamp(0.0, 1.0) * gh;
                p.line((x1, y1), (x2, y2), 1.8, green);
            }
        }
        if hist_tx.len() >= 2 {
            let step = gw / (hist_tx.len() - 1) as f32;
            for i in 1..hist_tx.len() {
                let x1 = gx + (i - 1) as f32 * step; let x2 = gx + i as f32 * step;
                let y1 = bottom_y - (hist_tx[i - 1] / peak).clamp(0.0, 1.0) * gh;
                let y2 = bottom_y - (hist_tx[i] / peak).clamp(0.0, 1.0) * gh;
                p.line((x1, y1), (x2, y2), 1.8, accent);
            }
        }
    });

    // 鼠标点击选择节点定位详情
    {
        let w = map_resp.rect().w.max(200.0);
        let h = map_resp.rect().h.max(200.0);
        let cx = w * 0.64 * 0.5;
        let cy = h * 0.52;
        let mut hit: Option<String> = None;
        let mut locals: Vec<&PortBinding> = Vec::new();
        let mut lans: Vec<&PortBinding> = Vec::new();
        for b in &topo {
            if b.exposed_lan || b.has_external_access { lans.push(b); } else { locals.push(b); }
        }
        for (list, r) in [(&locals, 48.0f32), (&lans, 88.0f32)] {
            let n = list.len().max(1) as f32;
            for (i, b) in list.iter().enumerate() {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / n);
                let nx = cx + a.cos() * r; let ny = cy + a.sin() * r;
                if let Some((mx, my)) = ui.pointer() {
                    if ((mx - map_resp.rect().x - nx).hypot(my - map_resp.rect().y - ny)) < 13.0 {
                        hit = Some(b.id.clone());
                    }
                }
            }
        }
        if map_resp.hovered() && hit.is_some() {
            ui.set_cursor(cpui::CursorIcon::Pointer);
        }
        if map_resp.clicked() {
            if let Some(h) = hit {
                app.port_map_selected = h.clone();
                // 点击星图节点同时把搜索设为该端口并展开该端口详情
                if let Some(b) = topo.iter().find(|b| b.id == h) {
                    app.port_search = b.port.to_string();
                }
            }
        }
    }
}

fn draw_port_detail_block(app: &mut FxClearApp, ui: &mut Ui<'_>, b: &PortBinding) {
    let b = b.clone();
    let mut term_pid = None;
    let mut kill_pid = None;
    let mut jump_app: Option<String> = None;
    let mut open_dir: Option<String> = None;
    let mut toast_copy: Option<String> = None;

    // 端口主卡片
    ui.column().w_fill().bordered().rounded(6).p(10).gap(7).children(|ui| {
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

        // 每个占用进程详情
        for p in &b.processes {
            ui.column().w_fill().bg_muted().rounded(6).p(8).gap(5).children(|ui| {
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
    if let Some(pid) = term_pid { app.exec_signal_process(pid, false); app.start_port_refresh(true); }
    if let Some(pid) = kill_pid {
        app.port_pending_kill = Some((pid, b.port));
    }
    if let Some((pid, port_no)) = app.port_pending_kill {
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
            app.port_pending_kill = None;
            app.toasts.push((format!("已向 PID {} 发送强制结束信号", pid), 1));
            app.start_port_refresh(true);
        }
        if ui.dialog_dismissed("fxclear_port_kill_confirm") {
            app.port_pending_kill = None;
        }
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
