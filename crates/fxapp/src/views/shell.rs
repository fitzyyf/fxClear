use cpui::Ui;

/// 建筑结构主义骨架构件库（清水混凝土梁柱秩序）
/// 模数原则：所有留白与间距遵循 8px 模数（8 / 16 / 24 / 32）。

/// 1. 顶梁（Header Beam）：编号小字 + 主标题 + 副说明 + 右侧集中操作区，下压 1px 细缝
pub fn top_beam<R>(
    ui: &mut Ui<'_>,
    code: &str,
    title: &str,
    subtitle: &str,
    right: impl FnOnce(&mut Ui<'_>) -> R,
) {
    ui.column().w_fill().pt(16).pb(12).gap(12).px(24).children(|ui| {
        ui.row().w_fill().justify_between().items_center().gap(16).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                if !code.is_empty() {
                    ui.text(code).text_sm().muted().mono();
                }
                ui.text(title).font_bold().text_size(20).w_fill();
                ui.text(subtitle).text_sm().muted().w_fill();
            });
            ui.row().gap(8).items_center().children(|ui| {
                right(ui);
            });
        });
    });
}

/// 2. 荷载横梁（Load-Transfer Strip）：两根 1px 水平细缝夹着的 4 格等分跨距参数带（无盒子背景，通透克制）
pub fn load_strip(ui: &mut Ui<'_>, items: &[(&str, String)]) {
    let line = ui.theme().border;
    ui.column().w_fill().children(|ui| {
        ui.row().w_fill().h(1).bg(line).children(|_| {});
        ui.row().w_fill().px(24).py(12).gap(16).children(|ui| {
            for (label, value) in items {
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text(*label).text_sm().muted();
                    ui.text(value.clone()).font_bold().text_size(20).mono().truncate();
                });
            }
        });
        ui.row().w_fill().h(1).bg(line).children(|_| {});
    });
}

/// 3. 基础地梁（Foundation Beam）：顶部 2px 承重线 + 固定内边距基座，承载底部执行动作
pub fn foundation_beam(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    let heavy = ui.theme().border_strong;
    ui.column().w_fill().children(|ui| {
        ui.row().w_fill().h(2).bg(heavy).children(|_| {});
        ui.row().w_fill().px(24).py(12).gap(16).items_center().children(|ui| {
            f(ui);
        });
    });
}

/// 4. 柱网工作区容器（Bay Workspace）：左右 24px 对齐轴线、8px 基线间距
pub fn bay_container(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    ui.scroll().w_fill().h_fill().children(|ui| {
        ui.column().w_fill().px(24).pt(20).pb(20).gap(16).children(|ui| {
            f(ui);
        });
    });
}
