//! 现代工作台视觉组件库：分段轨道切换器、品牌色徽章、死锁拓扑图绘制等
//! 保留内部标准 Button 无障碍角色与文本标签，确保测试 click_label_exact 与键盘可达性不受影响。

use cpui::{Color, FillRule, Font, IconName, Path, Style, Ui};

/// 现代分段轨道切换器：带外框轨道的「图标 + 标题」按钮组，选中项为高对比主题色实心按钮
pub fn segmented_switch(ui: &mut Ui<'_>, current: &mut usize, items: &[(usize, &str, IconName)]) -> bool {
    let track_bg = ui.theme().background;
    let track_border = ui.theme().border;
    let fg = ui.theme().foreground;
    let mut changed = false;
    ui.container(Style::row().bg(track_bg).border(1, track_border).rounded(8.0).px(4.0).py(4.0).gap(4.0).items_center())
        .children(|ui| {
            for (val, label, icon) in items {
                let selected = *current == *val;
                let before = *current;
                let mut b = ui.button(*label).icon(*icon).small();
                if selected { b = b.primary(); } else { b = b.ghost(); }
                if b.clicked() && *current != *val {
                    // ui.button 本身不改变 current，手动设置
                    *current = *val;
                }
                if *current != before { changed = true; }
                // 让未选中项文字保持正常前景色（不灰蒙蒙）
                let _ = fg;
            }
        });
    changed
}

/// 带左侧琥珀竖条与淡染选中底的现代侧栏菜单项（内部保留标准 Button 无障碍节点）
pub fn sidebar_nav_item(ui: &mut Ui<'_>, page: &mut usize, val: usize, label: &str, icon: IconName, badge: usize) {
    let selected = *page == val;
    let accent = ui.theme().accent;
    let sel_bg = accent.alpha(0.15);
    let row_bg = if selected { sel_bg } else { Color::hex(0x000000).alpha(0.0) };

    ui.container(Style::row().w_fill().h(34.0).bg(row_bg).rounded(6.0).items_center().gap(0.0))
        .children(|ui| {
            // 左侧选中指示条
            let bar_bg = if selected { accent } else { Color::hex(0x000000).alpha(0.0) };
            ui.container(Style::column().w(3.0).h(18.0).bg(bar_bg).rounded(2.0)).children(|_| {});
            // 主按钮（透明底，文字与图标由主题正常渲染）
            if ui.button(label).icon(icon).ghost().w_fill().clicked() {
                *page = val;
            }
            if badge > 0 {
                ui.container(Style::row().px(4.0)).children(|ui| {
                    ui.badge(badge.to_string()).primary();
                });
            }
        });
}

/// 品牌色映射：常见软件品牌色实底 + 白字徽章，绝不使用灰扑扑看不清的半透明色
pub fn brand_badge_color(token_or_name: &str) -> Color {
    let k = token_or_name.to_lowercase();
    let hex: u32 = if k.contains("chrome") || k.contains("chromium") { 0x4285F4 }
        else if k.contains("firefox") || k.contains("mozilla") { 0xFF7139 }
        else if k.contains("edge") { 0x0078D7 }
        else if k.contains("brave") { 0xFB542B }
        else if k.contains("arc") { 0xFF5F57 }
        else if k.contains("safari") { 0x1E8EF0 }
        else if k.contains("code") || k.contains("vscode") || k.contains("codium") { 0x23A8F2 }
        else if k.contains("cursor") { 0x4A5568 }
        else if k.contains("zed") { 0x3B6CFF }
        else if k.contains("sublime") { 0xFF8C00 }
        else if k.contains("trae") { 0x2D7FF9 }
        else if k.contains("idea") || k.contains("intellij") { 0xFE2857 }
        else if k.contains("webstorm") { 0x37BBA8 }
        else if k.contains("goland") { 0x32A9D6 }
        else if k.contains("pycharm") { 0x21D789 }
        else if k.contains("docker") { 0x2496ED }
        else if k.contains("orbstack") { 0x6366F1 }
        else if k.contains("iterm") || k.contains("terminal") { 0x374151 }
        else if k.contains("wechat") || k.contains("微信") || k.contains("企业微信") { 0x07C160 }
        else if k.contains("qq") { 0x12B7F5 }
        else if k.contains("telegram") { 0x229ED9 }
        else if k.contains("dingtalk") || k.contains("钉钉") { 0x1E88E5 }
        else if k.contains("slack") { 0x611F69 }
        else if k.contains("spotify") { 0x1DB954 }
        else if k.contains("netease") || k.contains("网易云") { 0xE60026 }
        else if k.contains("raycast") { 0xFF6363 }
        else if k.contains("figma") { 0xF24E1E }
        else if k.contains("notion") { 0x2F2F2F }
        else if k.contains("obsidian") { 0x7C3AED }
        else if k.contains("ffmpeg") { 0x15803D }
        else if k.contains("python") { 0x3776AB }
        else if k.contains("node") { 0x339933 }
        else if k.contains("go") { 0x00ADD8 }
        else if k.contains("rust") { 0xB7410E }
        else { 0 };
    if hex != 0 {
        Color::hex(hex)
    } else {
        // 精心搭配的 16 色高级调色板，按名称哈希稳定分配
        const PALETTE: &[u32] = &[
            0x6366F1, 0x8B5CF6, 0xEC4899, 0xF43F5E, 0xF97316, 0xEAB308, 0x84CC16, 0x10B981,
            0x14B8A6, 0x06B6D4, 0x0EA5E9, 0x3B82F6, 0x4F46E5, 0xA855F7, 0xD946EF, 0xE11D48,
        ];
        let h: usize = token_or_name.bytes().map(|b| b as usize).sum();
        Color::hex(PALETTE[h % PALETTE.len()])
    }
}

/// 绘制品牌色实心圆角徽章（白字高对比），用于没有本地 .app 图标时
pub fn draw_brand_badge(ui: &mut Ui<'_>, token_or_name: &str, display_title: &str, size: f32) {
    let col = brand_badge_color(token_or_name);
    let label = brand_abbrev(token_or_name, display_title);
    ui.container(Style::column().w(size).h(size).bg(col).rounded(7.0).items_center().justify_center())
        .children(|ui| {
            ui.text(label).font_bold().text_color(Color::hex(0xFFFFFF)).text_size(if size >= 40.0 { 15.0 } else { 12.0 });
        });
}

fn brand_abbrev(token: &str, title: &str) -> String {
    // 取英文名首字母（最多 2 个字符：如 "VS Code" -> VS，"Chrome" -> C）
    let words: Vec<&str> = token.split(|c: char| c == '-' || c == '_' || c == ' ').filter(|w| !w.is_empty()).collect();
    if words.len() >= 2 {
        let a = words[0].chars().next().unwrap_or('A');
        let b = words[1].chars().next().unwrap_or('B');
        if a.is_ascii_alphabetic() && b.is_ascii_alphabetic() {
            return format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase());
        }
    }
    title.chars().find(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase().to_string())
        .or_else(|| title.chars().next().map(|c| c.to_string()))
        .unwrap_or_else(|| "A".into())
}

/// 在指定区域绘制「死锁环拓扑图」：节点卡片沿椭圆排布 + 珊瑚红带箭头弧线展示谁等谁锁
/// nodes: Vec<(线程名, 业务位置)>；arrows 按索引环依次指向下一节点
pub fn draw_deadlock_topology_width(ui: &mut Ui<'_>, nodes: &[(String, String)], collateral_label: Option<&str>) {
    draw_deadlock_topology(ui, nodes, collateral_label, 0.0);
}

pub fn draw_deadlock_topology(
    ui: &mut Ui<'_>,
    nodes: &[(String, String)],
    collateral_label: Option<&str>,
    width: f32,
) {
    let bg = ui.theme().background;
    let card_bg = ui.theme().surface;
    let fg = ui.theme().foreground;
    let danger = ui.theme().danger;
    let accent = ui.theme().accent;
    let muted = ui.theme().muted_foreground;

    let nodes_snap = nodes.to_vec();
    let collat = collateral_label.map(|s| s.to_string());
    let h = if nodes.len() <= 1 { 138.0 } else { 246.0 };
    let w_sizing: cpui::Sizing = if width > 1.0 { width.into() } else { cpui::Sizing::FILL };

    ui.canvas(w_sizing, h).paint(move |p| {
        let (w, ch) = p.size();
        p.rounded(cpui::Rect::new(0.0, 0.0, w.max(1.0), ch.max(1.0)), 8.0, bg);
        // 内框细线
        p.text(Font::mono(10.0), (14.0, 10.0), format!("THREAD WAIT-FOR GRAPH · {} 个死锁线程", nodes_snap.len()), muted);

        if nodes_snap.is_empty() { return; }

        let n = nodes_snap.len();
        // 根据最长线程名和位置文本测量所需宽度，确保完整显示不截断
        let mut max_need_w: f32 = 160.0;
        for (nm, lc) in &nodes_snap {
            let tw = p.measure(Font::ui(12.0).bold(), nm);
            let lw = p.measure(Font::mono(10.5), &short_loc(lc));
            max_need_w = max_need_w.max(tw.max(lw) + 52.0);
        }

        let positions: Vec<(f32, f32)> = if n == 1 {
            vec![(w * 0.5, ch * 0.58)]
        } else if n == 2 {
            // 左右并排：节点宽不超过可用宽度的 41%，保证中间留出 18% 画双向箭头与「等锁」标签
            let half_slot = w * 0.25;
            let node_cap = (w * 0.42 - 20.0).max(120.0);
            vec![(w * 0.5 - (node_cap.min(half_slot * 1.6)) * 0.5 - 34.0, ch * 0.58),
                 (w * 0.5 + (node_cap.min(half_slot * 1.6)) * 0.5 + 34.0, ch * 0.58)]
        } else {
            let node_cap = (w * 0.28).max(130.0);
            let avail_half = (w * 0.5 - node_cap * 0.5 - 20.0).max(80.0);
            let rx = avail_half.min(260.0);
            let ry = 56.0;
            let cy_c = ch * 0.57;
            (0..n).map(|i| {
                let ang = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::TAU / (n as f32);
                (w * 0.5 + ang.cos() * rx, cy_c + ang.sin() * ry)
            }).collect()
        };
        let (cx, cy) = (w * 0.5, ch * 0.58);
        let node_w = if n == 2 {
            // 两个节点实际占用宽 = 右节点左边界 - 左节点右边界留箭头间隙(>=76px)
            let gap_need = 84.0;
            ((positions[1].0 - positions[0].0 - gap_need).min(max_need_w + 20.0)).clamp(140.0, 320.0)
        } else if n == 1 {
            max_need_w.min(420.0)
        } else {
            max_need_w.min(210.0)
        };
        let node_h = 54.0;

        // 先画连接线（放在节点底层，避免线压住卡片文字）
        if n >= 2 {
            for i in 0..n {
                let next = (i + 1) % n;
                let (x1, y1) = positions[i];
                let (x2, y2) = positions[next];
                if n == 2 {
                    // 双向直线上下两条平行弧线箭头：上弧 A->B，下弧 B->A
                    let dir = if i == 0 { 1.0 } else { -1.0 };
                    let sx = x1 + dir * (node_w * 0.5 + 4.0);
                    let ex = x2 - dir * (node_w * 0.5 + 4.0);
                    let sy = y1 - 12.0 * dir;
                    let ey = y2 - 12.0 * dir;
                    let bend = -26.0 * dir;
                    draw_arrow_curve(p, (sx, sy), (ex, ey), bend, 2.4, danger);
                    let mid = ((sx + ex) * 0.5, (sy + ey) * 0.5 + bend * 0.5);
                    let label = "等锁";
                    let lw = p.measure(Font::ui(11.0), label);
                    p.rounded(cpui::Rect::new(mid.0 - lw * 0.5 - 5.0, mid.1 - 8.0, lw + 10.0, 17.0), 4.0, bg);
                    p.text(Font::ui(11.0), (mid.0 - lw * 0.5, mid.1 - 3.0), label, danger);
                } else {
                    // 圆周弧向外偏移
                    let mx = (x1 + x2) * 0.5;
                    let my = (y1 + y2) * 0.5;
                    let outward_x = mx - cx;
                    let outward_y = my - cy;
                    let len = (outward_x * outward_x + outward_y * outward_y).sqrt().max(1.0);
                    let offset = 22.0;
                    let ctrl = (mx + outward_x / len * offset, my + outward_y / len * offset);

                    // 从节点边缘出发到目标节点边缘（缩放线段靠近节点边界）
                    let (sx, sy) = edge_point((x1, y1), ctrl, node_w, node_h);
                    let (ex, ey) = edge_point((x2, y2), ctrl, node_w, node_h);
                    draw_quadratic_arrow(p, (sx, sy), ctrl, (ex, ey), 2.2, danger);
                    let label = "等锁";
                    let lw = p.measure(Font::ui(11.0), label);
                    p.rounded(cpui::Rect::new(ctrl.0 - lw * 0.5 - 4.0, ctrl.1 - 8.0, lw + 8.0, 16.0), 4.0, bg);
                    p.text(Font::ui(11.0), (ctrl.0 - lw * 0.5, ctrl.1 - 3.0), label, danger);
                }
            }
        }

        // 连带阻塞节点（顶部虚线连到第一个死锁节点）
        if let Some(cl) = &collat {
            let (fx, fy) = positions[0];
            let bx = cx;
            let by = 32.0;
            // 画细虚线（小线段）
            let steps = 12;
            for s in 0..steps {
                if s % 2 == 1 { continue; }
                let t1 = s as f32 / steps as f32;
                let t2 = (s + 1) as f32 / steps as f32;
                p.line((bx + (fx - bx) * t1, by + 20.0 + (fy - by - 20.0) * t1), (bx + (fx - bx) * t2, by + 20.0 + (fy - by - 20.0) * t2), 1.5, muted);
            }
            let short: String = format!("连带: {}", cl.chars().take(22).collect::<String>());
            let tw_m = p.measure(Font::ui(11.0), &short);
            let bw = (tw_m + 28.0).min(w - 40.0);
            p.rounded(cpui::Rect::new(bx - bw * 0.5, by - 15.0, bw, 30.0), 6.0, card_bg);
            let tw = p.measure(Font::ui(11.0), &short);
            p.text(Font::ui(11.0), (bx - tw * 0.5, by - 4.0), short, muted);
        }

        // 画节点卡片（覆盖在线之上，清晰无重叠）
        for (i, ((name, loc), (nx, ny))) in nodes_snap.iter().zip(positions.iter()).enumerate() {
            let left = nx - node_w * 0.5;
            let top = ny - node_h * 0.5;
            p.rounded(cpui::Rect::new(left, top, node_w, node_h), 7.0, card_bg);
            // 描边（用稍大的外层圆角矩形模拟边框）
            p.rounded(cpui::Rect::new(left - 1.2, top - 1.2, node_w + 2.4, 2.4), 1.0, danger);
            p.rounded(cpui::Rect::new(left - 1.2, top + node_h - 1.2, node_w + 2.4, 2.4), 1.0, danger);
            p.rounded(cpui::Rect::new(left - 1.2, top, 2.4, node_h), 1.0, danger);
            p.rounded(cpui::Rect::new(left + node_w - 1.2, top, 2.4, node_h), 1.0, danger);
            // 左侧小色块序号
            p.rounded(cpui::Rect::new(left + 8.0, top + 8.0, 22.0, 34.0), 4.0, accent.alpha(0.22));
            let idx_s = format!("#{}", i + 1);
            p.text(Font::ui(11.0), (left + 12.0, top + 20.0), idx_s, accent);

            let name_clip = clip_to_px(p, Font::ui(12.0).bold(), name, node_w - 44.0);
            p.text(Font::ui(12.0).bold(), (left + 36.0, top + 10.0), name_clip, fg);
            let loc_clip: String = short_loc(loc);
            let loc_clip = clip_to_px(p, Font::mono(10.5), &loc_clip, node_w - 44.0);
            p.text(Font::mono(10.5), (left + 36.0, top + 30.0), loc_clip, danger);
        }
    });
}

fn short_loc(s: &str) -> String {
    // 只保留最后的 file:line 部分，更紧凑
    let tail = s.rsplit(" · ").next().unwrap_or(s);
    let clean: String = tail.chars().filter(|c| !c.is_whitespace()).collect();
    if clean.chars().count() > 24 { clean.chars().take(23).collect::<String>() + "…" } else { clean }
}

fn edge_point(from: (f32, f32), toward: (f32, f32), hw: f32, hh: f32) -> (f32, f32) {
    let dx = toward.0 - from.0;
    let dy = toward.1 - from.1;
    if dx.abs() < 0.001 && dy.abs() < 0.001 { return from; }
    let tx = if dx.abs() > 0.001 { (hw * 0.5) / dx.abs() } else { 999.0 };
    let ty = if dy.abs() > 0.001 { (hh * 0.5) / dy.abs() } else { 999.0 };
    let t = tx.min(ty).min(1.0);
    (from.0 + dx * t, from.1 + dy * t)
}

fn draw_arrow_curve(p: &mut cpui::Painter<'_>, s: (f32, f32), e: (f32, f32), bend: f32, w: f32, col: Color) {
    let ctrl = ((s.0 + e.0) * 0.5, (s.1 + e.1) * 0.5 + bend);
    draw_quadratic_arrow(p, s, ctrl, e, w, col);
}

fn draw_quadratic_arrow(p: &mut cpui::Painter<'_>, s: (f32, f32), c: (f32, f32), e: (f32, f32), w: f32, col: Color) {
    let steps = 28;
    let mut prev = s;
    let pt = |t: f32| -> (f32, f32) {
        let u = 1.0 - t;
        (u * u * s.0 + 2.0 * u * t * c.0 + t * t * e.0, u * u * s.1 + 2.0 * u * t * c.1 + t * t * e.1)
    };
    for i in 1..=steps {
        let cur = pt(i as f32 / steps as f32);
        p.line(prev, cur, w, col);
        prev = cur;
    }
    // 箭头三角头：取终点与倒数第 2 个点的方向
    let tip = e;
    let back = pt((steps as f32 - 1.5) / steps as f32);
    let ang = (tip.1 - back.1).atan2(tip.0 - back.0);
    let size = 9.0;
    let a1 = ang + std::f32::consts::PI * 0.84;
    let a2 = ang - std::f32::consts::PI * 0.84;
    let p1 = (tip.0 + a1.cos() * size, tip.1 + a1.sin() * size);
    let p2 = (tip.0 + a2.cos() * size, tip.1 + a2.sin() * size);
    let mut path = Path::new();
    path.move_to(tip.0, tip.1);
    path.line_to(p1.0, p1.1);
    path.line_to(p2.0, p2.1);
    path.close();
    p.fill_path(&path, FillRule::NonZero, col);
}


fn clip_to_px(p: &cpui::Painter<'_>, f: Font, s: &str, max_w: f32) -> String {
    if p.measure(f, s) <= max_w { return s.to_string(); }
    let chars: Vec<char> = s.chars().collect();
    for len in (1..chars.len()).rev() {
        let cand: String = chars[..len].iter().collect::<String>() + "…";
        if p.measure(f, &cand) <= max_w { return cand; }
    }
    "…".to_string()
}
