//! 「应用管理 · 软件库」——「玻璃泡星云」⇄「成分胶囊抽屉」双舞台。
//!
//! 彻底跳出传统管理软件「左侧名单 + 右侧表格」的模式：
//! - 默认总览是错落分布的**玻璃圆泡群**（直径分档反映体积大小，大泡里是高清真实 App 图标，下方只留一行短名），
//!   圆润通透、没有方框表格的压抑感；也可一键切到「面积块」或「列表」。
//! - 点击任意泡泡进入解剖舱：上方彩色成分圆环 + **一排成分筛选胶囊**（缓存 / 配置 / 容器 / 账本…），点哪颗胶囊就只看哪类；
//!   下方明细用**圆形勾选点 + 整行点击**替代笨重 checkbox 方块，后果说明默认收起、点行尾小箭头就地舒展。

use std::collections::BTreeMap;

use cpui::{IconName, Sizing, Style, Ui};
use fxcore::models::{format_bytes, AppSource, AppTarget, LeftoverCategory, LeftoverItem, RemovalAction, RiskLevel};

use crate::state::FxClearApp;
use crate::views::common::fallback_icon_name;
use crate::views::kit;
use crate::views::shell::foundation_beam;
use crate::worker::{ExecKind, PendingExec};

const VIEW_BLOCK_KEY: &str = "apps_view_block";
const VIEW_LIST_KEY: &str = "apps_view_list";
const CAT_FILTER_PREFIX: &str = "apps_cat_focus:";

fn filtered_apps(app: &FxClearApp) -> Vec<AppTarget> {
    let q = app.app_search.trim().to_lowercase();
    app.apps
        .iter()
        .filter(|a| {
            if app.app_filter == 1 && (a.source == AppSource::HomebrewCask || a.source == AppSource::HomebrewFormula) {
                return false;
            }
            if app.app_filter == 2 && !(a.source == AppSource::HomebrewCask || a.source == AppSource::HomebrewFormula) {
                return false;
            }
            if app.app_filter == 3 && !a.is_running {
                return false;
            }
            if q.is_empty() {
                return true;
            }
            a.name.to_lowercase().contains(&q) || a.bundle_id.to_lowercase().contains(&q) || a.path.to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

fn bubble_tint(a: &AppTarget, is_dark: bool) -> cpui::Color {
    let palette = [0xE09138u32, 0x4E9AF5, 0x34C79A, 0xA78BFA, 0xEC6A5E, 0x38BDF8, 0xF472B6, 0xFBBF24];
    let hash: usize = a.name.bytes().fold(0usize, |acc, b| acc.wrapping_add((b as usize).wrapping_mul(7)));
    let base = cpui::Color::hex(palette[hash % palette.len()]);
    if is_dark {
        cpui::Color::hex(0x2A2622).mix(base, 0.20)
    } else {
        cpui::Color::hex(0xFCFBF8).mix(base, 0.15)
    }
}

pub fn render_apps_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.app_usage_loaded && !app.app_usage_loading && !app.apps.is_empty() {
        app.start_app_usage_scan();
    }
    if app.selected_app.is_some() {
        draw_autopsy_stage(app, ui);
    } else {
        draw_bubble_nebula(app, ui);
    }
}

// ============================================================================
// 态 1：玻璃泡星云总览
// ============================================================================
fn draw_bubble_nebula(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let is_list = app.history_open.contains(VIEW_LIST_KEY);
    let is_block = app.history_open.contains(VIEW_BLOCK_KEY) && !is_list;
    let is_bubble = app.history_open.contains("apps_view_bubble") && !is_list && !is_block;

    let all_filtered = filtered_apps(app);
    let total_filtered_bytes: u64 = all_filtered.iter().map(|a| a.size_bytes).sum();
    let app_count = all_filtered.len();

    // 顶行：搜索 + 过滤胶囊 + 视图切换
    ui.row().w_fill().px(22).pt(4).pb(6).items_center().justify_between().gap(12).children(|ui| {
        ui.row().items_center().gap(8).children(|ui| {
            ui.text_input(&mut app.app_search).placeholder("找软件…").icon(IconName::Search).w(180);
            ui.column().w_fill().children(|ui| {
                ui.tabs(&mut app.app_filter, &[(0usize, "全部"), (1, "普通应用"), (2, "Brew"), (3, "运行中")]);
            });
        });
        ui.row().items_center().gap(8).children(|ui| {
            let mc = ui.theme().muted_foreground;
            ui.text(format!("{app_count} 款 · {}", format_bytes(total_filtered_bytes))).text_size(12).text_color(mc);
            let mut view_idx = if is_list { 3 } else if is_block { 2 } else if is_bubble { 1 } else { 0 };
            ui.tabs(&mut view_idx, &[(0usize, "四象限"), (1, "泡泡"), (2, "方块"), (3, "列表")]);
            let new_mode = match view_idx { 3 => "list", 2 => "block", 1 => "bubble", _ => "quad" };
            let cur_mode = if is_list { "list" } else if is_block { "block" } else if is_bubble { "bubble" } else { "quad" };
            if new_mode != cur_mode {
                app.history_open.remove(VIEW_BLOCK_KEY);
                app.history_open.remove(VIEW_LIST_KEY);
                app.history_open.remove("apps_view_bubble");
                match new_mode {
                    "block" => { app.history_open.insert(VIEW_BLOCK_KEY.to_string()); }
                    "list" => { app.history_open.insert(VIEW_LIST_KEY.to_string()); }
                    "bubble" => { app.history_open.insert("apps_view_bubble".to_string()); }
                    _ => {}
                }
            }
            if ui.button("刷新列表").icon(IconName::Refresh).small().ghost().clicked() {
                if let Some(w) = app.waker.clone() { app.start_inventory(w); }
            }
        });
    });

    if app.apps_loading && app.apps.is_empty() {
        ui.row().gap(8).items_center().px(24).py(20).children(|ui| {
            ui.spinner();
            let mc = ui.theme().muted_foreground;
            ui.text("正在盘点本机应用…").text_size(13).text_color(mc);
        });
        return;
    }

    ui.column().w_fill().h_fill().children(|ui| {
        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().px(22).pt(6).pb(24).children(|ui| {
                if all_filtered.is_empty() {
                    ui.column().w_fill().py(40).items_center().children(|ui| {
                        let mc = ui.theme().muted_foreground;
                        ui.icon(IconName::Layers).size(26).text_color(mc);
                        ui.text("没有找到匹配的应用").text_size(14).mt(10);
                    });
                    return;
                }

                if is_list {
                    draw_list_view(app, ui, &all_filtered);
                } else if is_block {
                    draw_bento_blocks(app, ui, &all_filtered);
                } else if is_bubble {
                    draw_bubbles(app, ui, &all_filtered);
                } else {
                    draw_quadrant_matrix(app, ui, &all_filtered);
                }
            });
        });
    });
}

/// 玻璃泡星云：圆形气泡按体积映射直径（68~134px），按底边对齐混排成一堆圆润错落的彩色玻璃珠。
fn draw_bubbles(app: &mut FxClearApp, ui: &mut Ui<'_>, items: &[AppTarget]) {
    let mut sorted = items.to_vec();
    sorted.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes).then(a.name.cmp(&b.name)));

    let max_sz = sorted.iter().map(|a| a.size_bytes).max().unwrap_or(1).max(1);
    let is_dark = ui.theme().background.r < 0.4;
    let mut picked: Option<AppTarget> = None;

    // 30 颗主泡（6 排 × 5 颗居中混排），小余量切列表看
    let show: Vec<AppTarget> = sorted.iter().take(30).cloned().collect();
    // 排序稍微打散一点节奏，避免每一排都是从大到小阶梯：奇偶交错取，让大泡小泡自然相邻
    let mut mix_order: Vec<usize> = Vec::new();
    let mut lo = 0usize;
    let mut hi = show.len();
    while lo < hi {
        mix_order.push(lo);
        lo += 1;
        if lo < hi {
            hi -= 1;
            mix_order.push(hi);
        }
    }
    let mixed: Vec<AppTarget> = mix_order.iter().map(|&i| show[i].clone()).collect();

    ui.column().w_fill().pt(10).pb(10).gap(8).children(|ui| {
        for row_chunk in mixed.chunks(6) {
            ui.row().w_fill().items_end().justify_center().gap(26.0).pt(6).pb(4).children(|ui| {
                for a in row_chunk {
                    let ratio = (a.size_bytes as f32 / max_sz as f32).sqrt();
                    let d = 62.0 + ratio * 70.0; // 62 ~ 132 px
                    if let Some(t) = draw_single_bubble(ui, a, app, d, is_dark) {
                        picked = Some(t);
                    }
                }
            });
        }
        if sorted.len() > 30 {
            if ui.button(format!("其余 {} 款小体积应用，点这里切列表查看 ▸", sorted.len() - 30)).small().ghost().clicked() {
                app.history_open.insert(VIEW_LIST_KEY.to_string());
            }
        }
    });

    if let Some(t) = picked { app.select_app(t); }
}

fn draw_single_bubble(ui: &mut Ui<'_>, a: &AppTarget, app: &mut FxClearApp, diameter: f32, is_dark: bool) -> Option<AppTarget> {
    let bmp = app.icons.get(&a.path);
    let bg = bubble_tint(a, is_dark);
    let icon_sz = (diameter * 0.54).clamp(30.0, 62.0);
    let name = a.name.clone();
    let sz_s = if a.size_known { format_bytes(a.size_bytes) } else { "…".to_string() };
    let mut clicked = false;

    // 外层垂直列把「正圆泡」与「泡下居中文本」包成一个原子单元，避免被外层 row 拆成左右并排
    ui.column().items_center().gap(6.0).children(|ui| {
        let (_, resp) = ui.container(
            Style::column().w(Sizing::Fixed(diameter)).h(Sizing::Fixed(diameter)).bg(bg).rounded(diameter * 0.5).items_center().center()
        ).children_with_response(|ui| {
            if let Some(b) = &bmp {
                ui.image(b).size(icon_sz, icon_sz);
            } else {
                let first_ch = name.chars().next().unwrap_or('A').to_string();
                let c = crate::views::kit::hue_on(0xF2A44E, bg);
                ui.canvas(icon_sz, icon_sz).paint(move |p| {
                    let f = cpui::Font::ui((icon_sz * 0.55).round()).bold();
                    let tw = p.measure(f, &first_ch);
                    p.text(f, ((icon_sz - tw) * 0.5, icon_sz * 0.2), first_ch, c);
                });
            }
        });
        if resp.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
        if resp.clicked() { clicked = true; }

        ui.column().items_center().gap(1.0).children(|ui| {
            ui.text(&name).text_size(12).font_medium().line_height(16);
            ui.text(&sz_s).text_size(12).mono().muted().line_height(14);
        });
    });

    if clicked { Some(a.clone()) } else { None }
}

/// 四象限频率×空间矩阵：按真实最后打开时间与体积把已装软件归入四个象限，支持点象限聚焦与点软件直达解剖舱。
fn draw_quadrant_matrix(app: &mut FxClearApp, ui: &mut Ui<'_>, items: &[AppTarget]) {
    let now_ts = fxcore::fsutil::now_timestamp();
    let mut buckets: [Vec<(AppTarget, f32, i64)>; 4] = Default::default();

    for a in items {
        if a.is_system { continue; } // 系统自带应用不参与卸载决策象限
        let (last_ts, cnt) = app.app_usage_map.get(&a.path).copied().unwrap_or((0, 0));
        let last_opt = if last_ts > 0 { Some(last_ts) } else { None };
        let fresh = fxcore::fsutil::app_usage_freshness(now_ts, last_opt, cnt);
        let q = fxcore::fsutil::classify_app_quadrant(a.size_bytes, fresh);
        buckets[q as usize].push((a.clone(), fresh, last_ts));
    }

    // 排序策略：左上/右上按体积从大到小（最占地方的排最前），左下/右下按新鲜度从冷到热
    for (q, b) in buckets.iter_mut().enumerate() {
        if q == 0 || q == 1 {
            b.sort_by(|a, b| b.0.size_bytes.cmp(&a.0.size_bytes));
        } else {
            b.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        }
    }

    // 当前聚焦的象限（默认左上 0 = 大空间吃灰，卸载收益最高）
    let mut focus_q: usize = 0;
    for q in 0..4usize {
        if app.history_open.contains(&format!("app_quad_focus:{q}")) {
            focus_q = q;
            break;
        }
    }
    let mut pick_focus: Option<usize> = None;
    let mut open_app: Option<AppTarget> = None;

    // 象限元数据：标题、行动指引、主色 hex
    let meta: [(usize, &str, &str, u32); 4] = [
        (0, "大件吃灰", "很久没用还占地方 · 卸载收益最高", 0xEC6A5E),
        (1, "高频大户", "天天在用别卸载 · 点它只清缓存", 0xE09138),
        (3, "冷宫小件", "很少打开但体积小 · 留着不占地", 0x94A3B8),
        (2, "常用轻骑兵", "常用又轻巧 · 保持就好", 0x34C79A),
    ];
    let is_dark = ui.theme().background.r < 0.4;

    ui.column().w_fill().pt(2).pb(8).children(|ui| {
        // 顶部频率坐标轴提示行（极简）
        ui.row().w_fill().justify_between().items_center().px(4).pb(6).children(|ui| {
            ui.text("← 超 14 天未用 / 未打开过（左）　·　使用频率　·　近 14 天常用（右）→").text_size(12).muted();
            ui.row().items_center().gap(8).children(|ui| {
                if app.app_usage_loading {
                    ui.spinner();
                    ui.text("读取真实打开记录…").text_size(12).muted();
                } else {
                    ui.text("界线：14 天 · 256 MB").text_size(12).mono().muted().tooltip("X 轴以最后打开时间是否超过 14 天划分频率高低；Y 轴以 256 MB 体积划分大小");
                }
            });
        });

        // 2×2 矩阵四格（左上0 / 右上1；左下3 / 右下2）
        for row_qs in [meta[..2].to_vec(), meta[2..].to_vec()] {
            ui.row().w_fill().h(148.0).gap(10).items_stretch().pb(8).children(|ui| {
                for (q_id, title, sub, hex) in row_qs {
                    let list = &buckets[q_id];
                    let total_b: u64 = list.iter().map(|x| x.0.size_bytes).sum();
                    let base_color = kit::hue_on(hex, ui.theme().surface);
                    let bg = if is_dark {
                        base_color.alpha(0.12)
                    } else {
                        base_color.alpha(0.10)
                    };
                    let focused = focus_q == q_id;
                    let border_c = if focused { base_color } else { base_color.alpha(0.25) };

                    let (_, resp) = ui.container(
                        Style::column().w_fill().h_fill().bg(bg).rounded(14.0).px(12.0).py(9.0).gap(6.0).border(if focused { 1 } else { 1 }, border_c)
                    ).children_with_response(|ui| {
                        ui.row().w_fill().justify_between().items_center().children(|ui| {
                            ui.row().items_center().gap(7.0).children(|ui| {
                                kit::status_dot(ui, base_color);
                                ui.text(title).text_size(14).font_medium().line_height(19);
                            });
                            ui.text(format!("{} 款 · {}", list.len(), format_bytes(total_b))).text_size(12).mono().text_color(base_color);
                        });
                        ui.text(sub).text_size(12).muted().line_clamp(1);

                        // 象限内小软件胶囊阵（一行 3 个，展示前 6 个 + 剩余提示）
                        // 严格固定 2 行 × 3 格（前 5 个软件 + 第 6 格「+N」聚焦入口），高度恒定绝不溢出
                        ui.column().w_fill().gap(5.0).pt(4).children(|ui| {
                            draw_quad_cell_row(ui, list, 0..3, q_id, focused, base_color, is_dark, &mut open_app, &mut pick_focus);
                            draw_quad_cell_row(ui, list, 3..6, q_id, focused, base_color, is_dark, &mut open_app, &mut pick_focus);
                        });
                    });

                    if resp.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                    if resp.clicked() { pick_focus = Some(q_id); }
                }
            });
        }

        // 底部：当前聚焦象限的软件明细（带「多久没打开」与快捷处理按钮）
        let cur_meta = meta.iter().find(|m| m.0 == focus_q).unwrap_or(&meta[0]);
        let cur_title = cur_meta.1;
        let cur_col = kit::hue_on(cur_meta.3, ui.theme().surface);
        let panel_bg = ui.theme().surface;
        kit::section_title(ui, &format!("{cur_title} · 明细"));

        ui.column().w_fill().bg(panel_bg).rounded(14.0).px(12.0).py(8.0).gap(3.0).children(|ui| {
            let f_list = &buckets[focus_q];
            if f_list.is_empty() {
                ui.column().w_fill().py(8).children(|ui| { ui.text("这个象限里暂时没有应用，太棒了 ✓").text_size(13).muted(); });
            }
            for (a, _, last_ts) in f_list.iter().take(24) {
                let bmp = app.icons.get(&a.path);
                let nm = a.name.clone();
                let sz = format_bytes(a.size_bytes);
                let ago_s = if *last_ts > 0 {
                    let days = ((now_ts - last_ts).max(0)) / 86400;
                    if days == 0 { "今天用过".to_string() } else if days < 30 { format!("{days} 天前用过") } else { format!("{} 个月没打开", (days / 30).max(1)) }
                } else {
                    "未检测到打开记录".to_string()
                };
                let mut act = false;
                kit::clean_row(ui, false, |ui| {
                    ui.row().w_fill().items_center().gap(10).children(|ui| {
                        if let Some(b) = &bmp {
                            ui.image(b).size(28, 28);
                        } else {
                            kit::icon_tile(ui, fallback_icon_name(a.is_brew_formula()), cur_col, 28.0);
                        }
                        ui.text(nm).text_size(13).font_medium().line_height(19).w_fill().truncate();
                        ui.text(ago_s).text_size(12).text_color(cur_col);
                        ui.text(sz).text_size(12).mono().w(80).text_align(cpui::Align::End);
                        let act_label = match focus_q { 0 => "去卸载", 1 => "清缓存", 2 => "看看", _ => "去清理" };
                        if ui.button(act_label).small().outline().clicked() {
                            act = true;
                        }
                    });
                });
                if act { open_app = Some(a.clone()); }
            }
            if f_list.len() > 24 {
                ui.text(format!("共 {} 款，其余可在上方搜索框定位具体名称", f_list.len())).text_size(12).muted().mt(4);
            }
        });
    });

    if let Some(q) = pick_focus {
        // 如果点击的是内部格子已跳转 app，这里避免同帧覆盖：仅当没 open_app 时更新焦点
        if open_app.is_none() {
            for old in 0..4 { app.history_open.remove(&format!("app_quad_focus:{old}")); }
            app.history_open.insert(format!("app_quad_focus:{q}"));
        }
    }
    if let Some(t) = open_app {
        // 若目标是高频大户或大件吃灰等，进入解剖舱即可选择只清缓存或卸载
        app.select_app(t);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_quad_cell_row(
    ui: &mut Ui<'_>,
    list: &[(AppTarget, f32, i64)],
    range: std::ops::Range<usize>,
    q_id: usize,
    focused: bool,
    base_color: cpui::Color,
    is_dark: bool,
    open_app: &mut Option<AppTarget>,
    pick_focus: &mut Option<usize>,
) {
    let row_items: Vec<&(AppTarget, f32, i64)> = list.iter().skip(range.start).take(range.end - range.start).collect();
    let bg_c = if is_dark { cpui::Color::hex(0x1C1A19).alpha(0.35) } else { cpui::Color::hex(0xFFFFFF).alpha(0.6) };
    let mut more_hit = false;
    ui.row().w_fill().h(28.0).gap(5.0).items_stretch().children(|ui| {
        for (slot, item) in row_items.iter().enumerate() {
            // 最后一格若后面还有剩余应用，显示「+N」直达聚焦明细
            let is_more_slot = range.start + slot == 5 && list.len() > 5;
            if is_more_slot {
                let more_n = list.len() - 5;
                let border_c = base_color.alpha(if focused { 0.9 } else { 0.45 });
                let (_, cr) = ui.container(
                    Style::row().w_fill().h(28.0).bg(base_color.alpha(0.22)).rounded(8.0).border(1, border_c).justify_center().items_center()
                ).children_with_response(|ui| {
                    ui.text(format!("+{more_n} 款")).text_size(12).font_medium().text_color(base_color);
                });
                if cr.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                if cr.clicked() { more_hit = true; }
            } else {
                let (a, _, _) = item;
                let nm = a.name.clone();
                let sz = format_bytes(a.size_bytes);
                let mut cell_clicked = false;
                let (_, cr) = ui.container(
                    Style::row().w_fill().h(28.0).bg(bg_c).rounded(8.0).px(6.0).gap(4.0).items_center()
                ).children_with_response(|ui| {
                    ui.text(nm).text_size(12).font_medium().w_fill().truncate();
                    ui.text(sz).text_size(12).mono().muted();
                });
                if cr.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                if cr.clicked() { cell_clicked = true; }
                if cell_clicked { *open_app = Some(a.clone()); }
            }
        }
        // 不足 3 格补齐等宽空位
        for _ in row_items.len()..3 {
            ui.column().w_fill().children(|_| {});
        }
    });
    if more_hit {
        *pick_focus = Some(q_id);
    }
}

fn draw_bento_blocks(app: &mut FxClearApp, ui: &mut Ui<'_>, items: &[AppTarget]) {
    let mut sorted = items.to_vec();
    sorted.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    let surface = ui.theme().surface;
    let is_dark = ui.theme().background.r < 0.4;
    let mut picked: Option<AppTarget> = None;

    ui.column().w_fill().gap(10).pt(4).children(|ui| {
        let chunks: Vec<&[AppTarget]> = sorted[..sorted.len().min(120)].chunks(4).collect();
        for row_items in chunks {
            ui.row().w_fill().gap(10).items_stretch().children(|ui| {
                for a in row_items {
                    let bmp = app.icons.get(&a.path);
                    let name = a.name.clone();
                    let sz_str = if a.size_known { format_bytes(a.size_bytes) } else { "…".to_string() };
                    let bg = bubble_tint(a, is_dark);
                    let mut go = false;

                    let (_, resp) = ui.container(Style::row().w_fill().bg(bg).rounded(14.0).p(12.0).gap(10.0).items_center()).children_with_response(|ui| {
                        if let Some(b) = &bmp {
                            ui.image(b).size(38, 38);
                        } else {
                            kit::icon_tile(ui, fallback_icon_name(a.is_brew_formula()), kit::hue_on(0x4E9AF5, surface), 38.0);
                        }
                        ui.column().w_fill().gap(3).children(|ui| {
                            ui.text(&name).text_size(13).font_medium().truncate().tooltip(&name);
                            ui.text(&sz_str).text_size(12).mono().muted();
                        });
                    });
                    if resp.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                    if resp.clicked() { go = true; }
                    if go { picked = Some(a.clone()); }
                }
            });
        }
    });

    if let Some(t) = picked { app.select_app(t); }
}

fn draw_list_view(app: &mut FxClearApp, ui: &mut Ui<'_>, items: &[AppTarget]) {
    let mut sorted = items.to_vec();
    sorted.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    let mut picked: Option<AppTarget> = None;

    ui.column().w_fill().gap(3).pt(4).children(|ui| {
        for a in sorted.iter().take(250) {
            let bmp = app.icons.get(&a.path);
            let name = a.name.clone();
            let sz_str = if a.size_known { format_bytes(a.size_bytes) } else { "…".to_string() };
            let sub = a.source.label().to_string();
            let go_btn_label = format!("解剖 {}", a.name);
            let mut go = false;

            kit::clean_row(ui, false, |ui| {
                ui.row().w_fill().items_center().gap(10).children(|ui| {
                    if let Some(b) = &bmp {
                        ui.image(b).size(30, 30);
                    } else {
                        kit::icon_tile(ui, fallback_icon_name(a.is_brew_formula()), kit::hue_on(0x4E9AF5, ui.theme().surface), 30.0);
                    }
                    ui.text(name).text_size(14).font_medium().w_fill().truncate();
                    ui.text(sub).text_size(12).muted();
                    if a.is_running { ui.badge("运行中").success(); }
                    ui.text(sz_str).text_size(13).mono().w(90).text_align(cpui::Align::End);
                    if ui.button(go_btn_label).small().ghost().tooltip("进入成分解剖").clicked() {
                        go = true;
                    }
                });
            });
            if go { picked = Some(a.clone()); }
        }
    });

    if let Some(t) = picked { app.select_app(t); }
}

// ============================================================================
// 态 2：成分胶囊抽屉解剖舱
// ============================================================================
fn category_color(cat: LeftoverCategory) -> u32 {
    match cat {
        LeftoverCategory::Caches | LeftoverCategory::Logs => 0x2FBF8F,
        LeftoverCategory::Preferences => 0x4E9AF5,
        LeftoverCategory::ApplicationSupport => 0xA78BFA,
        LeftoverCategory::Containers | LeftoverCategory::GroupContainers => 0x38BDF8,
        LeftoverCategory::LaunchAgents | LeftoverCategory::LaunchDaemons | LeftoverCategory::Helpers => 0xE09138,
        LeftoverCategory::Receipts => 0xEC6A5E,
        _ => 0x9CA3AF,
    }
}

fn draw_autopsy_stage(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    let target = app.selected_app.clone().unwrap();

    // 当前成分胶囊筛选（存在 history_open 中 key = "apps_cat_focus:<order>"，缺省 = 全部）
    let mut active_cat_order: Option<u32> = None;
    for it in &app.leftovers {
        let k = format!("{}{}", CAT_FILTER_PREFIX, it.category.order());
        if app.history_open.contains(&k) {
            active_cat_order = Some(it.category.order());
            break;
        }
    }

    // 顶部解剖头部：返回泡群 + 应用身份 + 重扫
    ui.row().w_fill().px(22).pt(4).pb(4).items_center().justify_between().gap(14).children(|ui| {
        ui.row().items_center().gap(12).children(|ui| {
            if ui.button("‹ 全部应用").small().outline().icon(IconName::Layers).clicked() {
                app.selected_app = None;
            }
            let bmp = app.icons.get(&target.path);
            if let Some(b) = &bmp {
                ui.image(b).size(38, 38);
            } else {
                kit::icon_tile(ui, fallback_icon_name(target.is_brew_formula()), kit::hue_on(0x4E9AF5, ui.theme().surface), 38.0);
            }
            ui.column().gap(2).items_start().children(|ui| {
                ui.row().items_center().gap(8).children(|ui| {
                    ui.text(&target.name).font_bold().text_size(20).line_height(25);
                    if target.is_running { ui.badge("运行中").warning(); }
                    if target.source == AppSource::HomebrewCask { ui.badge("Brew Cask").primary(); }
                    else if target.is_brew_formula() { ui.badge("Formula").primary(); }
                });
                let bid = if target.bundle_id.is_empty() { "无 Bundle ID" } else { target.bundle_id.as_str() };
                ui.text(bid).text_size(12).muted();
            });
        });
        if app.scanning {
            ui.row().gap(8).items_center().children(|ui| {
                ui.spinner();
                let mc = ui.theme().muted_foreground;
                ui.text("挖掘残留中…").text_size(12).text_color(mc);
            });
        } else if ui.button("重新挖残留").small().outline().icon(IconName::Refresh).clicked() {
            if let Some(w) = app.waker.clone() {
                app.start_leftover_scan(target.clone(), w);
            }
        }
    });

    if target.is_system {
        ui.column().w_fill().px(26).py(20).children(|ui| {
            ui.text("macOS 系统自带应用受 SIP 保护，不支持卸载").text_size(14);
        });
        return;
    }

    let total_leftover: u64 = app.leftovers.iter().map(|i| i.size_bytes).sum();
    let sel_bytes: u64 = app.leftovers.iter().filter(|i| app.checked.contains(&i.id)).map(|i| i.size_bytes).sum();
    let sel_count = app.checked.len();
    let body_sz = target.size_bytes;
    let surface = ui.theme().surface;

    let mut cat_buckets: Vec<(LeftoverCategory, u64)> = Vec::new();
    {
        let mut map: BTreeMap<u32, (LeftoverCategory, u64)> = BTreeMap::new();
        for it in &app.leftovers {
            map.entry(it.category.order()).or_insert_with(|| (it.category, 0)).1 += it.size_bytes;
        }
        for (_, (cat, sz)) in map { cat_buckets.push((cat, sz)); }
    }

    let ring_colors: Vec<cpui::Color> = cat_buckets.iter().map(|(c, _)| kit::hue_on(category_color(*c), surface)).collect();
    let ring_vals: Vec<u64> = cat_buckets.iter().map(|(_, b)| *b).collect();

    // ===== 中部：左成分大圆环 + 右成分筛选胶囊网格与全选快捷按钮 =====
    ui.column().w_fill().px(20).pt(4).pb(6).children(|ui| {
        kit::panel(ui, |ui| {
            ui.row().w_fill().items_center().gap(22).children(|ui| {
                let body_col = kit::hue_on(0xE09138, surface);
                let rc_draw = ring_colors.clone();
                ui.canvas(166, 166).paint(move |p| {
                    let (cx, cy, r) = (83.0, 83.0, 58.0);
                    p.circle((cx, cy), r, 16.0, body_col.alpha(0.15));
                    let tot = (body_sz + ring_vals.iter().sum::<u64>()).max(1);
                    let mut cur = -std::f32::consts::FRAC_PI_2;
                    let b_span = (body_sz as f32 / tot as f32).max(0.03) * std::f32::consts::TAU;
                    let mut path = cpui::Path::new();
                    path.arc((cx, cy), r, cur, cur + b_span - 0.03);
                    p.stroke_path(&path, cpui::StrokeStyle::new(16.0).cap(cpui::LineCap::Round), body_col);
                    cur += b_span;
                    for (i, &v) in ring_vals.iter().enumerate() {
                        if v == 0 { continue; }
                        let span = (v as f32 / tot as f32) * std::f32::consts::TAU;
                        if span > 0.04 {
                            let mut pp = cpui::Path::new();
                            pp.arc((cx, cy), r, cur + 0.015, cur + span - 0.015);
                            p.stroke_path(&pp, cpui::StrokeStyle::new(16.0).cap(cpui::LineCap::Round), rc_draw[i]);
                        }
                        cur += span;
                    }
                    p.text(cpui::Font::ui(12.0), (cx - 18.0, cy - 23.0), "总占用", p.theme().muted_foreground);
                    let fs = format_bytes(body_sz + total_leftover);
                    let tw = p.measure(cpui::Font::ui(19.0).bold(), &fs);
                    p.text(cpui::Font::ui(19.0).bold(), (cx - tw * 0.5, cy - 2.0), &fs, p.theme().foreground);
                });

                // 右：成分筛选胶囊行 + 快捷勾选按钮（保留测试按钮 label）
                let mut pick_filter: Option<Option<u32>> = None;
                let mut select_all = false;
                let mut select_clean = false;
                let mut select_none = false;

                ui.column().w_fill().gap(10).items_start().children(|ui| {
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        // 胶囊：全部 + 本体 + 各类（点击就地过滤下方抽屉）
                        let is_all = active_cat_order.is_none();
                        let mut b_all = ui.button("全部").small();
                        b_all = if is_all { b_all.primary() } else { b_all.ghost() };
                        if b_all.clicked() { pick_filter = Some(None); }

                        for (i, (cat, _sz)) in cat_buckets.iter().take(4).enumerate() {
                            let sel = active_cat_order == Some(cat.order());
                            let mut b = ui.button(cat.title()).small();
                            b = if sel { b.primary() } else { b.outline() };
                            if b.clicked() { pick_filter = Some(Some(cat.order())); }
                            let _ = i;
                        }
                    });

                    ui.row().w_fill().justify_between().items_center().pt(2).children(|ui| {
                        ui.row().gap(8).items_center().children(|ui| {
                            if ui.button("全选").small().ghost().clicked() { select_all = true; }
                            if ui.button("仅安全+常规").small().ghost().clicked() { select_clean = true; }
                            if ui.button("全不选").small().ghost().clicked() { select_none = true; }
                        });
                        ui.text(format!("已勾 {} 项", sel_count)).text_size(12).muted();
                    });
                });

                if let Some(f) = pick_filter {
                    // 先清掉旧的成分筛选标记，再写新的
                    let keys: Vec<String> = app.history_open.iter().filter(|k| k.starts_with(CAT_FILTER_PREFIX)).cloned().collect();
                    for k in keys { app.history_open.remove(&k); }
                    if let Some(ord) = f {
                        app.history_open.insert(format!("{}{}", CAT_FILTER_PREFIX, ord));
                    }
                }
                if select_all {
                    app.checked = app.leftovers.iter().map(|i| i.id.clone()).collect();
                    app.unchecked_manual.clear();
                } else if select_clean {
                    app.checked = app.leftovers.iter().filter(|i| matches!(i.risk, RiskLevel::Safe | RiskLevel::Standard)).map(|i| i.id.clone()).collect();
                    app.unchecked_manual = app.leftovers.iter().filter(|i| !app.checked.contains(&i.id)).map(|i| i.id.clone()).collect();
                } else if select_none {
                    app.checked.clear();
                    app.unchecked_manual = app.leftovers.iter().map(|i| i.id.clone()).collect();
                }
            });
        });
    });

    // ===== 下方成分抽屉明细（圆点勾选替代方块 checkbox，整行点击切换；详情就地展开） =====
    let mut shown: Vec<LeftoverItem> = app.leftovers.iter()
        .filter(|i| active_cat_order.map(|o| i.category.order() == o).unwrap_or(true))
        .cloned()
        .collect();
    shown.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));

    ui.column().w_fill().h_fill().children(|ui| {
        ui.scroll().w_fill().h_fill().children(|ui| {
            ui.column().w_fill().px(20).pt(2).pb(12).gap(2).children(|ui| {
                if shown.is_empty() && !app.scanning {
                    ui.column().w_fill().px(4).py(14).children(|ui| {
                        ui.text("这一类很干净，没有发现可清理项 ✓").text_size(13).muted();
                    });
                }

                for it in shown {
                    draw_circle_check_row(app, ui, &it);
                }
            });
        });

        // 底部操作台（全页唯一卸载按钮）
        let checked_items: Vec<&LeftoverItem> = app.leftovers.iter().filter(|i| app.checked.contains(&i.id)).collect();
        let sel_n = checked_items.len();
        let admin_n = checked_items.iter().filter(|i| i.needs_admin).count();
        let has_cmd = checked_items.iter().any(|i| matches!(it_action(i), RemovalAction::Command(_)));
        let est: u64 = checked_items.iter().map(|i| i.size_bytes).sum();

        foundation_beam(ui, |ui| {
            ui.column().w_fill().gap(2).items_start().children(|ui| {
                ui.text(format!("已选 {sel_n} 项 · 合计约 {}", format_bytes(est))).font_medium().text_size(14);
                if admin_n > 0 {
                    let wc = crate::theme::status_text_on_panels(ui.theme().warning, ui.theme());
                    ui.text(format!("含 {admin_n} 项需密码授权")).text_size(12).text_color(wc);
                } else if sel_bytes > body_sz && sel_count > 1 {
                    ui.text("隐藏残留比本体还大，清掉真清爽").text_size(12).muted();
                }
            });

            let mut mode_val = app.app_mode_idx;
            ui.tabs(&mut mode_val, &[(0usize, "保险箱暂存"), (1, "移废纸篓"), (2, "彻底删除")]);
            if mode_val != app.app_mode_idx {
                app.app_mode_idx = mode_val;
            }

            if ui.button("卸载并清理…").danger().disabled(sel_n == 0 || app.exec_running || app.scanning).clicked() {
                let planned: Vec<_> = checked_items.iter().map(|i| fxcore::removal::planned_from_leftover(i)).collect();
                app.pending_exec = Some(PendingExec {
                    kind: ExecKind::UninstallApp,
                    history_title: format!("卸载 {}", target.name),
                    dialog_title: format!("确认卸载并清理 {}？", target.name),
                    mode: crate::views::common::mode_from_index(app.app_mode_idx),
                    items: planned,
                    terminate_app: if target.path.ends_with(".app") { Some((target.bundle_id.clone(), target.path.clone())) } else { None },
                    target: Some(target.clone()),
                    admin_count: admin_n,
                    has_command: has_cmd,
                    est_bytes: est,
                    extra_warning: None,
                });
                app.open_confirm_now = true;
            }
        });
    });
}

/// 圆点勾选胶囊行：左边一个自绘圆环勾点，中间名称与标签，右边体积 + 「详情」展开。
fn draw_circle_check_row(app: &mut FxClearApp, ui: &mut Ui<'_>, it: &LeftoverItem) {
    let iid = it.id.clone();
    let key = format!("leftover:{}", it.id);
    let expanded = app.expanded_rows.contains(&key);
    let mut checked_now = app.checked.contains(&it.id);
    let mut toggle_detail = false;
    let mut toggle_check = false;

    let surface = ui.theme().surface;
    let row_bg = if checked_now {
        if ui.theme().background.r < 0.4 { ui.theme().accent.alpha(0.11) } else { ui.theme().accent.alpha(0.09) }
    } else {
        ui.theme().surface
    };

    let btxt = match &it.action {
        RemovalAction::PkgutilForget(_) => ("pkg 注销", 1),
        RemovalAction::Command(_) => ("官方命令", 1),
        _ if it.needs_admin => ("需授权", 2),
        _ => match it.risk {
            RiskLevel::Safe => ("安全", 0),
            RiskLevel::Standard => ("常规", 4),
            RiskLevel::Caution => ("谨慎", 2),
            RiskLevel::Sensitive => ("敏感", 3),
        },
    };
    let icon_c = kit::hue_on(category_color(it.category), surface);
    let sz_s = format_bytes(it.size_bytes);
    let name_c = it.name.clone();

    // 左侧勾选圆点与标题区域整块响应点击（标准 ui.container + children_with_response）
    let (_, resp) = ui.container(
        Style::column().w_fill().bg(row_bg).rounded(12.0).px(12.0).py(9.0).gap(6.0)
    ).children_with_response(|ui| {
        ui.row().w_fill().items_center().gap(10).children(|ui| {
            // 圆形勾选指示
            let cc = ui.theme().accent;
            let ring_c = ui.theme().border_strong;
            ui.canvas(20, 20).paint(move |p| {
                if checked_now {
                    p.rounded(cpui::Rect::new(0.0, 0.0, 20.0, 20.0), 10.0, cc);
                    p.icon(IconName::Check, cpui::Rect::new(4.0, 4.0, 12.0, 12.0), ui_accent_fg_hex());
                } else {
                    p.circle((10.0, 10.0), 8.5, 1.6, ring_c);
                }
            });
            ui.text(name_c).text_size(14).font_medium().line_height(20).w_fill().truncate();
            ui.badge(btxt.0);
            let _ = btxt.1;
            ui.text(sz_s).text_size(13).mono().w(88).text_align(cpui::Align::End);
            if ui.button(if expanded { "收起" } else { "详情" }).small().ghost().clicked() {
                toggle_detail = true;
            }
        });
        if expanded {
            kit::detail_body(ui, &it.reason, if it.path.is_empty() { None } else { Some(it.path.as_str()) });
        }
        let _ = icon_c;
    });

    if resp.hovered() {
        ui.set_cursor(cpui::CursorIcon::Pointer);
    }
    // 只有点在详情按钮以外的行区域才切换勾选（用 rect 判断点击坐标落在行左侧非按钮区）
    if resp.clicked() && !toggle_detail {
        if let Some((mx, _)) = ui.pointer() {
            let rel_x = mx - resp.rect().x;
            // 排除最右侧约 86px 的详情按钮区
            if rel_x < resp.rect().w - 90.0 {
                toggle_check = true;
            }
        }
    }

    if toggle_check {
        checked_now = !checked_now;
        if checked_now {
            app.checked.insert(iid.clone());
            app.unchecked_manual.remove(&iid);
        } else {
            app.checked.remove(&iid);
            app.unchecked_manual.insert(iid);
        }
    }
    if toggle_detail {
        if expanded { app.expanded_rows.remove(&key); } else { app.expanded_rows.insert(key); }
    }
}

fn ui_accent_fg_hex() -> cpui::Color { cpui::Color::hex(0xFFFFFF) }

fn it_action(it: &LeftoverItem) -> &RemovalAction { &it.action }
