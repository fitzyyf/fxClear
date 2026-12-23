use cpui::Ui;

/// 温和圆润的公共页面骨架组件（保留原有函数名以兼容全部页面，内部改为温润圆角样式）。

/// 页头：标题 + 柔和副说明 + 右侧集中操作区（无硬黑线压顶）
pub fn top_beam<R>(
    ui: &mut Ui<'_>,
    code: &str,
    title: &str,
    subtitle: &str,
    right: impl FnOnce(&mut Ui<'_>) -> R,
) {
    ui.column().w_fill().pt(18).pb(10).gap(8).px(24).children(|ui| {
        ui.row().w_fill().justify_between().items_center().gap(16).children(|ui| {
            ui.column().w_fill().gap(5).children(|ui| {
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.text(title).font_bold().text_size(22).w_fill();
                    if !code.is_empty() {
                        ui.text(code).text_sm().muted();
                    }
                });
                if !subtitle.trim().is_empty() {
                    ui.text(subtitle).text_sm().muted().w_fill();
                }
            });
            ui.row().gap(8).items_center().children(|ui| {
                right(ui);
            });
        });
    });
}

/// 参数概览条：圆角温润小卡片带（替代原来的 1px 硬线横梁与冷冰冰等宽粗体数字）
pub fn load_strip(ui: &mut Ui<'_>, items: &[(&str, String)]) {
    ui.row().w_fill().px(24).py(6).gap(12).children(|ui| {
        for (idx, (label, value)) in items.iter().enumerate() {
            let accent = ui.theme().accent;
            let surface = ui.theme().surface;
            ui.column().w_fill().gap(0).children(|ui| {
                ui.column().w_fill().bg(surface).bordered().rounded_lg().p(12).gap(6).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        // 左侧柔和暖色小圆点代替刻板的硬线
                        ui.canvas(8, 8).paint(move |p| {
                            p.rounded(cpui::Rect::new(0.0, 0.0, 8.0, 8.0), 4.0, accent.alpha((0.85 - (idx as f32) * 0.12).max(0.35)));
                        });
                        ui.text(*label).text_sm().muted().truncate().w_fill();
                    });
                    ui.text(value.clone()).font_bold().text_size(20).truncate().w_fill();
                });
            });
        }
    });
}

/// 底部执行托底栏：悬浮圆角操作台（替代原来的 2px 粗钢梁）
pub fn foundation_beam(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    ui.column().w_fill().px(20).pb(12).pt(6).children(|ui| {
        let surface = ui.theme().surface;
        ui.column().w_fill().bg(surface).bordered().rounded_lg().p(12).children(|ui| {
            ui.row().w_fill().gap(14).items_center().children(|ui| {
                f(ui);
            });
        });
    });
}

/// 主工作区滚动容器：舒适留白与节奏
pub fn bay_container(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    ui.scroll().w_fill().h_fill().children(|ui| {
        ui.column().w_fill().px(24).pt(16).pb(22).gap(14).children(|ui| {
            f(ui);
        });
    });
}
