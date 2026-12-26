//! 「管家首页」——澄净的产品门面（场景管家模型）。
//!
//! 产品理念：打开澄净不是面对 16 个分散工具，而是先看到一个懂你电脑的「温柔小帮手」：
//! - 空闲时：大圆环展示真实磁盘水位（已用/可用），右侧展示正在后台默默干活的守护状态。
//! - 点「开始全面体检」：不跳页，原地圆环变身旋转彗星体检环，实时滚动发现体积，6 类图标星球依次点亮。
//! - 体检完成：圆环变身空间组成环，下方浮出 3 张「大白话建议卡」（安全缓存一键入保险箱 / 卸载残留去核对 / 闲置大件按需挑）。
//! - 全程数据来自 `app.scan_hub` 真实扫描结果与 `app` 真实守护状态，零假数据；清理走统一 `PendingExec` 确认弹窗与保险箱。

use std::time::Instant;

use cpui::{Color, ColorStop, Font, GradientShape, IconName, LineCap, Path, Rect, StrokeStyle, Ui};
use fxcore::models::{format_bytes, RemovalMode};
use fxcore::scan_hub::{build_clean_plan, ScanCategory, ScanEntry};

use crate::state::FxClearApp;
use crate::worker::{ExecKind, PendingExec};
use crate::views::kit::{hue_on, icon_tile};

fn clock_secs() -> f32 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f32()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecommendBuckets {
    pub safe_bytes: u64,
    pub safe_count: usize,
    pub orphan_bytes: u64,
    pub orphan_count: usize,
    pub idle_bytes: u64,
    pub idle_count: usize,
}

pub fn compute_buckets(entries: &[ScanEntry]) -> RecommendBuckets {
    let mut b = RecommendBuckets::default();
    for e in entries {
        if e.default_selected {
            b.safe_bytes = b.safe_bytes.saturating_add(e.size_bytes);
            b.safe_count += 1;
        }
        match e.category {
            ScanCategory::OrphanLeftover if !e.default_selected => {
                b.orphan_bytes = b.orphan_bytes.saturating_add(e.size_bytes);
                b.orphan_count += 1;
            }
            ScanCategory::ZombieBuild | ScanCategory::IdleDep if !e.default_selected => {
                b.idle_bytes = b.idle_bytes.saturating_add(e.size_bytes);
                b.idle_count += 1;
            }
            _ => {}
        }
    }
    b
}

fn draw_arc(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, width: f32, color: Color) {
    if a1 <= a0 + 0.002 {
        return;
    }
    let mut path = Path::new();
    path.arc((cx, cy), r, a0, a1);
    p.stroke_path(&path, StrokeStyle::new(width).cap(LineCap::Round), color);
}

fn centered_text(p: &mut cpui::Painter<'_>, cx: f32, y: f32, font: Font, text: &str, color: Color) {
    let w = p.measure(font, text);
    p.text(font, (cx - w * 0.5, y), text, color);
}

pub fn render_home_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let anim_on = app.config.warm_animations;
    let scanning = app.scan_hub.scanning;
    let has_result = app.scan_hub.started && !scanning;

    let mut start_scan = false;
    let mut stop_scan = false;
    let mut clean_safe = false;

    ui.column().w_fill().h_fill().children(|ui| {
        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().px(26).pt(14).pb(28).gap(18).children(|ui| {
                // ===== 1. 温柔问候页头 =====
                let hour = crate::warmth::local_hour_now();
                let (greet_title, _) = crate::warmth::greeting_for_hour(hour);
                let minute_slot = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() / 60;
                let greet_sub = crate::warmth::companion_tip(20, hour, app.history.len(), minute_slot);
                ui.row().w_fill().justify_between().items_center().gap(16).children(|ui| {
                    ui.column().gap(4).children(|ui| {
                        ui.text(format!("{}", greet_title)).font_bold().text_size(22).line_height(28);
                        let gc = ui.theme().muted_foreground;
                        ui.text(format!("{}", greet_sub)).text_size(13).text_color(gc).line_height(20);
                    });
                    ui.row().gap(8).items_center().children(|ui| {
                        if scanning {
                            if ui.button("停止体检").small().outline().clicked() {
                                stop_scan = true;
                            }
                        } else {
                            let label = if app.scan_hub.started { "重新体检" } else { "开始全面体检" };
                            if ui.button(label).icon(IconName::Sparkle).primary().clicked() {
                                start_scan = true;
                            }
                        }
                    });
                });

                // ===== 2. 核心舞台：左大圆环 + 右守护状态栏 =====
                draw_hero_stage(app, ui, anim_on);

                // ===== 3. 动态建议卡（有体检结果时优先展示；平时收起不抢戏） =====
                if has_result {
                    draw_recommend_cards(app, ui, &mut clean_safe);
                }

                // ===== 4. 全功能场景磁贴矩阵（替代左侧菜单，点任意磁贴直达模块） =====
                draw_function_tiles(app, ui, &mut start_scan);

                // ===== 4. 最近清理安心一行（展示保险箱可还原，安全感的自然流露） =====
                draw_recent_strip(app, ui);
            });
        });
    });

    if start_scan && !app.exec_running {
        app.start_scan_hub();
    }
    if stop_scan {
        app.cancel_scan_hub();
    }
    if clean_safe {
        submit_safe_clean(app);
    }
}

fn draw_hero_stage(app: &mut FxClearApp, ui: &mut Ui<'_>, anim_on: bool) {
    let scanning = app.scan_hub.scanning;
    let has_result = app.scan_hub.started && !scanning;
    let surface = ui.theme().surface;
    let accent = ui.theme().accent;
    let track = ui.theme().border.alpha(0.65);
    let fg = ui.theme().foreground;
    let muted = ui.theme().muted_foreground;

    // 磁盘水位数据
    let free_b = app.disk_bytes;
    let total_b = fxcore::fsutil::total_disk_bytes().max(free_b.max(1));
    let used_frac = (1.0 - (free_b as f64 / total_b as f64)).clamp(0.02, 0.98) as f32;
    let smooth_used = if anim_on { ui.spring("home_disk_used_ring", used_frac) } else { used_frac };

    let t = if anim_on { clock_secs() } else { 0.0 };
    if scanning && anim_on {
        ui.request_repaint_after(std::time::Duration::from_millis(16));
    }

    // 扫描态实时累计体积
    let found_bytes: u64 = app.scan_hub.entries.iter().map(|e| e.size_bytes).sum();
    let b = compute_buckets(&app.scan_hub.entries);
    let smooth_found = if anim_on { ui.spring("home_scan_found_bytes", found_bytes as f32) } else { found_bytes as f32 };
    let smooth_safe = if anim_on { ui.spring("home_safe_bytes_ring", b.safe_bytes as f32) } else { b.safe_bytes as f32 };

    // 结果态各类占比弧段平滑
    let cat_totals: Vec<u64> = ScanCategory::all().iter().map(|c| {
        app.scan_hub.entries.iter().filter(|e| e.category == *c).map(|e| e.size_bytes).sum()
    }).collect();
    let cat_sum: u64 = cat_totals.iter().sum::<u64>().max(1);
    let cat_fracs: Vec<f32> = cat_totals.iter().enumerate().map(|(i, &v)| {
        let target = v as f32 / cat_sum as f32;
        if anim_on { ui.spring(("home_donut_cat", i), target) } else { target }
    }).collect();

    let active_idx = app.scan_hub.active_cat.map(|c| c.index());
    let all_cats = ScanCategory::all();

    ui.row().w_fill().gap(24).items_center().children(|ui| {
        // 左侧 280x280 主视觉圆环
        ui.column().w(300).items_center().py(4).children(|ui| {
            ui.canvas(280, 280).paint(move |p| {
                let (cx, cy) = (140.0, 140.0);
                let r = 96.0;
                let start_a = -std::f32::consts::FRAC_PI_2;

                if scanning {
                    // 体检中：呼吸光晕 + 旋转彗星 + 6 个轨道小图标
                    let breath = 0.5 + 0.5 * (t * 2.2).sin();
                    let hr = 134.0 + breath * 8.0;
                    p.fill_gradient(
                        Rect::new(cx - hr, cy - hr, hr * 2.0, hr * 2.0),
                        hr,
                        GradientShape::Radial,
                        &[ColorStop::new(accent.alpha(0.24), 0.0), ColorStop::new(accent.alpha(0.05), 0.55), ColorStop::new(accent.alpha(0.0), 1.0)],
                    );
                    p.circle((cx, cy), r, 9.0, track);
                    draw_arc(p, cx, cy, r, start_a, start_a + std::f32::consts::TAU * 0.4, 7.0, accent.alpha(0.35));
                    draw_arc(p, cx, cy, r, t * 3.6, t * 3.6 + 1.1, 9.0, accent);
                    draw_arc(p, cx, cy, r - 16.0, -t * 2.5, -t * 2.5 + 1.4, 3.5, Color::hex(0x6FCF97));

                    for i in 0..6 {
                        let a = start_a + (i as f32 + 0.5) * (std::f32::consts::TAU / 6.0);
                        let nx = cx + a.cos() * (r + 24.0);
                        let ny = cy + a.sin() * (r + 24.0);
                        let act = active_idx == Some(i);
                        let rn = if act { 15.0 } else { 12.0 };
                        p.rounded(Rect::new(nx - rn, ny - rn, rn * 2.0, rn * 2.0), rn, if act { accent.alpha(0.28) } else { surface });
                        let icon_col = if act { hue_on(0xE09138, surface) } else { muted };
                        p.icon(crate::views::scan_hub::category_icon(all_cats[i]), Rect::new(nx - 8.0, ny - 8.0, 16.0, 16.0), icon_col);
                    }

                    centered_text(p, cx, cy - 26.0, Font::ui(12.0), "正在体检", muted);
                    centered_text(p, cx, cy - 6.0, Font::ui(24.0).bold(), &format_bytes(smooth_found.max(0.0) as u64), fg);
                } else if has_result {
                    // 体检完成：按 6 类体积占比画彩色组成环
                    p.circle((cx, cy), r, 18.0, track);
                    let mut cur = start_a;
                    let sum_f: f32 = cat_fracs.iter().sum::<f32>().max(0.001);
                    let palette = [0x5B9CF8u32, 0xA78BFA, 0xF2A44E, 0x34C79A, 0xF28078, 0xEC8BB4];
                    for i in 0..6 {
                        let span = (cat_fracs[i] / sum_f).clamp(0.0, 1.0) * std::f32::consts::TAU;
                        if span > 0.03 {
                            draw_arc(p, cx, cy, r, cur + 0.04, cur + span - 0.04, 18.0, Color::hex(palette[i]).alpha(0.92));
                        }
                        cur += span;
                    }
                    centered_text(p, cx, cy - 32.0, Font::ui(13.0), "可安全清理", muted);
                    centered_text(p, cx, cy - 8.0, Font::ui(28.0).bold(), &format_bytes(smooth_safe.max(0.0) as u64), fg);
                    centered_text(p, cx, cy + 26.0, Font::ui(12.0), "默认推荐 · 保险箱可还原", muted);
                } else {
                    // 空闲态：磁盘真实已用水位环
                    p.circle((cx, cy), r, 18.0, accent.alpha(0.18));
                    draw_arc(p, cx, cy, r, start_a, start_a + smooth_used.clamp(0.02, 0.99) * std::f32::consts::TAU * 0.999, 18.0, accent);
                    draw_arc(p, cx, cy, r - 22.0, start_a + 0.4 + t * 0.35, start_a + 0.4 + t * 0.35 + 0.9, 2.5, accent.alpha(0.35));
                    centered_text(p, cx, cy - 32.0, Font::ui(13.0), "当前可用空间", muted);
                    centered_text(p, cx, cy - 8.0, Font::ui(28.0).bold(), &format_bytes(free_b), fg);
                    let pct_txt = format!("余量 {:.0}%", (free_b as f64 / total_b as f64) * 100.0);
                    centered_text(p, cx, cy + 26.0, Font::ui(12.0), &pct_txt, muted);
                }
            });
            if scanning {
                ui.text(&app.scan_hub.stage).text_size(12).text_color(muted).truncate().w(290).tooltip(&app.scan_hub.stage);
            } else {
                let cap = if has_result {
                    format!("本次共发现 {} 可整理内容", format_bytes(app.scan_hub.entries.iter().map(|e| e.size_bytes).sum()))
                } else {
                    "点击下方建议卡，或点右上角「开始全面体检」".to_string()
                };
                ui.text(cap).text_size(12).text_color(muted);
            }
        });

        // 右侧：三项实时守护状态（图标 + 一句话 + 状态胶囊，无框干净排布）
        let theme = ui.theme();
        let ok_c = crate::theme::status_text_on_panels(theme.success, theme);
        let warn_c = crate::theme::status_text_on_panels(theme.warning, theme);
        ui.column().w_fill().gap(16).px(8).children(|ui| {
            // 1) 空间状态
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                icon_tile(ui, IconName::HardDrive, hue_on(0xE09138, surface), 42.0);
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text("磁盘空间").text_size(15).font_medium().line_height(22);
                    let s = if free_b < 30 * 1024 * 1024 * 1024 { "可用空间偏紧，建议清一清缓存".to_string() } else { "余量充足，运行很从容".to_string() };
                    ui.text(s).text_size(13).text_color(muted).line_height(19);
                });
                ui.badge(if free_b < 30 * 1024 * 1024 * 1024 { "偏紧" } else { "健康" }).success();
            });

            // 2) 磁盘自洁守护（可直接开关）
            let mut guard_on = app.config.auto_guard_enabled;
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                icon_tile(ui, IconName::ShieldCheck, hue_on(0x34C79A, surface), 42.0);
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text("磁盘自洁守护").text_size(15).font_medium().line_height(22);
                    ui.text(format!("低于 {} GB 自动清纯下载缓存", app.config.auto_guard_min_free_gb)).text_size(13).text_color(muted).line_height(19);
                });
                let cb_lbl = if guard_on { "值守中" } else { "已关闭" };
                ui.checkbox(&mut guard_on, cb_lbl);
            });
            if guard_on != app.config.auto_guard_enabled {
                app.config.auto_guard_enabled = guard_on;
                app.save_cfg();
                app.toasts.push((if guard_on { format!("已开启磁盘自洁守护（低于 {} GB 自动清理）", app.config.auto_guard_min_free_gb) } else { "已关闭磁盘自洁守护".to_string() }, 0));
            }

            // 3) 死锁哨兵与保险箱
            let incidents_n = app.sentinel.incidents.len();
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                icon_tile(ui, IconName::Cpu, hue_on(0x5B9CF8, surface), 42.0);
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text("后台健康哨兵").text_size(15).font_medium().line_height(22);
                    let msg = if app.sentinel.banner.is_some() { "发现程序异常挂起，请查看现场".to_string() } else if incidents_n > 0 { format!("已替你留意过 {} 次死锁记录", incidents_n) } else { "持续监测死锁与卡死，异常时主动提醒".to_string() };
                    ui.text(msg).text_size(13).text_color(muted).line_height(19);
                });
                if app.sentinel.banner.is_some() {
                    ui.badge("有警报").warning();
                } else {
                    ui.badge("值守中");
                }
            });

            // 4) 保险箱安心条（图形小胶囊按钮）
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                icon_tile(ui, IconName::Archive, hue_on(0xA78BFA, surface), 42.0);
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text("保险箱兜底").text_size(15).font_medium().line_height(22);
                    let n = app.vault_batches.len();
                    ui.text(if n > 0 { format!("{} 个暂存批次可随时放回原处", n) } else { "清理默认进保险箱，反悔一键还原".to_string() }).text_size(13).text_color(muted).line_height(19);
                });
                if ui.button("打开").small().ghost().clicked() {
                    app.page = 6;
                }
            });
            let _ = (ok_c, warn_c);
        });
    });
}

/// 全屏场景磁贴矩阵：所有核心功能按场景一屏铺开，图标与实时数字说话，无需左侧菜单栏
fn draw_function_tiles(app: &mut FxClearApp, ui: &mut Ui<'_>, _start_scan: &mut bool) {
    crate::views::kit::section_title(ui, "想做什么，直接进");
    let surface = ui.theme().surface;
    let muted = ui.theme().muted_foreground;

    let safe_sz: u64 = app.scan_hub.entries.iter().filter(|e| e.default_selected).map(|e| e.size_bytes).sum();
    let clean_sub = if safe_sz > 0 { format!("推荐可清 {}", format_bytes(safe_sz)) } else { "缓存 · 残留 · 重复文件".to_string() };
    let brew_up = if app.updates_loaded { app.updates.iter().filter(|u| u.upgradable_via_brew()).count() } else { 0 };
    let app_sub = if brew_up > 0 { format!("{} 款应用可升级", brew_up) } else if app.apps.is_empty() { "卸载 · 更新 · 软件市场".to_string() } else { format!("管理本机 {} 款应用", app.apps.len()) };

    let row1: [(IconName, u32, &str, String, usize); 3] = [
        (IconName::Brush, 0xE09138, "清理空间", clean_sub, 19),
        (IconName::Layers, 0x5B9CF8, "应用管理", app_sub, 0),
        (IconName::Cpu, 0x34C79A, "运行加速", "进程 · 端口 · 上传监控".to_string(), 4),
    ];
    let r1 = draw_tile_row(ui, &row1, surface, muted);

    let vault_n = app.vault_batches.len();
    let vault_sub = if vault_n > 0 { format!("{} 批物品可还原", vault_n) } else { "可还原清理记录与保险箱".to_string() };
    let row2: [(IconName, u32, &str, String, usize); 3] = [
        (IconName::ShieldCheck, 0xA78BFA, "隐私权限", "残留授权 · 隐藏开关".to_string(), 12),
        (IconName::Archive, 0xEC6A5E, "保险箱", vault_sub, 6),
        (IconName::Settings, 0x9CA3AF, "偏好设置", "主题 · 字体 · 自洁规则".to_string(), 7),
    ];
    let r2 = draw_tile_row(ui, &row2, surface, muted);

    if let Some(p) = r1.or(r2) {
        app.page = p;
    }
}

fn draw_tile_row(ui: &mut Ui<'_>, row: &[(IconName, u32, &str, String, usize)], surface: cpui::Color, muted: cpui::Color) -> Option<usize> {
    let mut go: Option<usize> = None;
    let theme = ui.theme();
    ui.row().w_fill().gap(14).pt(2).pb(6).children(|ui| {
        for (icon, hex, title, sub, page) in row {
            let ic = hue_on(*hex, surface);
            let sub_s = sub.clone();
            let title_s = title.to_string();
            let (_, resp) = ui.container(
                cpui::Style::row().w_fill().h(68.0).bg(surface).rounded(16.0).px(16).gap(12.0).items_center()
            ).children_with_response(|ui| {
                icon_tile(ui, *icon, ic, 38.0);
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.text(title_s).text_size(14).font_medium().line_height(20);
                    ui.text(sub_s).text_size(12).text_color(muted).line_clamp(1).w_fill();
                });
            });
            let hovered_now = resp.hovered();
            let clicked_now = resp.clicked();
            if hovered_now {
                ui.set_cursor(cpui::CursorIcon::Pointer);
            }
            let _ = theme;
            if clicked_now {
                go = Some(*page);
            }
        }
    });
    go
}

fn draw_recommend_cards(app: &mut FxClearApp, ui: &mut Ui<'_>, clean_safe: &mut bool) {
    let b = compute_buckets(&app.scan_hub.entries);
    crate::views::kit::section_title(ui, "给你的清理建议");
    let surface = ui.theme().surface;
    let accent = ui.theme().accent;
    let muted = ui.theme().muted_foreground;

    let mut go_action: u8 = 0;

    ui.row().w_fill().gap(14).items_center().children(|ui| {
        // 卡 1：安全缓存（主推，琥珀柔光底，无描边）
        ui.column().w_fill().bg(accent.alpha(0.11)).rounded(16.0).p(16).gap(8).children(|ui| {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.text("安心清缓存").text_size(15).font_medium();
                ui.badge("推荐").primary();
            });
            ui.text(format_bytes(b.safe_bytes)).font_bold().text_size(30).line_height(36);
            ui.text(format!("{} 项纯缓存与日志，默认入保险箱", b.safe_count)).text_size(13).line_height(20).text_color(muted).w_fill();
            if b.safe_count > 0 {
                if ui.button("一键清理推荐").primary().disabled(app.exec_running).clicked() {
                    *clean_safe = true;
                }
            } else {
                let ok_c = crate::theme::status_text_on_panels(ui.theme().success, ui.theme());
                ui.text("安全缓存已清完，很干净 ✓").text_size(13).text_color(ok_c);
            }
        });

        // 卡 2：卸载残留
        ui.column().w_fill().bg(surface).rounded(16.0).p(16).gap(8).children(|ui| {
            icon_tile(ui, IconName::Eraser, hue_on(0x34C79A, surface), 32.0);
            ui.text("卸载残留").text_size(15).font_medium().mt(4);
            ui.text(format!("{} 处", b.orphan_count)).font_bold().text_size(26).line_height(32);
            ui.text(if b.orphan_count > 0 { format!("约 {}，来源软件已不在", format_bytes(b.orphan_bytes)) } else { "没有发现明显残留，很好".to_string() }).text_size(12).line_height(18).text_color(muted).w_fill();
            if ui.button("去核对残留").small().outline().disabled(b.orphan_count == 0).clicked() {
                go_action = 1;
            }
        });

        // 卡 3：闲置大件
        ui.column().w_fill().bg(surface).rounded(16.0).p(16).gap(8).children(|ui| {
            icon_tile(ui, IconName::Package, hue_on(0xA78BFA, surface), 32.0);
            ui.text("闲置大件").text_size(15).font_medium().mt(4);
            ui.text(format_bytes(b.idle_bytes)).font_bold().text_size(26).line_height(32);
            ui.text("旧工程构建与旧依赖，可重建").text_size(12).line_height(18).text_color(muted).w_fill();
            if ui.button("按需去挑").small().outline().disabled(b.idle_count == 0).clicked() {
                go_action = 2;
            }
        });
    });

    match go_action {
        1 => {
            app.orphan_view.started = false;
            app.page = 5;
        }
        2 => {
            app.scan_hub.filter = Some(ScanCategory::ZombieBuild);
            app.page = 19;
        }
        _ => {}
    }
}

fn draw_recent_strip(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let surface = ui.theme().surface;
    let muted = ui.theme().muted_foreground;
    ui.column().w_fill().bg(surface).rounded(14.0).px(16).py(12).gap(6).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.text("最近清理与还原保障").text_size(13).font_medium();
            if !app.history.is_empty() {
                if ui.button("查看全部记录").small().ghost().clicked() {
                    app.page = 6;
                }
            }
        });
        if app.history.is_empty() {
            ui.text("第一次清理建议用「保险箱」模式——删错了随时一键放回原处，零负担。").text_size(13).line_height(20).text_color(muted);
        } else {
            for h in app.history.iter().take(3) {
                let freed = h.freed_bytes + h.vault_stored_bytes + h.trashed_bytes;
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    let dot_c = ui.theme().accent;
                    ui.canvas(6, 6).paint(move |p| {
                        p.rounded(Rect::new(0.0, 0.0, 6.0, 6.0), 3.0, dot_c);
                    });
                    ui.text(&h.title).text_size(13).w_fill().truncate();
                    ui.text(format_bytes(freed)).mono().text_size(12).text_color(muted);
                });
            }
        }
    });
}

fn submit_safe_clean(app: &mut FxClearApp) {
    let selected: Vec<&ScanEntry> = app.scan_hub.entries.iter().filter(|e| e.default_selected).collect();
    let plan = build_clean_plan(selected.iter().copied());
    if plan.items.is_empty() {
        app.toasts.push(("当前没有推荐清理的安全缓存".into(), 0));
        return;
    }
    app.scan_hub.pending_clean_ids = selected.iter().map(|e| e.id.clone()).collect();
    let extra_warning = if plan.has_command {
        Some("含官方缓存清理命令，会立即执行生效；文件类缓存全部放进保险箱，可随时还原。".to_string())
    } else {
        None
    };
    let n = plan.items.len();
    app.pending_exec = Some(PendingExec {
        kind: ExecKind::CleanScanAll,
        history_title: format!("管家一键安心清理（{} 项）", n),
        dialog_title: format!("确认把推荐的 {} 项安全缓存放进保险箱吗？", n),
        mode: RemovalMode::Vault,
        items: plan.items,
        terminate_app: None,
        target: None,
        admin_count: plan.admin_count,
        has_command: plan.has_command,
        est_bytes: plan.est_bytes,
        extra_warning,
    });
    app.open_confirm_now = true;
}
