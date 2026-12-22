use std::time::Duration;

use cpui::{Color, FillRule, Font, Path, Rect, Sizing, Ui};
use fxcore::network_flow::format_throughput;
use fxcore::port_mgr::PortBinding;

use crate::state::{FlowParticle, FxClearApp};

const COMMON_PORTS: [(u16, &str); 10] = [
    (3000, "3000"), (5173, "5173"), (8000, "8000"), (8080, "8080"), (8888, "8888"),
    (3306, "MySQL"), (5432, "PG"), (6379, "Redis"), (27017, "Mongo"), (22, "SSH"),
];

pub fn render_ports_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.ports_started && !app.ports_loading {
        app.start_port_refresh(true);
    }
    if app.port_auto || true {
        // 动画期间持续 30fps 帧率重绘（粒子推进），端口列表本身每 5 秒自动刷新一次
        ui.request_repaint_after(Duration::from_millis(33));
        let due = app.last_port_refresh.map(|t| t.elapsed() >= Duration::from_secs(5)).unwrap_or(true);
        if due && !app.ports_loading {
            app.start_port_refresh(false);
        }
    }

    ensure_flow_sampler(app);

    // 收取最新采样速率
    if let Some(rx) = &app.flow_rx {
        while let Ok((r, t)) = rx.try_recv() {
            app.flow_monitor.push_sample(r, t);
        }
    }

    ui.column().w_fill().h_fill().px(20).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.text("端口网络星图").font_bold().text_size(18);
            ui.row().gap(10).items_center().children(|ui| {
                let mut pauto = app.port_auto;
                ui.switch(&mut pauto, "列表自动刷新");
                if pauto != app.port_auto { app.port_auto = pauto; }
                if ui.button("刷新").small().outline().disabled(app.ports_loading).clicked() {
                    app.start_port_refresh(true);
                }
            });
        });

        // ===== 实时吞吐仪表条（UI 文字组件渲染中文，清晰无乱码） =====
        ui.row().w_fill().bordered().rounded(6).px(14).py(8).items_center().gap(20).children(|ui| {
            ui.row().gap(6).items_center().children(|ui| {
                ui.badge("下行接收 ↓").success();
                ui.text(format_throughput(app.flow_monitor.rx_bps)).font_bold().text_size(18).mono();
            });
            ui.row().gap(6).items_center().children(|ui| {
                ui.badge("上行发送 ↑").primary();
                ui.text(format_throughput(app.flow_monitor.tx_bps)).font_bold().text_size(18).mono();
            });
            ui.vertical_separator();
            let map_lan_n = app.ports.iter().filter(|b| b.exposed_lan).count();
            ui.text(format!("绿流 = 数据流入本机 · 蓝紫流 = 本机向外发送 · 光圈大小反映流量强度")).text_sm().muted().w_fill();
            ui.text(format!("局域网开放节点：{} 个", map_lan_n)).text_sm().muted();
        });

        // 过滤栏
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut app.port_search).placeholder("输入端口（如 3000）或程序名（如 node）…").icon(cpui::IconName::Search).w_fill();
            ui.tabs(&mut app.port_listen_tab, &[(0usize, "全部连接"), (1, "仅监听中")]);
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
            ui.checkbox(&mut lan_only, "只看局域网开放端口");
            if lan_only != app.port_only_lan { app.port_only_lan = lan_only; }
        });

        // ===== 主画布：左侧端口流量拓扑 + 右侧实时吞吐波形 =====
        draw_network_flow_canvas(app, ui);

        // 选中端口详情卡片
        if !app.port_map_selected.is_empty() {
            if let Some(b) = app.ports.iter().find(|b| b.id == app.port_map_selected).cloned() {
                draw_port_detail_card(app, ui, &b);
            }
        }

        // ===== 下方匹配端口紧凑列表 =====
        let q = app.port_search.trim().to_lowercase();
        let port_exact: Option<u16> = q.parse::<u16>().ok();
        let filtered: Vec<PortBinding> = app.ports.iter().filter(|b| {
            if app.port_only_lan && !b.exposed_lan { return false; }
            if q.is_empty() { return true; }
            if port_exact == Some(b.port) { return true; }
            if b.port.to_string().contains(&q) { return true; }
            b.processes.iter().any(|p| p.name.to_lowercase().contains(&q) || p.command.to_lowercase().contains(&q) || p.exe_path.to_lowercase().contains(&q))
        }).cloned().collect();

        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.text(format!("端口明细列表（{} 项）", filtered.len())).font_semibold().text_sm();
            if !app.port_map_selected.is_empty() {
                if ui.button("清除星图选中").small().ghost().clicked() {
                    app.port_map_selected.clear();
                }
            }
        });

        ui.column().w_fill().h_fill().bordered().rounded(6).children(|ui| {
            ui.scroll().w_fill().h_fill().px(8).children(|ui| {
                for b in filtered.iter().take(100) {
                    draw_port_compact_row(app, ui, b);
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

/// 伪随机（确定性无外部依赖）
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

fn draw_network_flow_canvas(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    // 取前 26 个监听/绑定节点用于拓扑绘制（避免过密），优先局域网开放与常用端口
    let mut topo: Vec<PortBinding> = app.ports.iter().filter(|b| b.state == "LISTEN" || b.proto == "UDP").cloned().collect();
    topo.sort_by(|a, b| {
        let score = |p: u16| if [80, 443, 3000, 5000, 5173, 7000, 7890, 8000, 8080, 8888, 3306, 5432, 6379, 23001].contains(&p) { 1 } else { 0 };
        score(b.port).cmp(&score(a.port)).then(a.port.cmp(&b.port))
    });
    topo.truncate(26);

    let now_s = ui.elapsed().as_secs_f32();
    let dt = (now_s - app.flow_last_elapsed).clamp(0.0, 0.08);
    app.flow_last_elapsed = now_s;
    let dt = if dt <= 0.0 { 0.033 } else { dt };

    let rx_bps = app.flow_monitor.rx_bps;
    let tx_bps = app.flow_monitor.tx_bps;

    // ===== 推进粒子运动与生成新粒子 =====
    let mut seed_base = (now_s * 1000.0) as u64 + 7;

    let rx_rate = (3.0 + (rx_bps / (1024.0 * 1024.0)) * 5.0).min(90.0) as f32;
    let tx_rate = (2.0 + (tx_bps / (1024.0 * 1024.0)) * 5.0).min(60.0) as f32;
    app.flow_spawn_rx_accum += rx_rate * dt;
    app.flow_spawn_tx_accum += tx_rate * dt;

    while app.flow_spawn_rx_accum >= 1.0 {
        app.flow_spawn_rx_accum -= 1.0;
        let spd = ((0.32 + (rx_bps / (1024.0 * 1024.0)).min(40.0) * 0.025) * (0.85 + next_rand_fn(&mut seed_base) as f64 * 0.3)) as f32;
        if !topo.is_empty() {
            let idx = (next_rand_fn(&mut seed_base) * topo.len() as f32).floor() as usize % topo.len();
            app.flow_particles.push(FlowParticle {
                port_id: topo[idx].id.clone(),
                progress: 0.0,
                inbound: true,
                speed: spd,
                lane: (next_rand_fn(&mut seed_base) - 0.5) * 8.0,
            });
        }
    }
    while app.flow_spawn_tx_accum >= 1.0 {
        app.flow_spawn_tx_accum -= 1.0;
        let spd = ((0.30 + (tx_bps / (1024.0 * 1024.0)).min(40.0) * 0.025) * (0.85 + next_rand_fn(&mut seed_base) as f64 * 0.3)) as f32;
        if !topo.is_empty() {
            let idx = (next_rand_fn(&mut seed_base) * topo.len() as f32).floor() as usize % topo.len();
            app.flow_particles.push(FlowParticle {
                port_id: topo[idx].id.clone(),
                progress: 0.0,
                inbound: false,
                speed: spd,
                lane: (next_rand_fn(&mut seed_base) - 0.5) * 8.0,
            });
        }
    }

    for p in &mut app.flow_particles {
        p.progress += dt * p.speed;
    }
    let valid_ids: std::collections::HashSet<&str> = topo.iter().map(|t| t.id.as_str()).collect();
    app.flow_particles.retain(|p| p.progress < 1.0 && valid_ids.contains(p.port_id.as_str()));
    if app.flow_particles.len() > 600 {
        let excess = app.flow_particles.len() - 600;
        app.flow_particles.drain(0..excess);
    }

    // 预先计算节点在画布上的几何坐标（在 paint 闭包外算好，供绘制与鼠标命中共同使用）
    // 注意 cx, cy 是相对 canvas 左上角的坐标，这里按标准设计比例在 paint 内也按同一公式换算
    let sel_id = app.port_map_selected.clone();
    let particles_snapshot = app.flow_particles.clone();
    let hist_rx: Vec<f32> = app.flow_monitor.history_rx.iter().copied().collect();
    let hist_tx: Vec<f32> = app.flow_monitor.history_tx.iter().copied().collect();

    let map_h = 350.0;
    let topo_paint = topo.clone();
    let map_resp = ui.canvas(Sizing::FILL, map_h).track_pointer().paint(move |p| {
        let (w, h) = p.size();
        // 左侧拓扑区域：中心位于画布宽度的 32%
        let split_x = w * 0.62;
        let cx = split_x * 0.5;
        let cy = h * 0.51;
        let r1 = 62.0;
        let r2 = 122.0;

        let t = *p.theme();
        let bg_panel = t.surface;
        let track_c = t.border;
        let accent = t.accent;
        let fg_c = t.foreground;
        let muted_fg = t.muted_foreground;
        let green = Color::hex(0xB5E8B0);
        let amber = t.warning;

        // 面板底
        p.rounded(Rect::new(0.0, 0.0, w, h), 6.0, bg_panel);

        // 左侧圆环轨道
        p.circle((cx, cy), r1, 1.0, track_c);
        p.circle((cx, cy), r2, 1.0, track_c);
        // 外层一圈细刻度环（缓慢呼吸感）
        p.circle((cx, cy), r2 + 26.0, 0.8, track_c.alpha(0.5));

        // 分组节点位置
        let mut locals: Vec<&PortBinding> = Vec::new();
        let mut lans: Vec<&PortBinding> = Vec::new();
        for b in &topo_paint {
            if b.exposed_lan { lans.push(b); } else { locals.push(b); }
        }

        let mut node_pos: std::collections::HashMap<String, (f32, f32)> = std::collections::HashMap::new();
        for (list, radius) in [(&locals, r1), (&lans, r2)] {
            let n = list.len().max(1) as f32;
            for (i, b) in list.iter().enumerate() {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / n);
                let nx = cx + a.cos() * radius;
                let ny = cy + a.sin() * radius;
                node_pos.insert(b.id.clone(), (nx, ny));

                // 画轨道基线（承载流光）
                p.line((cx, cy), (nx, ny), 1.0, track_c.alpha(0.85));
            }
        }

        // ===== 绘制流动粒子（带拖尾的光点） =====
        for part in &particles_snapshot {
            if let Some(&(nx, ny)) = node_pos.get(&part.port_id) {
                // 计算轨道单位向量与法向偏移
                let dx = nx - cx;
                let dy = ny - cy;
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let ux = dx / len;
                let uy = dy / len;
                let px = -uy; // 法向 X
                let py = ux;  // 法向 Y

                let progress_t = part.progress.clamp(0.0, 1.0);
                let frac = if part.inbound { progress_t } else { 1.0 - progress_t };
                // inbound 从节点 -> 中心：位置在节点 frac 比例处
                let pos_x = nx * (1.0 - frac) + cx * frac + px * part.lane;
                let pos_y = ny * (1.0 - frac) + cy * frac + py * part.lane;

                // 拖尾起点沿运动反方向延伸
                let dir_sign = if part.inbound { 1.0 } else { -1.0 }; // 运动方向单位向量
                let _mvx = (cx - nx) / len * dir_sign;
                let _mvy = (cy - ny) / len * dir_sign;
                // 调整方向：inbound 运动方向为 (cx - nx)，frac 增大从 nx 走向 cx，方向即 (cx - nx)/len
                let mvx2 = (cx - nx) / len * (if part.inbound { 1.0 } else { -1.0 });
                let mvy2 = (cy - ny) / len * (if part.inbound { 1.0 } else { -1.0 });
                

                let tail_len = 15.0;
                let color = if part.inbound { green } else { accent };
                // 两段渐隐拖尾
                p.line((pos_x - mvx2 * tail_len, pos_y - mvy2 * tail_len), (pos_x - mvx2 * 5.0, pos_y - mvy2 * 5.0), 2.0, color.alpha(0.22));
                p.line((pos_x - mvx2 * 5.0, pos_y - mvy2 * 5.0), (pos_x, pos_y), 2.6, color.alpha(0.65));
                // 核心亮粒
                p.rounded(Rect::new(pos_x - 2.5, pos_y - 2.5, 5.0, 5.0), 2.5, color);
            }
        }

        // ===== 绘制节点与呼吸光圈 =====
        let mut draw_nodes = |list: &[&PortBinding], radius: f32, is_lan: bool| {
            let n = list.len().max(1) as f32;
            let col = if is_lan { amber } else { green };
            for (i, b) in list.iter().enumerate() {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / n);
                let x = cx + a.cos() * radius;
                let y = cy + a.sin() * radius;
                let is_sel = sel_id == b.id;

                // 呼吸扩散光圈（相位错开）
                let phase = (now_s * 0.45 + (i as f32) * 0.17) % 1.0;
                let ring_r = 9.0 + phase * 16.0;
                p.circle((x, y), ring_r, 1.0, col.alpha((1.0 - phase) * 0.32));

                if is_sel {
                    p.circle((x, y), 12.5, 2.0, accent);
                }
                // 实心节点圆点
                let nr = if is_lan { 7.0 } else { 6.0 };
                p.rounded(Rect::new(x - nr, y - nr, nr * 2.0, nr * 2.0), nr, col);
                // 中心白芯亮点
                p.rounded(Rect::new(x - 2.0, y - 2.0, 4.0, 4.0), 2.0, bg_panel);

                // 端口号标签
                let lx = cx + a.cos() * (radius + 22.0) - 15.0;
                let ly = cy + a.sin() * (radius + 20.0) - 5.0;
                let lx_c = lx.max(8.0).min(split_x - 52.0);
                let ly_c = ly.max(8.0).min(h - 18.0);
                p.text(Font::mono(10.5), (lx_c, ly_c), b.port.to_string(), if is_sel { accent } else { fg_c });
            }
        };
        draw_nodes(&locals, r1, false);
        draw_nodes(&lans, r2, true);

        // ===== 中心 Mac 核心枢纽（带旋转能量环） =====
        let core_r = 27.0;
        // 旋转刻度弧（8 段）
        for k in 0..8 {
            let base_a = now_s * 0.6 + (k as f32) * (std::f32::consts::TAU / 8.0);
            let a1 = base_a;
            let a2 = base_a + 0.35;
            p.line((cx + a1.cos() * 36.0, cy + a1.sin() * 36.0), (cx + a2.cos() * 36.0, cy + a2.sin() * 36.0), 2.2, accent.alpha(0.7));
        }
        p.circle((cx, cy), 32.0, 1.0, accent.alpha(0.25));
        p.rounded(Rect::new(cx - core_r, cy - core_r, core_r * 2.0, core_r * 2.0), core_r, accent);
        p.text(Font::mono(12.0), (cx - 11.0, cy - 6.0), "Mac", Color::hex(0x111827));

        // 分隔竖线（拓扑区与波形区之间）
        p.line((split_x, 14.0), (split_x, h - 14.0), 1.0, track_c);

        // ===== 右侧：60 秒实时吞吐波形面积图 =====
        let gx = split_x + 24.0;
        let gw = (w - gx - 22.0).max(80.0);
        let gy_top = 52.0;
        let gh = (h - gy_top - 34.0).max(60.0);
        let bottom_y = gy_top + gh;

        // 网格横线与基线
        for frac in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
            let yy = bottom_y - gh * frac;
            p.line((gx, yy), (gx + gw, yy), 1.0, track_c.alpha(0.7));
        }

        let peak_rx = hist_rx.iter().cloned().fold(1024.0f32, f32::max).max(rx_bps as f32) * 1.15;
        let peak_tx = hist_tx.iter().cloned().fold(1024.0f32, f32::max).max(tx_bps as f32) * 1.15;
        let peak = peak_rx.max(peak_tx).max(1024.0);

        // 峰值标注文字（英文单位）
        let peak_label = if peak >= 1048576.0 { format!("peak {:.1} MB/s", peak / 1048576.0) } else { format!("peak {:.0} KB/s", peak / 1024.0) };
        p.text(Font::mono(10.5), (gx, 18.0), peak_label, muted_fg);
        p.text(Font::mono(10.5), (gx + gw * 0.55, 18.0), "RX / TX last 60s", muted_fg);

        // 下行填充多边形面积
        if hist_rx.len() >= 2 {
            let mut poly = Path::new();
            poly.move_to(gx, bottom_y);
            let step = gw / (hist_rx.len() - 1) as f32;
            for (i, &v) in hist_rx.iter().enumerate() {
                let x = gx + i as f32 * step;
                let y = bottom_y - (v / peak).clamp(0.0, 1.0) * gh;
                poly.line_to(x, y);
            }
            poly.line_to(gx + gw, bottom_y);
            poly.close();
            p.fill_path(&poly, FillRule::NonZero, green.alpha(0.16));

            // 下行顶线
            for i in 1..hist_rx.len() {
                let x1 = gx + (i - 1) as f32 * step;
                let x2 = gx + i as f32 * step;
                let y1 = bottom_y - (hist_rx[i - 1] / peak).clamp(0.0, 1.0) * gh;
                let y2 = bottom_y - (hist_rx[i] / peak).clamp(0.0, 1.0) * gh;
                p.line((x1, y1), (x2, y2), 1.8, green);
            }
        }
        // 上行折线
        if hist_tx.len() >= 2 {
            let step = gw / (hist_tx.len() - 1) as f32;
            for i in 1..hist_tx.len() {
                let x1 = gx + (i - 1) as f32 * step;
                let x2 = gx + i as f32 * step;
                let y1 = bottom_y - (hist_tx[i - 1] / peak).clamp(0.0, 1.0) * gh;
                let y2 = bottom_y - (hist_tx[i] / peak).clamp(0.0, 1.0) * gh;
                p.line((x1, y1), (x2, y2), 1.8, accent);
            }
        }

        let _ = fg_c;
            });

    // 画布外底部中文图例（避免 canvas 内 Font::ui 中文字形方框）
    ui.row().w_fill().justify_between().px(6).children(|ui| {
        ui.text("左图：端口星图拓扑（点击节点查看详情）　·　右图：实时网络吞吐波形").text_sm().muted();
        ui.row().gap(14).children(|ui| {
            ui.text("━━ 绿色面积：接收 (RX)").text_sm().muted();
            ui.text("━━ 蓝紫线：发送 (TX)").text_sm().muted();
        });
    });

    // 鼠标命中检测与画布点击选择节点
    {
        let w = map_resp.rect().w.max(200.0);
        let h = map_resp.rect().h.max(200.0);
        let split_x = w * 0.62;
        let cx = split_x * 0.5;
        let cy = h * 0.51;
        let mut locals: Vec<&PortBinding> = Vec::new();
        let mut lans: Vec<&PortBinding> = Vec::new();
        for b in &topo {
            if b.exposed_lan { lans.push(b); } else { locals.push(b); }
        }
        let mut hit_port: Option<String> = None;
        let mut hit_pos: Option<(f32, f32)> = None;
        for (list, r) in [(&locals, 62.0f32), (&lans, 122.0f32)] {
            let n = list.len().max(1) as f32;
            for (i, b) in list.iter().enumerate() {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * (std::f32::consts::TAU / n);
                let nx = cx + a.cos() * r;
                let ny = cy + a.sin() * r;
                if let Some((mx, my)) = ui.pointer() {
                    let lx = mx - map_resp.rect().x;
                    let ly = my - map_resp.rect().y;
                    if (lx - nx).hypot(ly - ny) < 14.0 {
                        hit_port = Some(b.id.clone());
                        hit_pos = Some((nx, ny));
                    }
                }
            }
        }
        let _ = hit_pos;
        let _ = app.port_map_hover_idx;
        if map_resp.hovered() && hit_port.is_some() {
            ui.set_cursor(cpui::CursorIcon::Pointer);
        }
        if map_resp.clicked() {
            if let Some(pid) = hit_port {
                app.port_map_selected = pid;
            }
        }
    }
}

fn draw_port_detail_card(app: &mut FxClearApp, ui: &mut Ui<'_>, b: &PortBinding) {
    let b = b.clone();
    let mut term_pid = None;
    let mut kill_pid = None;
    let mut jump_app: Option<String> = None;

    ui.column().w_fill().bordered().rounded(6).p(10).gap(5).children(|ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(format!(":{}  {}", b.port, b.proto)).font_bold().text_size(15).mono();
            if b.exposed_lan {
                ui.badge("对局域网开放").warning();
            } else {
                ui.badge("仅本机").success();
            }
            ui.text(format!("绑定 {}", b.addr)).text_sm().muted().mono().w_fill();
            if ui.button("关闭详情").small().ghost().clicked() {
                app.port_map_selected.clear();
            }
        });
        for p in &b.processes {
            ui.row().w_fill().gap(8).items_center().py(3).children(|ui| {
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(format!("{}（PID {} · 用户 {}）", p.name, p.pid, p.user)).font_medium().text_sm().w_fill();
                    ui.text(&p.command).text_sm().mono().muted().w_fill().truncate().tooltip(&p.command);
                });
                if p.protected {
                    ui.text("系统保护").text_sm().muted();
                } else {
                    if ui.button("优雅退出").small().outline().clicked() { term_pid = Some(p.pid); }
                    if ui.button("强制结束").small().danger().clicked() { kill_pid = Some(p.pid); }
                    if p.app_bundle.is_some() {
                        if ui.button("卸载软件").small().ghost().clicked() {
                            jump_app = p.app_bundle.clone();
                        }
                    }
                }
            });
        }
    });

    if let Some(pid) = term_pid { app.exec_signal_process(pid, false); app.start_port_refresh(true); }
    if let Some(pid) = kill_pid {
        app.confirm_port_kill = Some((pid, true, b.port.to_string()));
        ui.open_dialog("fxclear_port_kill");
    }
    if let Some(a) = jump_app { app.open_app_uninstall_by_path(&a); }

    if ui.alert_dialog("fxclear_port_kill", format!("强制结束占用 :{} 的进程（PID {}）？", b.port, app.confirm_port_kill.as_ref().map(|x| x.0).unwrap_or(0)))
        .description("向该进程发送 SIGKILL 立即终止，未保存数据可能丢失。")
        .cancel("取消")
        .confirm("强制结束")
        .danger()
        .confirmed()
    {
        if let Some((pid, _, _)) = app.confirm_port_kill.take() {
            app.exec_signal_process(pid, true);
            app.start_port_refresh(true);
        }
    }
    if ui.dialog_dismissed("fxclear_port_kill") {
        app.confirm_port_kill = None;
    }
}

fn draw_port_compact_row(app: &mut FxClearApp, ui: &mut Ui<'_>, b: &PortBinding) {
    let b = b.clone();
    let mut do_term = None;
    let mut do_kill = None;

    ui.column().w_fill().py(7).gap(3).children(|ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(format!(":{}", b.port)).font_bold().mono().text_size(14).w(72);
            ui.badge(&b.proto).primary();
            if b.exposed_lan { ui.badge("局域网开放").warning(); } else { ui.badge("仅本机").success(); }
            ui.text(format!("绑定 {}", b.addr)).text_sm().muted().mono().w_fill().truncate();
        });
        for p in &b.processes {
            ui.row().w_fill().pl(12).gap(8).items_center().children(|ui| {
                ui.column().w_fill().gap(1).children(|ui| {
                    ui.text(format!("{}  (PID {})", p.name, p.pid)).text_sm().font_medium().w_fill().truncate();
                    ui.text(&p.command).text_sm().mono().muted().truncate();
                });
                if p.protected {
                    ui.text("系统保护").text_sm().muted();
                } else {
                    if ui.button("退出").small().ghost().clicked() { do_term = Some(p.pid); }
                    if ui.button("结束").small().danger().clicked() { do_kill = Some(p.pid); }
                }
            });
        }
    });
    hairline(ui);

    if let Some(pid) = do_term { app.exec_signal_process(pid, false); app.start_port_refresh(true); }
    if let Some(pid) = do_kill {
        app.confirm_port_kill = Some((pid, true, b.port.to_string()));
        ui.open_dialog("fxclear_port_kill_list");
    }
    if let Some((pid, _, _)) = app.confirm_port_kill.clone() {
        if ui.alert_dialog("fxclear_port_kill_list", format!("强制结束进程 PID {pid}？"))
            .cancel("取消").confirm("强制结束").danger().confirmed()
        {
            app.confirm_port_kill = None;
            app.exec_signal_process(pid, true);
            app.start_port_refresh(true);
        }
    }
    if ui.dialog_dismissed("fxclear_port_kill_list") {
        app.confirm_port_kill = None;
    }
}

fn hairline(ui: &mut Ui<'_>) {
    let c = ui.theme().border;
    ui.row().w_fill().h(1).bg(c).children(|_| {});
}
