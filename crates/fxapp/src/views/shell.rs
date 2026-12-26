use cpui::{IconName, Ui};

/// 统一页面骨架（已按 Cuvii 排版规范与「图形优先」原则重建）：
/// - 页头只保留 20px 主标题与右侧操作，副说明收进标题悬停提示，不再铺长句灰字。
/// - 统计条改为无框图标大数字轨，替代原来的 4 个描边小卡片。
/// - 底部操作台为无描边悬浮圆角条。

pub fn top_beam<R>(
    ui: &mut Ui<'_>,
    code: &str,
    title: &str,
    subtitle: &str,
    right: impl FnOnce(&mut Ui<'_>) -> R,
) {
    ui.column().w_fill().pt(18).pb(8).px(22).children(|ui| {
        ui.row().w_fill().justify_between().items_center().gap(16).children(|ui| {
            ui.row().gap(10).items_center().children(|ui| {
                let mut t = ui.text(title).font_bold().text_size(20).line_height(26);
                if !subtitle.trim().is_empty() {
                    t = t.tooltip(subtitle);
                }
                t.w_fill();
                if !code.is_empty() {
                    ui.text(code).text_size(12).muted();
                }
            });
            ui.row().gap(8).items_center().children(|ui| {
                right(ui);
            });
        });
    });
}

pub fn load_strip(ui: &mut Ui<'_>, items: &[(&str, String)]) {
    let icons = [
        IconName::Database,
        IconName::Check,
        IconName::Layers,
        IconName::HardDrive,
    ];
    ui.row().w_fill().px(24).pt(2).pb(10).gap(28).items_center().children(|ui| {
        for (idx, (label, value)) in items.iter().enumerate() {
            let accent = crate::theme::status_text_on_panels(ui.theme().accent, ui.theme());
            let muted = ui.theme().muted_foreground;
            ui.row().gap(9).items_center().children(|ui| {
                ui.icon(icons[idx % icons.len()]).size(18.0).text_color(accent);
                ui.column().gap(1).children(|ui| {
                    ui.text(value.clone()).font_bold().text_size(21).line_height(26).truncate();
                    ui.text(*label).text_size(12).text_color(muted).truncate().tooltip(label);
                });
            });
        }
    });
}

pub fn foundation_beam(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    ui.column().w_fill().px(20).pb(12).pt(6).children(|ui| {
        let surface = ui.theme().surface;
        ui.column().w_fill().bg(surface).rounded(16.0).px(14).py(10).children(|ui| {
            ui.row().w_fill().gap(14).items_center().children(f);
        });
    });
}

pub fn bay_container(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    ui.scroll().w_fill().h_fill().children(|ui| {
        ui.column().w_fill().px(22).pt(10).pb(24).gap(20).children(|ui| {
            f(ui);
        });
    });
}
