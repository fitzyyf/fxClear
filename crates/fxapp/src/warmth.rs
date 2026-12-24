//! 温馨暖感动画模块：柔光祝福横幅、体积数字平滑滚动、侧栏呼吸灯、切页淡入。
//! 所有纯计算函数独立可测，所有循环动画在用户关闭「温馨动效」后 0 重绘开销。

use std::time::Instant;

use cpui::{Color, ColorStop, GradientShape, Path, Rect, Ui};

pub const CELEBRATION_DURATION_SECS: f32 = 5.5;
pub const PAGE_FADE_SECS: f32 = 0.26;

/// 温馨暖色调色板（取自 Tundra 暖金 / 嫩芽绿 / 柔紫，辅以奶油暖桃）
pub const WARM_GOLD: u32 = 0xF5D9A8;
pub const WARM_CREAM: u32 = 0xFBEBD3;
pub const WARM_PEACH: u32 = 0xF7C6B9;
pub const WARM_LAVENDER: u32 = 0xA5B4FC;
pub const WARM_MINT: u32 = 0xB5E8B0;

#[derive(Debug, Clone)]
pub struct CelebrationState {
    pub started_at: Instant,
    pub freed_bytes: u64,
    pub is_restore: bool,
    pub headline: String,
    pub warm_tip: String,
    pub seed: u64,
}

impl CelebrationState {
    pub fn new(freed_bytes: u64, is_restore: bool, seed: u64) -> Self {
        let (headline, warm_tip) = warm_message_for(freed_bytes, is_restore, seed);
        Self {
            started_at: Instant::now(),
            freed_bytes,
            is_restore,
            headline,
            warm_tip,
            seed,
        }
    }
}

// ==================== 纯数学与状态计算（确定性、可精确单元测试） ====================

pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn ease_out_back_soft(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c1 = 0.9;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

/// 呼吸曲线：在 [0.25, 1.0] 之间平滑起伏（正弦半波，永远不熄成 0）
pub fn breath(elapsed_secs: f32, period_secs: f32) -> f32 {
    let p = period_secs.max(0.1);
    let phase = (elapsed_secs / p) * std::f32::consts::TAU;
    0.625 + 0.375 * phase.sin() // sin 在 [-1,1] -> 结果落在 [0.25, 1.0]
}

/// 横幅生命周期：(opacity, y_offset, still_active)
/// 前 0.45s 缓出落下淡入 → 中段保持满不透明 → 最后 0.7s 柔和淡出消失
pub fn banner_visibility(elapsed_secs: f32, duration_secs: f32) -> (f32, f32, bool) {
    let d = duration_secs.max(1.0);
    if elapsed_secs >= d || elapsed_secs < 0.0 {
        return (0.0, 0.0, false);
    }
    let enter_t = (elapsed_secs / 0.45).clamp(0.0, 1.0);
    let enter_alpha = ease_out_cubic(enter_t);
    let dy = -12.0 * (1.0 - ease_out_back_soft(enter_t));

    let exit_start = d - 0.7;
    let exit_alpha = if elapsed_secs > exit_start {
        ((d - elapsed_secs) / 0.7).clamp(0.0, 1.0)
    } else {
        1.0
    };
    (enter_alpha * exit_alpha, dy, true)
}

/// 切页淡入进度：返回 0..1 的透明度；elapsed >= PAGE_FADE_SECS 时为 1.0
pub fn page_fade_alpha(elapsed_secs: f32) -> f32 {
    if elapsed_secs >= PAGE_FADE_SECS || elapsed_secs < 0.0 {
        return 1.0;
    }
    let t = ease_out_cubic(elapsed_secs / PAGE_FADE_SECS);
    0.25 + 0.75 * t
}

pub struct WarmParticle {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub alpha: f32,
    pub color: Color,
}

fn hash_u64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    x
}

/// 暖光微粒缓缓上浮：每颗粒子按各自周期正弦包络柔和出现与消散，不闪烁、不越界
pub fn warm_particles(elapsed_secs: f32, count: usize, seed: u64, w: f32, h: f32) -> Vec<WarmParticle> {
    let palette = [
        Color::hex(WARM_GOLD),
        Color::hex(WARM_CREAM),
        Color::hex(WARM_PEACH),
        Color::hex(WARM_LAVENDER),
        Color::hex(WARM_MINT),
    ];
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let s1 = hash_u64(seed.wrapping_add((i as u64).wrapping_mul(0x9E3779B97F4A7C15)));
        let s2 = hash_u64(s1 ^ 0x517cc1b727220a95);
        let s3 = hash_u64(s2 ^ 0x6eed0e9da4d94a4f);

        let u1 = ((s1 >> 11) & 0xFFFF) as f32 / 65535.0;
        let u2 = ((s2 >> 11) & 0xFFFF) as f32 / 65535.0;
        let u3 = ((s3 >> 11) & 0xFFFF) as f32 / 65535.0;

        // 让粒子更多出现在左侧图标周围与横幅中间偏左区域，右侧留干净给文字与关闭按钮
        let base_x = w * (0.04 + 0.72 * u1);
        let period = 2.6 + 2.2 * u2;
        let life = ((elapsed_secs + u3 * period) % period) / period;
        let y = h * 1.05 - life * (h * 1.12);
        let sway = (elapsed_secs * 1.1 + u3 * 6.0).sin() * 5.0;
        let x = base_x + sway;
        let radius = 1.5 + 2.2 * u2;
        let alpha = (std::f32::consts::PI * life).sin().max(0.0) * 0.52;
        let color = palette[(i as usize) % palette.len()];

        out.push(WarmParticle { x, y, radius, alpha, color });
    }
    out
}

/// 温馨文案库（根据释放体量与种子挑选，温柔不尴尬、不油腻）
pub fn warm_message_for(freed_bytes: u64, is_restore: bool, seed: u64) -> (String, String) {
    if is_restore {
        let tips = [
            "文件都已稳稳放回原处，就像从未离开过一样。",
            "重要的东西都回家了，安心工作吧。",
            "每个文件都记得自己的位置，已为你原样归位。",
        ];
        let t = tips[(seed as usize) % tips.len()];
        return ("安心归位".to_string(), t.to_string());
    }

    let mb = freed_bytes as f64 / 1_048_576.0;
    let amount_text = if freed_bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", freed_bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if freed_bytes >= 1024 * 1024 {
        format!("{:.1} MB", mb)
    } else {
        format!("{} KB", (freed_bytes / 1024).max(1))
    };

    let pairs: [(&str, &str); 6] = [
        ("电脑又轻快了一点", "腾出空间的同时，也给自己腾出一点好心情。"),
        ("清清爽爽，真好", "角落收拾干净了，坐下来喝口水休息一下吧。"),
        ("空间多出来啦", "桌面和心情都松快了，接下来继续顺顺利利。"),
        ("温柔整理完成", "感谢你把数字小窝打理得这么干净。"),
        ("轻松 +1", "少一点杂乱，多一点呼吸的空间。"),
        ("焕然一新的小角落", "干净的硬盘和清爽的心情最配啦。"),
    ];
    let idx = ((seed.wrapping_add(freed_bytes)) % pairs.len() as u64) as usize;
    let (title, tip) = pairs[idx];
    (format!("{} · 释放 {}", title, amount_text), tip.to_string())
}


// ==================== 常驻暖心陪伴组件 ====================

/// 当前本地小时（0~23，使用 libc localtime_r，不启动子进程）
pub fn local_hour_now() -> u32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as libc::time_t;
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm.tm_hour.clamp(0, 23) as u32
    }
}

/// 按时间段返回温暖问候语（纯函数，可精确测试边界）
pub fn greeting_for_hour(hour: u32) -> (&'static str, &'static str) {
    match hour % 24 {
        5..=10 => ("早安呀", "新的一天，清爽开始"),
        11..=13 => ("午安", "喝口水，歇一会儿"),
        14..=17 => ("下午好", "慢慢来，不着急"),
        18..=22 => ("晚上好", "辛苦一天啦"),
        _ => ("夜深啦", "还在忙呀，早休息"),
    }
}

/// 根据当前所在页面、时间段与轮换槽位生成温柔且贴合上下文的陪伴短语（确定性纯函数）
pub fn companion_tip(page: usize, hour: u32, clean_count: usize, slot: u64) -> String {
    let pool: &[&str] = match page {
        0 => &[
            "卸载软件时，藏得很深的配置也会帮你收干净",
            "把不用的软件请出去，电脑才能喘口气",
            "拖一个 App 进来，剩下的交给保险箱兜底",
        ],
        2 | 10 => &[
            "开发缓存攒多了像衣柜塞太满，清一清就透气了",
            "密钥和配置我替你看着呢，绝不会误删",
            "这些代码工具留下的旧包，很多都能安全清掉",
        ],
        16 => &[
            "不用的老工程别急着删源码，先把它闲置的依赖缓存收掉吧",
            "正在使用的工程我替你加锁保护啦，放心整理",
        ],
        17 => &[
            "内容一字不差才算重复，名字像不算数",
            "每组我都替你留好一份原件，永远勾不走它",
        ],
        15 => &[
            "想装什么新软件跟我说，我帮你从 Brew 市场淘回来",
            "精选目录里的每一款都在官方源实测过，放心装",
        ],
        14 => &[
            "谁在上传文件一看便知，保护隐私从知道开始",
            "刚传完跑掉的程序也会被留下来示众一会儿",
            "超过 1 MB/s 的大上传会用珊瑚红标出来提醒你",
        ],
        8 | 4 => &[
            "这些小窗户替你盯着网络来往呢",
            "开着代理时，我在地图上标出了你真正的去向",
            "看到 HTTP 端口点一下就能在浏览器打开试试",
            "每个端口背后是谁在运行，都写得明明白白",
        ],
        9 => &[
            "Git 历史里的大块头，清掉前先给你留好退路",
            "仓库瘦下来以后，拉代码都快轻快了",
        ],
        6 => &[
            if clean_count > 0 { "每一次整理都有记录，后悔了随时能找回来" } else { "还没动过手也没关系，随便翻翻看看" },
            "保险箱里的东西，一键就能送回原来的家",
        ],
        7 => &[
            "挑一个让你觉得舒服的颜色和字体吧",
            "暖光主题配大圆角，希望用起来心里软软的",
        ],
        13 => &[
            "聊天文字和缓存我分开保护，放心慢慢挑",
            "重要回忆优先走官方入口清理最稳妥",
        ],
        _ => &[
            "这里是你的数字小屋，我帮你照看角落里的灰尘",
            "整理不是冷冰冰的任务，是让东西各归其位",
            "放心动手，默认都是先放进可还原的保险箱",
            "今天也辛苦啦，有需要随时点我",
        ],
    };
    let base = pool[(slot as usize) % pool.len()];
    if hour >= 23 || hour < 5 {
        return format!("{}", base);
    }
    base.to_string()
}

/// 品牌 Logo：暖金渐变圆角方 + 一滴清澈的小水珠（呼应「澄净」）
pub fn draw_brand_logo(ui: &mut Ui<'_>) {
    ui.canvas(30, 30).paint(|p| {
        let warm_a = Color::hex(0xF6C177);
        let warm_b = Color::hex(0xE07A52);
        p.fill_gradient(
            Rect::new(0.0, 0.0, 30.0, 30.0),
            9.5,
            GradientShape::Linear(160.0),
            &[ColorStop::new(warm_a, 0.0), ColorStop::new(warm_b, 1.0)],
        );

        // 小水滴轮廓（顶部尖角 + 圆润底部）
        let mut drop = Path::new();
        drop.move_to(15.0, 6.2);
        drop.quad_to(20.5, 13.8, 21.2, 17.0);
        drop.quad_to(21.2, 23.4, 15.0, 23.4);
        drop.quad_to(8.8, 23.4, 8.8, 17.0);
        drop.quad_to(9.5, 13.8, 15.0, 6.2);
        drop.close();
        p.fill_path(&drop, cpui::FillRule::NonZero, Color::hex(0xFFF9F0));

        // 水滴内一点暖色高光弧线
        p.circle((12.6, 17.6), 1.7, 1.4, warm_b.alpha(0.55));
    });
}

/// 陪伴球：呼吸暖光光晕 + 柔亮内核 + 两颗慢慢环绕的小星尘（46x46）
pub fn draw_companion_orb(ui: &mut Ui<'_>, elapsed_secs: f32, animate: bool) {
    let t = if animate { elapsed_secs } else { 0.0 };
    let br = breath(t, 3.8);
    let accent = ui.theme().accent;
    ui.canvas(26, 26).paint(move |p| {
        let cx = 13.0;
        let cy = 13.0;
        let halo_r = 11.5 + 1.0 * br;
        p.fill_gradient(
            Rect::new(cx - halo_r, cy - halo_r, halo_r * 2.0, halo_r * 2.0),
            halo_r,
            GradientShape::Radial,
            &[
                ColorStop::new(accent.alpha(0.34 + 0.14 * br), 0.0),
                ColorStop::new(accent.alpha(0.12), 0.55),
                ColorStop::new(accent.alpha(0.0), 1.0),
            ],
        );
        let r_core = 5.8 + 0.5 * br;
        p.rounded(Rect::new(cx - r_core, cy - r_core, r_core * 2.0, r_core * 2.0), r_core, Color::hex(WARM_GOLD));
        let r_in = 3.4 + 0.3 * br;
        p.rounded(Rect::new(cx - r_in, cy - r_in, r_in * 2.0, r_in * 2.0), r_in, Color::hex(WARM_CREAM));
    });
}

// ==================== UI 绘制组件 ====================

/// 绘制柔光呼吸小太阳图标（36x36 画布）
pub fn draw_warm_sun(ui: &mut Ui<'_>, elapsed_secs: f32, animate: bool) {
    let t = if animate { elapsed_secs } else { 0.0 };
    let br = breath(t, 2.8);
    ui.canvas(36, 36).paint(move |p| {
        let cx = 18.0;
        let cy = 18.0;

        // 外层暖光晕（圆角矩形半径 = 半宽即完美圆）
        let r1 = 15.0 + 2.0 * br;
        p.rounded(Rect::new(cx - r1, cy - r1, r1 * 2.0, r1 * 2.0), r1, Color::hex(WARM_GOLD).alpha(0.09 + 0.05 * br));

        let r2 = 11.5 + 1.2 * br;
        p.rounded(Rect::new(cx - r2, cy - r2, r2 * 2.0, r2 * 2.0), r2, Color::hex(WARM_GOLD).alpha(0.16));

        // 主太阳圆
        let r_core = 6.8 + 0.6 * br;
        p.rounded(Rect::new(cx - r_core, cy - r_core, r_core * 2.0, r_core * 2.0), r_core, Color::hex(WARM_GOLD));

        // 四颗围绕缓慢旋转的柔光小星点
        for k in 0..4 {
            let angle = t * 0.7 + (k as f32) * (std::f32::consts::FRAC_PI_2);
            let orbit = 12.8 + 0.6 * br;
            let sx = cx + angle.cos() * orbit - 1.7;
            let sy = cy + angle.sin() * orbit - 1.7;
            let col = if k % 2 == 0 { Color::hex(WARM_CREAM) } else { Color::hex(WARM_PEACH) };
            p.rounded(Rect::new(sx, sy, 3.4, 3.4), 1.7, col.alpha(0.65));
        }
    });
}

/// 渲染温馨祝福横幅。返回 true 表示动画仍在进行需要保留，false 表示生命周期已结束可移除。
pub fn render_celebration_banner(ui: &mut Ui<'_>, c: &CelebrationState, animate: bool) -> bool {
    let elapsed = c.started_at.elapsed().as_secs_f32();
    let (alpha, dy, keep) = if animate {
        banner_visibility(elapsed, CELEBRATION_DURATION_SECS)
    } else {
        (1.0, 0.0, true)
    };

    if !keep {
        return false;
    }

    let mut close_clicked = false;
    // 外层容器承载整体透明度与上浮滑入位移；CPUI offset 同步参与 hit test，关闭按钮点击依然精确
    ui.column().w_fill().px(14).pt(10).opacity(alpha).offset(0.0, dy).children(|ui| {
        let surface_bg = ui.theme().surface;
        ui.column().w_fill().bordered().rounded_lg().p(12).bg(surface_bg).children(|ui| {
            ui.stack().w_fill().items_center().children(|ui| {
                // 第一层（底层）：暖光微粒画布，设置 pointer_events_none 绝不拦截按钮点击
                if animate {
                    let seed = c.seed;
                    ui.canvas(cpui::Sizing::FILL, 52).rounded(6).pointer_events_none().paint(move |p| {
                        let (w, h) = p.size();
                        for pt in warm_particles(elapsed, 18, seed, w, h) {
                            if pt.alpha > 0.01 {
                                p.rounded(Rect::new(pt.x - pt.radius, pt.y - pt.radius, pt.radius * 2.0, pt.radius * 2.0), pt.radius, pt.color.alpha(pt.alpha));
                            }
                        }
                    });
                }

                // 第二层（顶层）：前景内容行
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    draw_warm_sun(ui, elapsed, animate);

                    ui.column().w_fill().gap(3).children(|ui| {
                        ui.text(&c.headline).font_semibold().text_size(14);
                        if c.is_restore {
                            ui.badge("原样归位").success();
                        } else if c.freed_bytes >= 1024 * 1024 * 1024 {
                            ui.badge("超 1 GB 大解放").primary();
                        }
                        ui.text(&c.warm_tip).text_sm().muted().w_fill();
                    });

                    if ui.button("谢谢啦").small().ghost().clicked() {
                        close_clicked = true;
                    }
                });
            });
        });
    });

    if close_clicked {
        return false;
    }

    if animate {
        // 仅在横幅活跃期间 30fps 温和重绘，横幅结束后立即停止重绘
        ui.request_repaint_after(std::time::Duration::from_millis(33));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breath_stays_bounded_and_smooth() {
        let mut prev = breath(0.0, 4.5);
        for i in 1..2000 {
            let t = i as f32 * 0.02;
            let v = breath(t, 4.5);
            assert!(v >= 0.24 && v <= 1.001, "breath 越界: {}", v);
            assert!((v - prev).abs() < 0.05, "breath 突变不平滑: {} -> {}", prev, v);
            prev = v;
        }
    }

    #[test]
    fn banner_visibility_fades_in_holds_and_disappears() {
        let (a0, _, keep0) = banner_visibility(0.0, CELEBRATION_DURATION_SECS);
        assert!(keep0);
        assert!(a0.abs() < 0.001, "t=0 时透明度应为 0，实际 {}", a0);

        let (amid, _, keep_mid) = banner_visibility(2.0, CELEBRATION_DURATION_SECS);
        assert!(keep_mid && (amid - 1.0).abs() < 1e-4, "中段透明度必须为 1");

        let (_, _, keep_end) = banner_visibility(CELEBRATION_DURATION_SECS + 0.1, CELEBRATION_DURATION_SECS);
        assert!(!keep_end, "生命周期结束后必须返回 false 以便移除横幅并停止重绘");
    }

    #[test]
    fn particles_stay_in_bounds_with_valid_alpha() {
        for step in 0..120 {
            let t = step as f32 * 0.05;
            let ps = warm_particles(t, 18, 12345, 900.0, 54.0);
            assert_eq!(ps.len(), 18);
            for p in &ps {
                assert!(p.x.is_finite() && p.y.is_finite() && p.alpha.is_finite());
                assert!(p.x >= 0.0 && p.x <= 900.0, "粒子 x 越界: {}", p.x);
                assert!(p.y >= -5.0 && p.y <= 58.0, "粒子 y 越界: {}", p.y);
                assert!(p.alpha >= 0.0 && p.alpha <= 0.6, "粒子透明度应在 [0, 0.6]，实际 {}", p.alpha);
            }
        }
    }

    #[test]
    fn messages_are_warm_and_contain_size() {
        let (h, tip) = warm_message_for(512 * 1024 * 1024, false, 7);
        assert!(h.contains("MB") || h.contains("GB"));
        assert!(!tip.is_empty());

        let (rh, rtip) = warm_message_for(0, true, 3);
        assert!(rh.contains("安心"));
        assert!(rtip.contains("原处") || rtip.contains("回家") || rtip.contains("位置"));
    }
}


#[cfg(test)]
mod companion_tests {
    use super::*;

    #[test]
    fn greeting_covers_all_24_hours_and_tips_nonempty() {
        for h in 0..24u32 {
            let (g, sub) = greeting_for_hour(h);
            assert!(!g.is_empty() && !sub.is_empty(), "小时 {} 问候不能为空", h);
            assert!(g.chars().count() <= 8, "问候标题保持简短可爱");
        }
        assert_eq!(greeting_for_hour(8).0, "早安呀");
        assert_eq!(greeting_for_hour(2).0, "夜深啦");
        for page in 0..=13usize {
            for slot in 0..6u64 {
                let tip = companion_tip(page, 20, 3, slot);
                assert!(!tip.is_empty() && tip.chars().count() <= 32, "陪伴短语简洁有温度: {}", tip);
            }
        }
    }

    #[test]
    fn local_hour_in_range() {
        assert!(local_hour_now() < 24);
    }
}
