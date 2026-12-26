//! 澄净统一视觉组件库（Design Kit）——所有功能模块共享同一套排版、图形与动效原语。
//!
//! 设计纪律（源自 Cuvii《字体排版》审核结论）：
//! - 字号梯度：12（标签/路径/元信息）、13（正文/说明）、14（列表主标题）、15（模块小标题）、20（页面标题）、40（Hero 主数字）。
//! - 行高：标题 1.25~1.3 倍，正文 1.5~1.55 倍（13px 配 20px 行高）。
//! - 字重：只用原生打包的 400 Regular / 500 Medium / 700 Bold（禁用 600 假粗）。
//! - 分组：内紧外松（组内 4~8px，组间 20~28px），无逐行分割线、无卡套卡边框。
//! - 文字说明不弱化：安全后果说明用 13px 正常正文色，不叠 11px 灰字；默认收起、点击就地展开。
//! - 状态色：图形圆点/进度条用鲜亮原色，文字与图标颜色一律经 `status_text_on_panels` 保证 WCAG AA。

use std::collections::HashSet;
use cpui::{Color, IconName, Rect, Ui};

use crate::theme::status_text_on_panels;
use crate::views::common::shorten_home;

/// 图形用途（进度条、圆点、弧段）的鲜亮状态色
/// 文字/图标用途的状态色（已在 surface 与 background 上双重保证 WCAG AA ≥ 4.5:1）
/// 指定色相在校准底色上可直接作为文字/图标使用的颜色
pub fn hue_on(hex: u32, surface: Color) -> Color {
    crate::theme::readable_text(Color::hex(hex), surface)
}

/// 柔和圆角图标块（纯图形，不带文字）：底色为该色相 15% 柔染 + 矢量图标居中
pub fn icon_tile(ui: &mut Ui<'_>, icon: IconName, color: Color, size: f32) {
    let size = size.max(18.0);
    ui.canvas(size, size).paint(move |p| {
        let r = (size * 0.28).min(10.0);
        p.rounded(Rect::new(0.0, 0.0, size, size), r, color.alpha(0.15));
        let isz = size * 0.56;
        let o = (size - isz) * 0.5;
        p.icon(icon, Rect::new(o, o, isz, isz), color);
    });
}

/// 页面统一页头：图标块 + 20px 粗标题（行高 26）+ 右侧操作区，无副标题长文
/// 无框参数概览轨：图标 + 22px 粗数字 + 12px 标签，靠 28px 组间距分组，不用卡片框
pub fn stat_rail(ui: &mut Ui<'_>, items: &[(&str, String, IconName)]) {
    let theme = ui.theme();
    let accent = status_text_on_panels(theme.accent, theme);
    ui.row().w_fill().px(24).pt(4).pb(10).gap(28).items_center().children(|ui| {
        for (label, value, icon) in items.iter() {
            ui.row().gap(9).items_center().children(|ui| {
                ui.icon(*icon).size(18.0).text_color(accent);
                ui.column().gap(1).children(|ui| {
                    ui.text(value.clone()).font_bold().text_size(21).line_height(26).truncate();
                    ui.text(*label).text_size(12).text_color(theme.muted_foreground).truncate();
                });
            });
        }
    });
}

/// 弹簧平滑进度条（纯图形）：值变化时自然滚动过渡，静止后 0 重绘开销
pub fn meter_bar(ui: &mut Ui<'_>, key: impl std::hash::Hash, frac: f32, height: f32, color: Color, animate: bool) {
    let target = frac.clamp(0.0, 1.0);
    let smooth = if animate { ui.spring(key, target) } else { target }.clamp(0.0, 1.0);
    let track = ui.theme().border.alpha(0.55);
    ui.canvas(cpui::Sizing::FILL, height).paint(move |p| {
        let (w, h) = p.size();
        let r = h * 0.5;
        p.rounded(Rect::new(0.0, 0.0, w, h), r, track);
        let fw = (w * smooth).max(if smooth > 0.005 { h } else { 0.0 });
        if fw > 0.0 {
            p.rounded(Rect::new(0.0, 0.0, fw.min(w), h), r, color);
        }
    });
}

/// 组成占比堆叠条（纯图形）：用色块宽度直观看清各部分占比，顶部替代文字表格
pub fn stacked_bar(ui: &mut Ui<'_>, segments: &[(u64, Color)], height: f32) {
    let track = ui.theme().border.alpha(0.5);
    let segs: Vec<(f32, Color)> = segments.iter().map(|(v, c)| (*v as f32, *c)).collect();
    ui.canvas(cpui::Sizing::FILL, height).paint(move |p| {
        let (w, h) = p.size();
        let r = h * 0.5;
        p.rounded(Rect::new(0.0, 0.0, w, h), r, track);
        let total: f32 = segs.iter().map(|(v, _)| *v).sum();
        if total <= 0.0 {
            return;
        }
        let gap = 2.0_f32;
        let mut x = 0.0_f32;
        let n = segs.iter().filter(|(v, _)| *v > 0.0).count().max(1) as f32;
        let usable = (w - gap * (n - 1.0).max(0.0)).max(0.0);
        for (v, c) in segs.iter() {
            if *v <= 0.0 {
                continue;
            }
            let sw = (usable * (*v / total)).max(2.0);
            let rw = sw.min((w - x).max(0.0));
            p.rounded(Rect::new(x, 0.0, rw, h), (sw.min(h) * 0.4).min(r), *c);
            x += sw + gap;
            if x >= w {
                break;
            }
        }
    });
}

/// 模块小标题：15px 500 字重，上 20px、下 6px 空间（亲近性原则）
pub fn section_title(ui: &mut Ui<'_>, text: &str) {
    ui.column().w_fill().pt(18).pb(6).children(|ui| {
        ui.text(text).text_size(15).font_medium().line_height(22);
    });
}

/// 无框圆角行容器：默认透明躺在底色上；展开或选中时用柔和浅底托底，零分割线
pub fn clean_row(ui: &mut Ui<'_>, highlighted: bool, f: impl FnOnce(&mut Ui<'_>)) {
    let muted = ui.theme().muted;
    if highlighted {
        ui.column().w_fill().bg(muted).rounded(11.0).px(10).py(8).gap(8).children(f);
    } else {
        ui.column().w_fill().rounded(11.0).px(10).py(6).gap(0).children(f);
    }
}

/// 行尾「详情 / 收起」切换按钮（标准 Button 无障碍角色，恒定标签）
pub fn expand_button(ui: &mut Ui<'_>, expanded: bool) -> bool {
    ui.button(if expanded { "收起" } else { "详情" }).small().ghost().clicked()
}

/// 就地展开详情面板：13px 正常正文色后果说明（行高 20）+ 12px mono 路径 + 「定位」按钮
pub fn detail_body(ui: &mut Ui<'_>, text: &str, path: Option<&str>) {
    let muted = ui.theme().muted_foreground;
    ui.column().w_fill().pl(28).pr(6).gap(6).children(|ui| {
        if !text.trim().is_empty() {
            ui.text(text).text_size(13).line_height(20).w_fill();
        }
        if let Some(p) = path {
            if !p.is_empty() {
                ui.row().w_fill().items_center().justify_between().gap(12).children(|ui| {
                    ui.text(shorten_home(p)).mono().text_size(12).text_color(muted).w_fill().truncate().tooltip(p);
                    if p.starts_with('/') && std::path::Path::new(p).exists() {
                        if ui.button("定位").small().ghost().clicked() {
                            fxcore::macos::reveal_in_finder(p);
                        }
                    }
                });
            }
        }
    });
}

/// 统一底部清理操作台：左摘要 + 保险箱/废纸篓/彻底删除切换 + 主按钮（标签由调用方指定）
/// 小圆点（图形状态指示，如风险分级点）
/// 横向细连接线 / 节点弧（供拓扑、流程图等图形绘制使用）
/// 统一胶囊徽章（走框架自带 readable 保护的 badge，文字色对比度始终达标）
pub fn tone_badge(ui: &mut Ui<'_>, text: &str, tone: u8) {
    match tone {
        0 => { ui.badge(text).success(); }
        1 => { ui.badge(text).primary(); }
        2 => { ui.badge(text).warning(); }
        3 => { ui.badge(text).danger(); }
        _ => { ui.badge(text); }
    }
}

/// 无框圆角分组面板（用柔和底色区分分组，不用描边盒子）
pub fn panel(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    let surface = ui.theme().surface;
    ui.column().w_fill().bg(surface).rounded(14.0).px(14).py(12).gap(8).children(f);
}

/// 声明式统一列表行描述：把「图标+徽章+单行标题+大小+可就地展开的详情」收敛为一处实现。
pub struct RowSpec<'a> {
    pub icon: IconName,
    pub color: Color,
    pub title: &'a str,
    pub badge: Option<(&'a str, u8)>,
    pub meta: Option<&'a str>,
    pub size_text: Option<String>,
    pub detail: &'a str,
    pub path: Option<&'a str>,
}

impl<'a> RowSpec<'a> {
    pub fn new(icon: IconName, color: Color, title: &'a str) -> Self {
        Self {
            icon, color, title,
            badge: None, meta: None, size_text: None, detail: "", path: None,
        }
    }
    pub fn badge(mut self, text: &'a str, tone: u8) -> Self { self.badge = Some((text, tone)); self }
    pub fn meta(mut self, m: &'a str) -> Self { self.meta = Some(m); self }
    pub fn size(mut self, s: String) -> Self { self.size_text = Some(s); self }
    pub fn detail(mut self, d: &'a str, p: Option<&'a str>) -> Self { self.detail = d; self.path = p; self }
    pub fn has_expand(&self) -> bool { !self.detail.trim().is_empty() || self.path.map(|p| !p.is_empty()).unwrap_or(false) }
}

/// 统一信息行（无分割线、内紧外松）：
/// - checked 传 &mut bool，勾选直接写回，调用方随后读取 checked 处理业务逻辑；
/// - expanded_set 与 row_key 控制「详情/收起」就地展开状态（内部自动切换）；
/// - extra 闭包在行尾插入页面专属小操作按钮（如「线程」「还原」）。
pub fn info_row(ui: &mut Ui<'_>, row_key: &str, expanded_set: &mut HashSet<String>, checked: &mut bool, show_check: bool, spec: &RowSpec<'_>) {
    info_row_with_extra(ui, row_key, expanded_set, checked, show_check, spec, |_, _| {});
}

pub fn info_row_with_extra(
    ui: &mut Ui<'_>,
    row_key: &str,
    expanded_set: &mut HashSet<String>,
    checked: &mut bool,
    show_check: bool,
    spec: &RowSpec<'_>,
    extra: impl FnOnce(&mut Ui<'_>, Color),
) {
    let expanded = expanded_set.contains(row_key);
    let icon_c = crate::theme::readable_text(spec.color, if expanded { ui.theme().muted } else { ui.theme().surface });
    let meta_c = ui.theme().muted_foreground;
    let mut toggle = false;

    clean_row(ui, expanded, |ui| {
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            if show_check {
                ui.checkbox(checked, "");
            }
            icon_tile(ui, spec.icon, icon_c, 24.0);
            ui.text(spec.title).text_size(14).line_height(20).font_medium().w_fill().truncate().tooltip(spec.title);
            if let Some((b, tone)) = spec.badge {
                tone_badge(ui, b, tone);
            }
            if let Some(m) = spec.meta {
                ui.text(m).text_size(12).text_color(meta_c).truncate();
            }
            extra(ui, icon_c);
            if let Some(sz) = &spec.size_text {
                ui.text(sz.clone()).mono().text_size(13).w(86).text_align(cpui::Align::End);
            }
            if spec.has_expand() && expand_button(ui, expanded) {
                toggle = true;
            }
        });
        if expanded {
            detail_body(ui, spec.detail, spec.path);
        }
    });

    if toggle {
        if expanded { expanded_set.remove(row_key); } else { expanded_set.insert(row_key.to_string()); }
    }
}

/// 8px 小圆点（图例色点）
pub fn status_dot(ui: &mut Ui<'_>, color: Color) {
    ui.canvas(8, 8).paint(move |p| {
        p.rounded(Rect::new(0.0, 0.0, 8.0, 8.0), 4.0, color);
    });
}
