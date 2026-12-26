//! 「扫描清理」统一聚合页（动效与图形优先版）：
//! - 扫描态：中央呼吸光环 + 彗星旋转弧 + 6 个类别图标星球依次点亮 + 弹簧滚动大数字，首屏零卡片、零长段落。
//! - 结果态：彩色分段圆环 + 弹簧平滑已选体积 + 7 个图文胶囊筛选 + 无分割线单行列表，后果说明点击「详情」就地展开。
//! - 遵循排版审核原则：不滥用 11px 灰字，状态字色经 `theme::status_text_on_panels` 校准，字重使用原生 500/700。

use std::time::{Duration, Instant};

use cpui::{Color, ColorStop, GradientShape, IconName, LineCap, Path, Rect, StrokeStyle, Ui};
use fxcore::models::{format_bytes, RemovalAction, RemovalMode};
use fxcore::scan_hub::{build_clean_plan, ScanCategory, ScanEntry};

use crate::state::FxClearApp;
use crate::views::common::{mode_from_index, shorten_home};
use crate::views::shell::foundation_beam;
use crate::worker::{ExecKind, PendingExec};

const MAX_LIST_DEFAULT: usize = 50;

fn anim_clock() -> f32 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_secs_f32()
}

pub fn category_icon(cat: ScanCategory) -> IconName {
    match cat {
        ScanCategory::AgentCache => IconName::Terminal,
        ScanCategory::SocialCache => IconName::MessageSquare,
        ScanCategory::DevCache => IconName::Hammer,
        ScanCategory::OrphanLeftover => IconName::Eraser,
        ScanCategory::ZombieBuild => IconName::Package,
        ScanCategory::IdleDep => IconName::Database,
    }
}

pub fn category_short(cat: ScanCategory) -> &'static str {
    match cat {
        ScanCategory::AgentCache => "AI 助手",
        ScanCategory::SocialCache => "社交",
        ScanCategory::DevCache => "开发",
        ScanCategory::OrphanLeftover => "残留",
        ScanCategory::ZombieBuild => "构建",
        ScanCategory::IdleDep => "依赖",
    }
}

fn category_base_color(cat: ScanCategory) -> Color {
    match cat {
        ScanCategory::AgentCache => Color::hex(0x5B9CF8),
        ScanCategory::SocialCache => Color::hex(0xA78BFA),
        ScanCategory::DevCache => Color::hex(0xF2A44E),
        ScanCategory::OrphanLeftover => Color::hex(0x34C79A),
        ScanCategory::ZombieBuild => Color::hex(0xF28078),
        ScanCategory::IdleDep => Color::hex(0xEC8BB4),
    }
}

fn cat_color_on_surface(cat: ScanCategory, surface: Color) -> Color {
    crate::theme::readable_text(category_base_color(cat), surface)
}

fn entry_matches(e: &ScanEntry, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    e.title.to_lowercase().contains(q)
        || e.detail.to_lowercase().contains(q)
        || e.path_hint.to_lowercase().contains(q)
        || e.tag.to_lowercase().contains(q)
}

/// 纯展示行视图模型（提前投影出来，绘制闭包不再借用 app，避免借用冲突）
struct RowVm {
    id: String,
    category: ScanCategory,
    title: String,
    detail: String,
    path_hint: String,
    size_bytes: u64,
    default_selected: bool,
    checked: bool,
    expanded: bool,
    reveal_path: Option<String>,
}

fn draw_arc(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, r: f32, a0: f32, a1: f32, width: f32, color: Color) {
    if a1 <= a0 + 0.002 {
        return;
    }
    let mut path = Path::new();
    path.arc((cx, cy), r, a0, a1);
    let style = StrokeStyle::new(width).cap(LineCap::Round);
    p.stroke_path(&path, style, color);
}

pub fn render_scan_hub_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.scan_hub.started && !app.scan_hub.scanning {
        app.start_scan_hub();
    }

    let anim_on = app.config.warm_animations;
    let scanning = app.scan_hub.scanning;
    let mut do_scan = false;
    let mut do_stop = false;
    let mut do_clean = false;

    ui.column().w_fill().h_fill().children(|ui| {
        // ===== 极简顶栏：只有标题和右侧一个动作按钮 =====
        ui.row().w_fill().px(24).pt(18).pb(4).items_center().justify_between().children(|ui| {
            ui.row().items_center().gap(12).children(|ui| {
                ui.text("扫描清理").font_bold().text_size(20).line_height(26);
                if scanning {
                    ui.spinner();
                }
            });
            if scanning {
                if ui.button("停止").small().outline().clicked() {
                    do_stop = true;
                }
            } else {
                let label = if app.scan_hub.started { "重新扫描" } else { "开始扫描" };
                if ui.button(label).icon(IconName::Refresh).small().outline().disabled(app.exec_running).clicked() {
                    do_scan = true;
                }
            }
        });

        if scanning || (!app.scan_hub.started && app.scan_hub.entries.is_empty()) {
            draw_scanning_stage(app, ui, anim_on);
        } else {
            draw_result_stage(app, ui, anim_on, &mut do_clean);
        }
    });

    if do_stop {
        app.cancel_scan_hub();
    }
    if do_scan {
        app.start_scan_hub();
    }
    if do_clean {
        submit_clean(app);
    }
}

// ============================================================================
// 扫描态：纯动画图形舞台
// ============================================================================
fn draw_scanning_stage(app: &mut FxClearApp, ui: &mut Ui<'_>, anim_on: bool) {
    let scanning = app.scan_hub.scanning;
    let all = ScanCategory::all();
    let total_cats = all.iter().filter(|c| app.scan_hub.enabled[c.index()]).count().max(1);
    let done_cats = all.iter().filter(|c| app.scan_hub.done_cats.contains(c)).count();
    let done_bytes: u64 = app.scan_hub.entries.iter().map(|e| e.size_bytes).sum();

    // 弹簧平滑进度与累计字节数：每扫完一类，圆环和大数字自然弹到新位置
    let target_prog = (done_cats as f32 / total_cats as f32).clamp(0.0, 1.0);
    let smooth_prog = if anim_on { ui.spring("scanhub_stage_prog", target_prog) } else { target_prog };
    let target_bytes_f = done_bytes as f32;
    let smooth_bytes = if anim_on { ui.spring("scanhub_stage_bytes", target_bytes_f) } else { target_bytes_f };

    let active_idx = app.scan_hub.active_cat.map(|c| c.index());
    let node_scales: Vec<f32> = (0..6)
        .map(|i| {
            let is_act = active_idx == Some(i) && app.scan_hub.enabled[i];
            let target = if is_act { 1.2 } else { 1.0 };
            if anim_on { ui.spring(("scanhub_node_scale", i), target) } else { target }
        })
        .collect();

    let t = if anim_on { anim_clock() } else { 0.0 };
    if scanning && anim_on {
        ui.request_repaint_after(Duration::from_millis(16));
    }

    let theme_surface = ui.theme().surface;
    let accent = ui.theme().accent;
    let success = crate::theme::status_text_on_panels(ui.theme().success, ui.theme());
    let fg = ui.theme().foreground;
    let muted = ui.theme().muted_foreground;
    let track = ui.theme().border;
    let enabled_flags = app.scan_hub.enabled;
    let done_flags: Vec<bool> = all.iter().map(|c| app.scan_hub.done_cats.contains(c)).collect();

    ui.column().w_fill().h_fill().items_center().justify_center().gap(10).pb(36).children(|ui| {
        ui.canvas(360, 360).paint(move |p| {
            let (cx, cy) = (180.0, 180.0);
            let r_ring = 102.0;
            let r_orbit = 136.0;

            // 1. 呼吸径向光晕
            let breath = 0.5 + 0.5 * (t * 2.1).sin();
            let halo_r = 168.0 + breath * 10.0;
            let halo_alpha = if enabled_flags.iter().any(|&b| b) { 0.20 + 0.10 * breath } else { 0.08 };
            p.fill_gradient(
                Rect::new(cx - halo_r, cy - halo_r, halo_r * 2.0, halo_r * 2.0),
                halo_r,
                GradientShape::Radial,
                &[
                    ColorStop::new(accent.alpha(halo_alpha), 0.0),
                    ColorStop::new(accent.alpha(0.06), 0.58),
                    ColorStop::new(accent.alpha(0.0), 1.0),
                ],
            );

            // 2. 细轨道虚线圆与主轨道
            p.circle((cx, cy), r_orbit, 1.2, track.alpha(0.75));
            p.circle((cx, cy), r_ring, 8.0, track);

            // 3. 已完成进度弧（顺时针，从 -90° 起）
            let start_a = -std::f32::consts::FRAC_PI_2;
            let prog_a = start_a + smooth_prog.clamp(0.02, 1.0) * std::f32::consts::TAU * 0.98;
            draw_arc(p, cx, cy, r_ring, start_a, prog_a, 8.0, accent);

            // 4. 彗星旋转弧与反向细弧（扫描中转动）
            if scanning || smooth_prog < 0.995 {
                let spin_a = start_a + t * 3.4;
                draw_arc(p, cx, cy, r_ring, spin_a, spin_a + 0.85, 4.0, accent.alpha(0.85));
                let inner_a = start_a - t * 2.2;
                draw_arc(p, cx, cy, r_ring - 15.0, inner_a, inner_a + 1.2, 3.0, success.alpha(0.65));
            }

            // 5. 圆心装饰：一颗柔光小水滴/星形（中央留给周围轨道呼吸，不放文字）
            let core_r = 24.0 + breath * 3.0;
            p.fill_gradient(
                Rect::new(cx - core_r, cy - core_r, core_r * 2.0, core_r * 2.0),
                core_r,
                GradientShape::Radial,
                &[ColorStop::new(accent.alpha(0.32), 0.0), ColorStop::new(accent.alpha(0.0), 1.0)],
            );
            p.icon(IconName::Sparkle, Rect::new(cx - 14.0, cy - 14.0, 28.0, 28.0), accent);

            // 6. 6 个类别星球图标节点环绕
            for i in 0..6 {
                let cat = all[i];
                let angle = start_a + (i as f32 + 0.5) * (std::f32::consts::TAU / 6.0);
                let nx = cx + angle.cos() * r_orbit;
                let ny = cy + angle.sin() * r_orbit;
                let sc = node_scales[i];
                let rn = 22.0 * sc;
                let is_on = enabled_flags[i];
                let is_done = done_flags[i] && is_on;
                let is_active = active_idx == Some(i) && scanning;

                if is_active {
                    let wave = (t * 1.6).fract();
                    let wr = rn + wave * 18.0;
                    p.circle((nx, ny), wr, 2.0, accent.alpha((1.0 - wave) * 0.45));
                }

                let bg_col = if is_done {
                    success.alpha(0.20)
                } else if is_active {
                    accent.alpha(0.26)
                } else {
                    theme_surface
                };
                p.rounded(Rect::new(nx - rn, ny - rn, rn * 2.0, rn * 2.0), rn, bg_col);
                p.circle((nx, ny), rn, 1.5, if is_active { accent.alpha(0.7) } else { track });

                let icon_col = if !is_on {
                    muted.alpha(0.4)
                } else if is_done {
                    success
                } else if is_active {
                    accent
                } else {
                    cat_color_on_surface(cat, theme_surface)
                };
                let icon_name = if is_done { IconName::Check } else { category_icon(cat) };
                let isz = 20.0 * sc;
                p.icon(icon_name, Rect::new(nx - isz / 2.0, ny - isz / 2.0, isz, isz), icon_col);
            }

            let _ = fg;
        });

        // 圆环下方：只有一行当前状态 + 一颗超大滚动数字 + 一行图例
        let stage_title = if scanning {
            match app.scan_hub.active_cat {
                Some(c) => format!("正在扫描 · {}", c.title()),
                None => "正在准备扫描…".to_string(),
            }
        } else if app.scan_hub.started {
            "扫描完成".to_string()
        } else {
            "准备就绪".to_string()
        };

        ui.text(stage_title).text_size(14).font_medium().line_height(20);
        ui.text(format_bytes(smooth_bytes.max(0.0) as u64)).text_size(40).font_bold().line_height(48).mono();

        // 一行紧凑图例（6 个两字短名，不展开描述）
        ui.row().gap(16).pt(6).children(|ui| {
            for &c in &all {
                let done = app.scan_hub.done_cats.contains(&c);
                ui.text(category_short(c)).text_size(12).text_color(if done { fg } else { muted });
            }
        });
    });
}

// ============================================================================
// 结果态：分段圆环 + 筛选胶囊 + 无框单行列表
// ============================================================================
fn draw_result_stage(app: &mut FxClearApp, ui: &mut Ui<'_>, anim_on: bool, do_clean: &mut bool) {
    let all = ScanCategory::all();
    let sel_bytes: u64 = app.scan_hub.entries.iter().filter(|e| app.scan_hub.checked.contains(&e.id)).map(|e| e.size_bytes).sum();
    let sel_count = app.scan_hub.entries.iter().filter(|e| app.scan_hub.checked.contains(&e.id)).count();
    let filter = app.scan_hub.filter;
    let surface = ui.theme().surface;

    // 已勾选体积弹簧滚动：用户每次勾选变化，数字平滑滚过去
    let smooth_sel = if anim_on { ui.spring("scanhub_sel_bytes_spring", sel_bytes as f32) } else { sel_bytes as f32 };

    // 各类别体积占比（用于彩色分段圆环，带弹簧过渡）
    let cat_totals: Vec<u64> = all
        .iter()
        .map(|c| app.scan_hub.entries.iter().filter(|e| e.category == *c).map(|e| e.size_bytes).sum())
        .collect();
    let total_found: u64 = cat_totals.iter().sum();
    let cat_fracs: Vec<f32> = cat_totals
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            let target = if total_found == 0 { 0.0 } else { b as f32 / total_found as f32 };
            if anim_on { ui.spring(("scanhub_donut_frac", i), target) } else { target }
        })
        .collect();
    let seg_widths: Vec<f32> = (0..6)
        .map(|i| {
            let selected = match filter {
                None => true,
                Some(f) => f.index() == i,
            };
            let target = if selected { 15.0 } else { 9.0 };
            if anim_on { ui.spring(("scanhub_donut_w", i), target) } else { target }
        })
        .collect();

    ui.column().w_fill().h_fill().children(|ui| {
        // ===== Hero：左彩色分段圆环 + 右大数字与筛选胶囊 =====
        ui.row().w_fill().px(24).pt(6).pb(14).gap(24).items_center().children(|ui| {
            let seg_colors: Vec<Color> = all
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let base = category_base_color(*c);
                    let alpha = if filter.map(|f| f.index() != i).unwrap_or(false) { 0.28 } else { 0.95 };
                    let col = cat_color_on_surface(*c, surface);
                    let _ = base;
                    col.alpha(alpha)
                })
                .collect();
            ui.canvas(160, 160).paint(move |p| {
                let (cx, cy) = (80.0, 80.0);
                p.circle((cx, cy), 58.0, 11.0, surface.alpha(0.0)); // 保持结构清晰
                let track_c = p.theme().border.alpha(0.7);
                p.circle((cx, cy), 58.0, 10.0, track_c);
                let sum_f: f32 = cat_fracs.iter().sum::<f32>().max(0.001);
                let mut cur = -std::f32::consts::FRAC_PI_2;
                for i in 0..6 {
                    let frac = (cat_fracs[i] / sum_f).clamp(0.0, 1.0);
                    if frac <= 0.002 {
                        continue;
                    }
                    let span = frac * std::f32::consts::TAU;
                    let gap = 0.07_f32.min(span * 0.4);
                    draw_arc(p, cx, cy, 58.0, cur + gap * 0.5, cur + span - gap * 0.5, seg_widths[i], seg_colors[i]);
                    cur += span;
                }
            });

            ui.column().w_fill().gap(10).children(|ui| {
                let hint = match filter {
                    None => "已勾选安全缓存，放进保险箱可随时还原".to_string(),
                    Some(c) => format!("正在查看「{}」· 按需勾选后再清理", c.title()),
                };
                let hint_c = ui.theme().muted_foreground;
                ui.text(hint).text_size(13).line_height(20).text_color(hint_c);
                ui.text(format_bytes(smooth_sel.max(0.0) as u64)).text_size(40).font_bold().line_height(46);

                // 7 个图文筛选胶囊：推荐 + 6 类（标准 Button 无障碍标签，精确可点）
                ui.row().w_fill().gap(4).pt(2).children(|ui| {
                    let mut pick_filter: Option<Option<ScanCategory>> = None;
                    {
                        let active = filter.is_none();
                        let mut b = ui.button("推荐").icon(IconName::Sparkle).small();
                        b = if active { b.primary() } else { b.ghost() };
                        if b.clicked() {
                            pick_filter = Some(None);
                        }
                    }
                    for &c in &all {
                        let active = filter == Some(c);
                        let mut b = ui.button(category_short(c)).icon(category_icon(c)).small();
                        b = if active { b.primary() } else { b.ghost() };
                        if b.clicked() {
                            pick_filter = Some(Some(c));
                        }
                    }
                    if let Some(f) = pick_filter {
                        app.scan_hub.filter = f;
                        app.scan_hub.show_all = false;
                    }
                });
            });
        });

        // ===== 轻工具行：搜索 + 3 个短按钮（只勾推荐 / 全选 / 清空） =====
        let mut pick_rec = false;
        let mut select_visible = false;
        let mut clear_checked = false;
        ui.row().w_fill().px(24).pb(8).items_center().justify_between().gap(12).children(|ui| {
            ui.text_input(&mut app.scan_hub.search).placeholder("搜索名称或路径…").icon(IconName::Search).w(210);
            ui.row().items_center().gap(6).children(|ui| {
                if ui.button("只勾推荐").small().ghost().disabled(app.scan_hub.entries.is_empty()).clicked() {
                    pick_rec = true;
                }
                if ui.button("全选").small().ghost().disabled(app.scan_hub.entries.is_empty()).clicked() {
                    select_visible = true;
                }
                if ui.button("清空").small().ghost().disabled(app.scan_hub.checked.is_empty()).clicked() {
                    clear_checked = true;
                }
            });
        });

        // ===== 计算当前筛选下可见的行（投影为 RowVm，绘制时零借用冲突） =====
        let q = app.scan_hub.search.trim().to_lowercase();
        let mut matched: Vec<&ScanEntry> = if !q.is_empty() {
            app.scan_hub.entries.iter().filter(|e| entry_matches(e, &q)).collect()
        } else {
            match filter {
                None => app.scan_hub.entries.iter().filter(|e| e.default_selected).collect(),
                Some(c) => app.scan_hub.entries.iter().filter(|e| e.category == c).collect(),
            }
        };
        matched.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes).then(a.title.cmp(&b.title)));

        let total_matched = matched.len();
        let limit = if app.scan_hub.show_all { total_matched } else { total_matched.min(MAX_LIST_DEFAULT) };
        let hidden_count = total_matched.saturating_sub(limit);

        if pick_rec {
            app.scan_hub.checked = app.scan_hub.recommended_ids();
        }
        if select_visible {
            for e in &matched {
                app.scan_hub.checked.insert(e.id.clone());
            }
        }
        if clear_checked {
            app.scan_hub.checked.clear();
        }

        let non_rec_remaining = if filter.is_none() && q.is_empty() {
            app.scan_hub.entries.iter().filter(|e| !e.default_selected).count()
        } else {
            0
        };

        let rows_vm: Vec<RowVm> = matched
            .iter()
            .take(limit)
            .map(|e| {
                let reveal_path = if e.path_hint.starts_with('/')
                    && e.planned.iter().any(|p| matches!(&p.action, RemovalAction::Path(_)))
                    && std::path::Path::new(&e.path_hint).exists()
                {
                    Some(e.path_hint.clone())
                } else {
                    None
                };
                RowVm {
                    id: e.id.clone(),
                    category: e.category,
                    title: e.title.clone(),
                    detail: e.detail.clone(),
                    path_hint: e.path_hint.clone(),
                    size_bytes: e.size_bytes,
                    default_selected: e.default_selected,
                    checked: app.scan_hub.checked.contains(&e.id),
                    expanded: app.scan_hub.expanded.contains(&e.id),
                    reveal_path,
                }
            })
            .collect();

        // ===== 主列表：无卡片框、无分割线、单行排版、点击详情就地舒展 =====
        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().px(20).pt(2).pb(16).gap(2).children(|ui| {
                if rows_vm.is_empty() {
                    ui.column().w_fill().py(48).items_center().children(|ui| {
                        let acc_c = ui.theme().accent;
                        ui.icon(IconName::Sparkle).size(28).text_color(acc_c);
                        ui.column().pt(10).children(|ui| {
                            ui.text(if q.is_empty() { "这里已经很干净了" } else { "没有找到匹配的项目" }).text_size(14).font_medium();
                        });
                    });
                }

                for row in rows_vm {
                    draw_clean_row(app, ui, &row, surface);
                }

                if hidden_count > 0 {
                    ui.row().w_fill().justify_center().pt(10).children(|ui| {
                        if ui.button(format!("展开其余 {hidden_count} 项 ▾")).small().ghost().clicked() {
                            app.scan_hub.show_all = true;
                        }
                    });
                }

                if non_rec_remaining > 0 {
                    ui.column().w_fill().px(12).pt(16).pb(2).children(|ui| {
                        let m_c = ui.theme().muted_foreground;
                        ui.text(format!("还有 {non_rec_remaining} 项卸载残留、闲置构建等未自动勾选，点上方分类图标查看")).text_size(12).text_color(m_c).w_fill();
                    });
                }

                // 专项清理入口：大留白分隔，仅一排小图标按钮，文字最短化
                ui.column().w_fill().px(12).pt(24).gap(6).children(|ui| {
                    let m_c = ui.theme().muted_foreground;
                    ui.text("更多专项清理").text_size(12).text_color(m_c);
                    ui.row().w_fill().gap(6).children(|ui| {
                        let mut nav_to: Option<usize> = None;
                        if ui.button("应用卸载").icon(IconName::Layers).small().ghost().clicked() { nav_to = Some(0); }
                        if ui.button("文件去重").icon(IconName::FileSearch).small().ghost().clicked() { nav_to = Some(17); }
                        if ui.button("Docker 容器").icon(IconName::Containers).small().ghost().clicked() { nav_to = Some(3); }
                        if ui.button("聊天图片与文件").icon(IconName::MessageSquare).small().ghost().clicked() { nav_to = Some(13); }
                        if ui.button("Agent 会话记录").icon(IconName::Terminal).small().ghost().clicked() { nav_to = Some(10); }
                        if let Some(p) = nav_to {
                            app.page = p;
                            if p == 0 { app.apps_sub_tab = 0; }
                        }
                    });
                });
            });
        });

        // ===== 底部悬浮操作台：一条干净的圆角栏 =====
        let mode_now = mode_from_index(app.scan_hub.mode_idx);
        foundation_beam(ui, |ui| {
            ui.text(format!("已选 {sel_count} 项 · {}", format_bytes(sel_bytes))).text_size(14).font_medium().w_fill().truncate();
            ui.tabs(&mut app.scan_hub.mode_idx, &[(0usize, "保险箱暂存"), (1, "废纸篓"), (2, "彻底删除")]);
            if ui.button("立即清理").primary().disabled(sel_count == 0 || app.exec_running || app.scan_hub.scanning).clicked() {
                *do_clean = true;
            }
            let _ = mode_now;
        });
    });
}

fn draw_clean_row(app: &mut FxClearApp, ui: &mut Ui<'_>, row: &RowVm, surface: Color) {
    let mut checked = row.checked;
    let mut toggle_expand = false;
    let mut reveal = false;

    let bg_muted = ui.theme().muted;
    let cat_icon_col = cat_color_on_surface(row.category, if row.expanded { bg_muted } else { surface });

    // 单个圆角容器包裹行头与展开详情：收起时透明无框，展开时一体浅底托底
    if row.expanded {
        ui.column().w_fill().bg(bg_muted).rounded(12.0).px(10).py(8).gap(8).children(|ui| {
            row_header_ui(ui, row, &mut checked, &mut toggle_expand, cat_icon_col);
            draw_expanded_detail(ui, row, &mut reveal);
        });
    } else {
        ui.column().w_fill().rounded(12.0).px(10).py(6).gap(0).children(|ui| {
            row_header_ui(ui, row, &mut checked, &mut toggle_expand, cat_icon_col);
        });
    }

    if checked != row.checked {
        if checked { app.scan_hub.checked.insert(row.id.clone()); } else { app.scan_hub.checked.remove(&row.id); }
    }
    if toggle_expand {
        if row.expanded { app.scan_hub.expanded.remove(&row.id); } else { app.scan_hub.expanded.insert(row.id.clone()); }
    }
    if reveal {
        if let Some(p) = &row.reveal_path {
            fxcore::macos::reveal_in_finder(p);
        }
    }
}

fn draw_expanded_detail(ui: &mut Ui<'_>, row: &RowVm, reveal: &mut bool) {
    ui.column().w_fill().pl(28).pr(6).gap(6).children(|ui| {
        ui.text(&row.detail).text_size(13).line_height(20).w_fill();
        ui.row().w_fill().items_center().justify_between().gap(12).children(|ui| {
            let m_c = ui.theme().muted_foreground;
            ui.text(shorten_home(&row.path_hint)).mono().text_size(12).text_color(m_c).w_fill().truncate().tooltip(&row.path_hint);
            if row.reveal_path.is_some() {
                if ui.button("在访达中显示").small().ghost().clicked() {
                    *reveal = true;
                }
            }
        });
    });
}

fn row_header_ui(
    ui: &mut Ui<'_>,
    row: &RowVm,
    checked: &mut bool,
    toggle_expand: &mut bool,
    cat_icon_col: Color,
) {
    ui.row().w_fill().items_center().gap(10).children(|ui| {
        ui.checkbox(checked, "");
        ui.icon(category_icon(row.category)).size(16).text_color(cat_icon_col);
        ui.text(&row.title).text_size(14).line_height(20).font_medium().w_fill().truncate().tooltip(&row.title);
        if !row.default_selected {
            ui.badge("按需");
        }
        ui.text(format_bytes(row.size_bytes)).mono().text_size(13).w(92).text_align(cpui::Align::End);
        if ui.button(if row.expanded { "收起" } else { "详情" }).small().ghost().clicked() {
            *toggle_expand = true;
        }
    });
}

fn submit_clean(app: &mut FxClearApp) {
    let selected: Vec<&ScanEntry> = app.scan_hub.entries.iter().filter(|e| app.scan_hub.checked.contains(&e.id)).collect();
    if selected.is_empty() {
        return;
    }
    let plan = build_clean_plan(selected.iter().copied());
    if plan.items.is_empty() {
        app.toasts.push(("勾选的项目没有可执行的动作".into(), 1));
        return;
    }

    let mode = mode_from_index(app.scan_hub.mode_idx);
    app.scan_hub.pending_clean_ids = selected.iter().map(|e| e.id.clone()).collect();

    let mut warns: Vec<String> = Vec::new();
    if plan.has_non_vault_items {
        warns.push("本次勾选中包含安装账本注销、失效 Dock 图标移除：它们会按各自官方方式立即处理，不进保险箱/废纸篓。".to_string());
    }
    if mode != RemovalMode::Permanent && selected.iter().any(|e| e.category == ScanCategory::OrphanLeftover) {
        warns.push("卸载残留来自软件卸载后的遗留目录，铁证项最放心；标「按需」的项目建议确认来源软件确实不再使用。".to_string());
    }
    let extra_warning = if warns.is_empty() { None } else { Some(warns.join("\n")) };
    let item_n = plan.items.len();

    app.pending_exec = Some(PendingExec {
        kind: ExecKind::CleanScanAll,
        history_title: format!("统一扫描清理（{} 项）", item_n),
        dialog_title: format!("确认统一清理这 {} 个清理动作吗？", item_n),
        mode,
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
