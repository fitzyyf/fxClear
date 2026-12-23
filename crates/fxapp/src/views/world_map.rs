//! 端口页全球地图绘制：经纬度网格、大陆轮廓、本机公网位置高亮脉冲波纹（纯 Rust 矢量绘制，离线可用）。

use cpui::{Color, ColorStop, FillRule, Font, GradientShape, Path, Rect};
use fxcore::world_map_data::WORLD_LAND_RINGS;

pub const MAP_ASPECT_RATIO: f32 = 2.0; // 等距圆柱投影纵横比 2:1

/// 在给定画布 (w, h) 内居中放入一块 2:1 比例的世界地图矩形，返回 (mx, my, mw, mh)
pub fn map_fit_rect(w: f32, h: f32, pad: f32) -> (f32, f32, f32, f32) {
    let avail_w = (w - pad * 2.0).max(20.0);
    let avail_h = (h - pad * 2.0).max(20.0);
    let mut mw = avail_w;
    let mut mh = mw / MAP_ASPECT_RATIO;
    if mh > avail_h {
        mh = avail_h;
        mw = mh * MAP_ASPECT_RATIO;
    }
    ((w - mw) * 0.5, (h - mh) * 0.5, mw, mh)
}

pub fn project_into_map(lon: f64, lat: f64, mx: f32, my: f32, mw: f32, mh: f32) -> (f32, f32) {
    let x = mx + (((lon + 180.0) / 360.0).clamp(0.0, 1.0) as f32) * mw;
    let y = my + (((90.0 - lat) / 180.0).clamp(0.0, 1.0) as f32) * mh;
    (x, y)
}

/// 计算三层声呐扩散波纹：返回 [(半径, 透明度)]（alpha 在 [0, 1] 之间，随扩散柔和衰减）
pub fn pulse_rings(elapsed_secs: f32, max_radius: f32, period_secs: f32) -> Vec<(f32, f32)> {
    let period = period_secs.max(0.3);
    let mut out = Vec::with_capacity(3);
    for k in 0..3 {
        let phase = ((elapsed_secs / period) + (k as f32) / 3.0).fract();
        let radius = 6.0 + phase * max_radius;
        let alpha = (1.0 - phase).powi(2) * 0.72;
        out.push((radius, alpha));
    }
    out
}


/// 画布上的暖色萤光微粒（位置/半径/透明度均为确定纯函数，便于测试边界）
pub struct WarmMote {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub alpha: f32,
}

fn mhash(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    x
}

pub fn warm_map_motes(t: f32, count: usize, w: f32, h: f32) -> Vec<WarmMote> {
    let mut out = Vec::with_capacity(count);
    if w <= 0.0 || h <= 0.0 {
        return out;
    }
    for i in 0..count {
        let s1 = mhash(0xA1B2C3 + i as u64 * 7919);
        let s2 = mhash(s1 ^ (i as u64 * 104729));
        let u1 = ((s1 >> 11) & 0xFFFF) as f32 / 65535.0;
        let u2 = ((s2 >> 11) & 0xFFFF) as f32 / 65535.0;
        // 缓慢向右上方漂浮，循环回卷，始终在画布内
        let x = (u1 * w + t * (4.0 + u2 * 6.0)).rem_euclid(w);
        let y = (u2 * h - t * (3.0 + u1 * 4.0)).rem_euclid(h);
        let phase = (t * (0.6 + u1 * 0.6) + u2 * 6.28).sin();
        let alpha = 0.14 + 0.24 * (phase * 0.5 + 0.5);
        let r = 1.0 + u1 * 1.3;
        out.push(WarmMote { x, y, r, alpha });
    }
    out
}

/// 绘制柔和的径向暖光光晕（GPU 渐变，零发光粒子开销）
pub fn paint_warm_glow(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, radius: f32, color: Color, strength: f32) {
    if radius <= 1.0 || strength <= 0.001 {
        return;
    }
    p.fill_gradient(
        Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
        radius,
        GradientShape::Radial,
        &[
            ColorStop::new(color.alpha(strength), 0.0),
            ColorStop::new(color.alpha(strength * 0.45), 0.45),
            ColorStop::new(color.alpha(0.0), 1.0),
        ],
    );
}

/// 绘制世界地图底图（经纬网格 + 大陆填充 + 海岸线描边）
pub fn paint_world_map_base(
    p: &mut cpui::Painter<'_>,
    mx: f32, my: f32, mw: f32, mh: f32,
    land_fill: Color, coast_stroke: Color, grid_c: Color,
    draw_graticule: bool,
) {
    if draw_graticule {
        // 经线（每 30° 一条）与纬线（每 30° 一条，赤道加亮一点）
        for lon in [-150.0f32, -120.0, -90.0, -60.0, -30.0, 0.0, 30.0, 60.0, 90.0, 120.0, 150.0] {
            let (x, _) = project_into_map(lon as f64, 0.0, mx, my, mw, mh);
            p.line((x, my), (x, my + mh), 0.7, grid_c);
        }
        for lat in [-60.0f32, -30.0, 0.0, 30.0, 60.0] {
            let (_, y) = project_into_map(0.0, lat as f64, mx, my, mw, mh);
            p.line((mx, y), (mx + mw, y), if lat == 0.0 { 1.1 } else { 0.7 }, grid_c);
        }
    }

    // 绘制大陆多边形填充与海岸线描边
    for ring in WORLD_LAND_RINGS {
        if ring.len() < 3 {
            continue;
        }
        let mut poly = Path::new();
        let (sx, sy) = project_into_map(ring[0].0 as f64, ring[0].1 as f64, mx, my, mw, mh);
        poly.move_to(sx, sy);
        for &(lon, lat) in &ring[1..] {
            let (x, y) = project_into_map(lon as f64, lat as f64, mx, my, mw, mh);
            poly.line_to(x, y);
        }
        poly.close();
        p.fill_path(&poly, FillRule::NonZero, land_fill);
        for i in 0..ring.len() {
            let &(l1, la1) = &ring[i];
            let &(l2, la2) = &ring[(i + 1) % ring.len()];
            let (x1, y1) = project_into_map(l1 as f64, la1 as f64, mx, my, mw, mh);
            let (x2, y2) = project_into_map(l2 as f64, la2 as f64, mx, my, mw, mh);
            p.line((x1, y1), (x2, y2), 0.9, coast_stroke);
        }
    }
}


/// 计算信标标签框在画布内的精确矩形（与 paint_location_beacon 绘制共用同一算法，供胶囊避让使用）
pub fn beacon_label_rect(lon: f64, lat: f64, mx: f32, my: f32, mw: f32, mh: f32, label_width_px: f32) -> (f32, f32, f32, f32) {
    let (px, py) = project_into_map(lon, lat, mx, my, mw, mh);
    let bh = 24.0f32;
    let tw = label_width_px + 20.0;
    let mut bx = if px > mx + mw * 0.6 { px - tw - 22.0 } else { px + 22.0 };
    let mut by = py - bh * 0.5;
    if mw >= tw + 20.0 && mh >= bh + 12.0 {
        bx = bx.max(mx + 4.0).min((mx + mw - tw - 4.0).max(mx + 4.0));
        by = by.max(my + 4.0).min((my + mh - bh - 4.0).max(my + 4.0));
    }
    (bx, by, tw, bh)
}

/// 在世界地图上绘制本机公网 IP 位置高亮脉冲点与标签框（label_ascii 仅使用 ASCII 字符防 canvas 字体方框）
pub fn paint_location_beacon(
    p: &mut cpui::Painter<'_>,
    mx: f32, my: f32, mw: f32, mh: f32,
    lon: f64, lat: f64,
    elapsed_secs: f32, animate: bool,
    accent: Color, warm_gold: Color, label_box_bg: Color, label_text_c: Color,
    label_ascii: &str,
) {
    let (px, py) = project_into_map(lon, lat, mx, my, mw, mh);
    let t = if animate { elapsed_secs } else { 0.4 };

    // 外层声呐扩散圆环（高亮闪烁扩散）
    for (r, a) in pulse_rings(t, 42.0, 1.9) {
        p.circle((px, py), r, 1.8, accent.alpha(a));
    }

    // 闪烁脉动主光点：外发光 + 暖金亮核
    let blink = 0.65 + 0.35 * (t * 4.8).sin();
    let glow_r = 13.0 * blink + 4.0;
    p.rounded(Rect::new(px - glow_r, py - glow_r, glow_r * 2.0, glow_r * 2.0), glow_r, accent.alpha(0.22 * blink));
    let core_r = 5.2 + 1.4 * blink;
    p.rounded(Rect::new(px - core_r, py - core_r, core_r * 2.0, core_r * 2.0), core_r, warm_gold);
    p.circle((px, py), core_r + 2.5, 1.4, accent.alpha(0.9));

    // 标签框：若经度偏东（如中国、日本、澳洲）放在圆点左侧，避免超出画布右边缘
    let clean: String = label_ascii.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(32).collect();
    let tw = p.measure(Font::mono(11.0), &clean) + 20.0;
    let bh = 24.0;
    if mw < tw + 20.0 || mh < bh + 12.0 { return; }
    let (bx, by, _, _) = beacon_label_rect(lon, lat, mx, my, mw, mh, p.measure(Font::mono(11.0), &clean));

    // 引线连接圆点与标签
    let anchor_x = if bx < px { bx + tw } else { bx };
    p.line((px, py), (anchor_x, by + bh * 0.5), 1.2, accent.alpha(0.85));

    p.rounded(Rect::new(bx, by, tw, bh), 5.0, label_box_bg);
    p.rounded(Rect::new(bx, by, 3.0, bh), 1.5, accent);
    p.text(Font::mono(11.0), (bx + 10.0, by + 6.0), &clean, label_text_c);
}


/// 端口胶囊标签矩形（包含像素包围盒与连线锚点）
#[derive(Debug, Clone, PartialEq)]
pub struct PortPillLayout {
    pub id: String,
    pub cx: f32,  // 胶囊中心 x（相对画布）
    pub cy: f32,  // 胶囊中心 y（相对画布）
    pub w: f32,
    pub h: f32,
}

impl PortPillLayout {
    pub fn left(&self) -> f32 { self.cx - self.w * 0.5 }
    pub fn right(&self) -> f32 { self.cx + self.w * 0.5 }
    pub fn top(&self) -> f32 { self.cy - self.h * 0.5 }
    pub fn bottom(&self) -> f32 { self.cy + self.h * 0.5 }

    pub fn overlaps_rect(&self, r: (f32, f32, f32, f32), pad: f32) -> bool {
        self.left() < r.0 + r.2 + pad && self.right() > r.0 - pad
            && self.top() < r.1 + r.3 + pad && self.bottom() > r.1 - pad
    }

    #[cfg(test)]
    pub fn overlaps_pill(&self, o: &PortPillLayout, pad: f32) -> bool {
        self.left() < o.right() + pad && self.right() > o.left() - pad
            && self.top() < o.bottom() + pad && self.bottom() > o.top() - pad
    }
}

/// 端口胶囊防重叠槽位播种 + 局部松弛布局（绘制与点击命中共用）
pub fn layout_port_pills(
    ports: &[(String, u16, bool)], // (id, port_no, is_selected)
    anchor: (f32, f32),            // 本机信标在画布上的坐标
    avoid_huds: &[(f32, f32, f32, f32)], // 禁入矩形 (x, y, w, h)
    w: f32, h: f32,
) -> Vec<PortPillLayout> {
    if w < 100.0 || h < 80.0 || ports.is_empty() {
        return Vec::new();
    }
    let n = ports.len();
    let pill_w = 62.0f32;
    let pill_h = 23.0f32;
    let hud_pad = 6.0f32;
    let pill_gap = 4.0f32;
    let margin_x = pill_w * 0.5 + 8.0;
    let margin_y = pill_h * 0.5 + 8.0;

    let mut candidates: Vec<(f32, f32, f32)> = Vec::new();
    let mut gy = margin_y;
    while gy <= h - margin_y + 0.1 {
        let mut gx = margin_x;
        while gx <= w - margin_x + 0.1 {
            let pill = PortPillLayout { id: String::new(), cx: gx, cy: gy, w: pill_w, h: pill_h };
            let hit_hud = avoid_huds.iter().any(|r| pill.overlaps_rect(*r, hud_pad));
            let dx = gx - anchor.0;
            let dy = gy - anchor.1;
            let hit_anchor = (dx * dx + dy * dy).sqrt() < 38.0;
            if !hit_hud && !hit_anchor {
                let dist = (dx * dx + dy * dy).sqrt();
                let score = dist + (gy / h) * 24.0;
                candidates.push((gx, gy, score));
            }
            gx += 24.0;
        }
        gy += 20.0;
    }
    candidates.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));

    let mut chosen: Vec<(f32, f32)> = Vec::with_capacity(n);
    for (gx, gy, _) in &candidates {
        if chosen.len() >= n { break; }
        let mut ok = true;
        for &(cx, cy) in &chosen {
            if (cx - gx).abs() < pill_w + pill_gap && (cy - gy).abs() < pill_h + pill_gap {
                ok = false;
                break;
            }
        }
        if ok {
            chosen.push((*gx, *gy));
        }
    }
    for &(gx, gy, _) in &candidates {
        if chosen.len() >= n { break; }
        if !chosen.iter().any(|(cx, cy)| (*cx - gx).abs() < 1.0 && (*cy - gy).abs() < 1.0) {
            chosen.push((gx, gy));
        }
    }

    for _ in 0..12 {
        for i in 0..chosen.len() {
            let mut fx = 0.0;
            let mut fy = 0.0;
            for j in 0..chosen.len() {
                if i == j { continue; }
                let dx = chosen[i].0 - chosen[j].0;
                let dy = chosen[i].1 - chosen[j].1;
                let d2 = dx * dx + dy * dy;
                if d2 > 1.0 && d2 < 110.0 * 110.0 {
                    let inv = 1.0 / d2;
                    fx += dx * inv * 180.0;
                    fy += dy * inv * 180.0;
                }
            }
            let ax = (anchor.0 - chosen[i].0) * 0.012;
            let ay = (anchor.1 - chosen[i].1) * 0.012;
            let nx = (chosen[i].0 + (fx + ax).clamp(-5.0, 5.0)).max(margin_x).min((w - margin_x).max(margin_x));
            let ny = (chosen[i].1 + (fy + ay).clamp(-4.0, 4.0)).max(margin_y).min((h - margin_y).max(margin_y));
            let test_p = PortPillLayout { id: String::new(), cx: nx, cy: ny, w: pill_w, h: pill_h };
            let coll_hud = avoid_huds.iter().any(|r| test_p.overlaps_rect(*r, hud_pad));
            let coll_other = chosen.iter().enumerate().any(|(j, &(ox, oy))| {
                j != i && (ox - nx).abs() < pill_w + 1.0 && (oy - ny).abs() < pill_h + 1.0
            });
            let coll_anchor = ((nx - anchor.0).powi(2) + (ny - anchor.1).powi(2)).sqrt() < 38.0;
            if !coll_hud && !coll_other && !coll_anchor {
                chosen[i] = (nx, ny);
            }
        }
    }

    ports.iter().zip(chosen.into_iter()).map(|((id, _, _), (cx, cy))| {
        PortPillLayout { id: id.clone(), cx, cy, w: pill_w, h: pill_h }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_rect_and_pulses_respect_bounds() {
        let (mx, my, mw, mh) = map_fit_rect(600.0, 240.0, 10.0);
        assert!(mx >= 0.0 && my >= 0.0);
        assert!((mw / mh - 2.0).abs() < 0.01);
        assert!(mx + mw <= 600.0 && my + mh <= 240.0);

        let rings = pulse_rings(1.2, 40.0, 1.9);
        assert_eq!(rings.len(), 3);
        for (r, a) in rings {
            assert!(r >= 6.0 && r <= 46.0);
            assert!(a >= 0.0 && a <= 0.72);
        }
    }
}

/// 二次贝塞尔曲线插值点（用于绘制跨太平洋代理跳转弧线与流动数据包）
pub fn bezier_point(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    (u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0,
     u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1)
}

#[cfg(test)]
mod orbit_tests {
    use super::*;

    #[test]
    fn bezier_math_is_consistent() {
        let mid = bezier_point((0.0, 0.0), (50.0, -100.0), (100.0, 0.0), 0.5);
        assert!((mid.0 - 50.0).abs() < 1e-3 && (mid.1 + 50.0).abs() < 1e-3);
    }
}

#[cfg(test)]
mod pill_layout_tests {
    use super::*;

    #[test]
    fn forty_port_pills_never_overlap_or_hit_hud_or_go_out_of_canvas() {
        let avoid = vec![(10.0, 10.0, 310.0, 205.0), (w_right_hud(), 10.0, 180.0, 120.0)];
        for n_ports in [1usize, 8, 20, 40] {
            let ports: Vec<(String, u16, bool)> = (0..n_ports).map(|i| (format!("p{}", i), 3000 + i as u16, false)).collect();
            let anchor = (520.0, 95.0); // 信标在圣何塞附近（上方中部，贴近左上 HUD）
            let lays = layout_port_pills(&ports, anchor, &avoid, 980.0, 310.0);
            assert_eq!(lays.len(), n_ports);
            for (i, p) in lays.iter().enumerate() {
                assert!(p.left() >= 6.0 && p.right() <= 980.0 - 5.0, "胶囊 {} 左/右越界: {:?}", i, p);
                assert!(p.top() >= 6.0 && p.bottom() <= 310.0 - 5.0, "胶囊 {} 上/下越界: {:?}", i, p);
                for r in &avoid {
                    assert!(!p.overlaps_rect(*r, 1.0), "胶囊 {} 压住了 HUD 禁入矩形: {:?}", i, p);
                }
                for q in &lays[i + 1..] {
                    assert!(!p.overlaps_pill(q, 1.0), "两个胶囊互相重叠了！p={:?} q={:?}", p, q);
                }
            }
        }
    }

    #[test]
    fn pills_never_cover_the_beacon_ip_label_box() {
        let label_rect = beacon_label_rect(-121.89, 37.33, 6.0, 6.0, 980.0, 310.0, 210.0);
        let avoid = vec![(10.0, 10.0, 318.0, 196.0), label_rect];
        let anchor = (200.0, 95.0);
        let ports: Vec<(String, u16, bool)> = (0..20).map(|i| (format!("p{}", i), 3000 + i as u16, false)).collect();
        let lays = layout_port_pills(&ports, anchor, &avoid, 980.0, 310.0);
        for p in &lays {
            assert!(!p.overlaps_rect(label_rect, 1.0), "端口胶囊压住了信标 IP 标签框！p={:?} label={:?}", p, label_rect);
        }
    }

    fn w_right_hud() -> f32 { 980.0 - 10.0 - 180.0 }
}


#[cfg(test)]
mod mote_tests {
    use super::*;

    #[test]
    fn motes_always_stay_in_bounds_and_soft_alpha() {
        for t in [0.0f32, 1.5, 33.0, 500.0] {
            let ms = warm_map_motes(t, 20, 800.0, 300.0);
            assert_eq!(ms.len(), 20);
            for m in &ms {
                assert!(m.x >= 0.0 && m.x <= 800.0 && m.y >= 0.0 && m.y <= 300.0);
                assert!(m.alpha >= 0.1 && m.alpha <= 0.4, "萤光透明度必须柔和: {}", m.alpha);
            }
        }
    }
}
