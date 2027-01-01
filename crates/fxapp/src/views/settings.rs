use cpui::{Color, Sizing, Ui};

use crate::state::FxClearApp;
use crate::views::kit;
use crate::views::shell::top_beam;

const ACCENTS: [(&str, u32); 8] = [
    ("冰蓝紫", 0xA5B4FC),
    ("靛蓝 Indigo", 0x6366F1),
    ("青瓷绿", 0x0D9488),
    ("薄荷浅绿", 0xB5E8B0),
    ("琥珀暖黄", 0xE8D4B0),
    ("珊瑚红", 0xFCA5A5),
    ("石墨中性灰", 0x525252),
    ("樱花粉", 0xF9A8D4),
];

pub fn render_settings_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    

    top_beam(ui, "", "偏好设置", "", |ui| {
        ui.text(format!("当前版本 v{}", fxcore::self_update::CURRENT_VERSION)).text_size(12).muted().mono();
    });

    ui.scroll().w_fill().h_fill().children(|ui| {
        ui.column().w_fill().px(26).pt(4).pb(32).gap(22).children(|ui| {
        // ===== 主题结构梁 =====
        kit::panel(ui, |ui| {
            ui.text("主题配色").font_bold().text_size(15);

            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("基础主题预设").text_size(13).muted().w(130);
                let mut t_idx = match app.config.theme_preset.as_str() {
                    "warm" => 0usize,
                    "tundra" => 1,
                    "tundra_light" => 2,
                    "concrete" => 3,
                    _ => 0,
                };
                ui.tabs(&mut t_idx, &[(0usize, "暖光"), (1, "深岩蓝灰"), (2, "浅岩灰"), (3, "石墨黑")]);
                let new_p = ["warm", "tundra", "tundra_light", "concrete"][t_idx];
                if new_p != app.config.theme_preset {
                    app.config.theme_preset = new_p.to_string();
                    app.config.appearance_sync();
                    app.save_cfg();
                    app.theme_applied_key.clear();
                }
            });

            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("深浅外观模式").text_size(13).muted().w(130);
                let mut m = app.config.theme_mode as usize;
                ui.tabs(&mut m, &[(0usize, "跟随系统"), (1, "浅色"), (2, "深色")]);
                if m as u8 != app.config.theme_mode {
                    app.config.theme_mode = m as u8;
                    app.save_cfg();
                    app.theme_applied_key.clear();
                }
            });

            ui.text("强调色（用于主按钮与选中高亮）").text_size(12).muted();
            let mut use_custom = app.config.use_custom_accent;
            ui.checkbox(&mut use_custom, "自定义强调色（覆盖预设默认色）");
            if use_custom != app.config.use_custom_accent {
                app.config.use_custom_accent = use_custom;
                if use_custom && app.config.accent_hex == 0 {
                    app.config.accent_hex = 0xA5B4FC;
                }
                app.save_cfg();
                app.theme_applied_key.clear();
            }

            if app.config.use_custom_accent {
                ui.row().w_fill().gap(8).children(|ui| {
                    for (name, hex) in ACCENTS {
                        ui.column().w_fill().gap(4).children(|ui| {
                            let active = app.config.accent_hex == hex;
                            let c = Color::hex(hex);
                            ui.canvas(Sizing::FILL, 28).paint(move |p| {
                                let (w, h) = p.size();
                                p.rounded(cpui::Rect::new(0.0, 0.0, w, h), 4.0, c);
                            });
                            if active {
                                ui.text("● 使用中").text_size(13).font_medium();
                            } else if ui.button(name).small().ghost().clicked() {
                                app.config.accent_hex = hex;
                                app.save_cfg();
                                app.theme_applied_key.clear();
                            }
                        });
                    }
                });
            }
        });

        // ===== 字体排版梁 =====
        kit::panel(ui, |ui| {
            ui.text("字体排版").font_bold().text_size(15);

            // 延迟加载系统字体列表（仅在进入字体设置时后台扫描一次）
            if app.system_fonts.is_empty() && !app.system_fonts_loading {
                app.system_fonts_loading = true;
                let tx = app.tx.clone();
                if let Some(w) = app.waker.clone() {
                    std::thread::spawn(move || {
                        let fonts = fxcore::font_enum::list_system_font_families();
                        let _ = tx.send(crate::worker::WorkerMsg::SystemFontsLoaded(fonts));
                        w.wake();
                    });
                }
            }

            ui.row().w_fill().gap(12).items_center().children(|ui| {
                ui.text("界面字体").text_size(13).muted().w(130);
                if ui.button(if app.font_preset_is_builtin() { "内置黑体（默认）" } else { "当前使用系统字体" }).small().outline().clicked() {
                    app.config.font_preset = "source_han".to_string();
                    app.save_cfg();
                    app.hot_reload_interface_with_fonts();
                }
            });

            ui.column().w_fill().pl(162).gap(6).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text_input(&mut app.font_search_filter).placeholder("搜索系统字体名（如 PingFang、Heiti、Songti、Menlo）…").icon(cpui::IconName::Search).w_fill();
                    let mut apply_clicked = false;
                    let cur_display = if app.config.font_preset == "system" {
                        app.config.custom_font_name.clone()
                    } else {
                        "内置思源黑体（已打包）".to_string()
                    };

                    // 构建下拉候选：value 直接用系统字体数组下标（过滤不影响映射回原索引）
                    let q = app.font_search_filter.trim().to_lowercase();
                    let mut opts: Vec<(usize, String)> = Vec::new();
                    // 常用精选置顶（仅在搜索匹配或未搜索时展示）
                    let favorites = ["PingFang SC", "Hiragino Sans GB", "STHeiti", "Songti SC", "Kaiti SC", "LXGW WenKai", "Helvetica Neue", "Menlo", "Monaco", "JetBrains Mono"];
                    let mut cur_sel_idx = None;
                    for f in favorites {
                        if (q.is_empty() || f.to_lowercase().contains(&q)) && app.system_fonts.iter().any(|sf| sf == f) {
                            let pos = app.system_fonts.iter().position(|sf| sf == f).unwrap();
                            opts.push((pos, format!("★ {}", f)));
                            if cur_display == f { cur_sel_idx = Some(pos); }
                        }
                    }
                    for (i, f) in app.system_fonts.iter().enumerate() {
                        if opts.len() > 120 { break; }
                        if !q.is_empty() && !f.to_lowercase().contains(&q) { continue; }
                        if !opts.iter().any(|(idx, _)| *idx == i) {
                            opts.push((i, f.clone()));
                            if cur_display == *f { cur_sel_idx = Some(i); }
                        }
                    }
                    if opts.is_empty() {
                        opts.push((usize::MAX, "（无匹配字体，请调整搜索词）".to_string()));
                    }

                    let mut val = cur_sel_idx.or_else(|| if app.config.font_preset == "system" { None } else { app.system_fonts.iter().position(|f| f == "PingFang SC") }).or_else(|| if app.font_select_value < app.system_fonts.len() { Some(app.font_select_value) } else { None }).unwrap_or(0);
                    if !opts.iter().any(|(k, _)| *k == val) {
                        val = opts[0].0;
                    }
                    ui.select(&mut val, &opts).w(340);
                    if val != usize::MAX && opts.iter().any(|(k, _)| *k == val) {
                        app.font_select_value = val;
                    }

                    if ui.button("应用字体").small().primary().disabled(app.font_select_value >= app.system_fonts.len()).clicked() {
                        apply_clicked = true;
                    }
                    if apply_clicked {
                        let chosen = app.system_fonts[app.font_select_value].clone();
                        app.config.font_preset = "system".to_string();
                        app.config.custom_font_name = chosen;
                        app.save_cfg();
                        app.hot_reload_interface_with_fonts();
                    }
                });
                let loading_txt = if app.system_fonts_loading && app.system_fonts.is_empty() { "正在加载系统字体目录…" } else { "选择后点「应用字体」立即切换，当前页面与扫描结果自动保留，无需手动重启" };
                ui.text(loading_txt).text_size(12).muted();
            });

            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("字体大小缩放").text_size(13).muted().w(130);
                let mut s_idx = match app.config.font_scale {
                    85 => 0usize, 90 => 1, 110 => 3, 120 => 4, _ => 2,
                };
                ui.tabs(&mut s_idx, &[(0usize, "85%"), (1, "90%"), (2, "100%"), (3, "110%"), (4, "120%")]);
                let new_s = [85u32, 90, 100, 110, 120][s_idx];
                if new_s != app.config.font_scale {
                    app.config.font_scale = new_s;
                    app.save_cfg();
                    app.theme_applied_key.clear();
                }
            });

            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("基准字号").text_size(13).muted().w(130);
                let mut b_idx = match app.config.font_base_size {
                    12 => 0usize, 14 => 2, 15 => 3, _ => 1,
                };
                ui.tabs(&mut b_idx, &[(0usize, "12px"), (1, "13px"), (2, "14px"), (3, "15px")]);
                let new_b = [12u32, 13, 14, 15][b_idx];
                if new_b != app.config.font_base_size {
                    app.config.font_base_size = new_b;
                    app.save_cfg();
                    app.theme_applied_key.clear();
                }
            });

            ui.column().w_fill().bg_muted().rounded_md().p(12).gap(4).children(|ui| {
                ui.text("字体实时预览：Mac 深度卸载与开发清理 · 历史大文件清理 49.0 MB · 版本 v0.2.0").text_size(13).w_fill();
                ui.text("晨光落在干净的桌面上，把杂乱收好，心情也亮堂堂的。").text_size(12).muted().w_fill();
            });
        });

        // ===== 温馨动效开关卡 =====
        kit::panel(ui, |ui| {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.text("温馨动效").font_bold().text_size(15);
                    ui.text("开启后清理完成有柔和祝福动效；关闭则完全安静省电").text_size(12).muted().w_fill();
                });
                let mut w_on = app.config.warm_animations;
                ui.switch(&mut w_on, "");
                if w_on != app.config.warm_animations {
                    app.config.warm_animations = w_on;
                    if !w_on {
                        app.celebration = None;
                    }
                    app.save_cfg();
                }
            });
        });

        // ===== 升级卡 =====
        kit::panel(ui, |ui| {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.text("升级").font_bold().text_size(15);
                ui.text(format!("当前版本：v{}", fxcore::self_update::CURRENT_VERSION)).font_medium().text_size(13).mono();
            });

            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if ui.button("检查新版本").small().outline().disabled(app.update_checking || app.update_running).clicked() {
                    app.start_check_self_update();
                }
                if app.update_checking {
                    ui.spinner();
                }
                ui.text(&app.update_msg).text_size(13).muted().w_fill();
            });

            if let Some(rel) = app.update_info.clone() {
                if rel.is_newer_than_current() {
                    ui.column().w_fill().bg_muted().rounded_md().p(10).gap(6).children(|ui| {
                        ui.text(format!("新版本 {} 可用 · 发布于 {}", rel.tag_name, rel.published_at.chars().take(10).collect::<String>())).font_medium().text_size(13);
                        let notes: String = rel.body.chars().take(360).collect();
                        if !notes.trim().is_empty() {
                            ui.text(notes).text_size(12).muted().line_clamp(5).w_fill();
                        }
                        let cur_v = fxcore::self_update::CURRENT_VERSION.to_string();
                        let plan = rel.plan_upgrade_for(&cur_v);
                        let (btn_label, can_run) = match plan {
                            Some(fxcore::self_update::UpgradePlan::Delta(da)) => {
                                ui.text(format!("增量秒更 · 约 {:.1} MB", da.size as f64 / 1048576.0)).text_size(12).muted();
                                (format!("下载增量包并升级到 {}", rel.tag_name), true)
                            }
                            Some(fxcore::self_update::UpgradePlan::FullZip(fa)) => {
                                ui.text(format!("跨版本直升官方完整包 · 约 {:.1} MB", fa.size as f64 / 1048576.0)).text_size(12).font_medium();
                                (format!("下载完整包并升级到 {}", rel.tag_name), true)
                            }
                            None => {
                                ui.text("远端暂无可下载安装包").text_size(12).muted();
                                (format!("升级到 {}", rel.tag_name), false)
                            }
                        };
                        ui.row().w_fill().justify_end().gap(8).children(|ui| {
                            if ui.button(btn_label).small().primary().disabled(app.update_running || !can_run).clicked() {
                                app.start_do_delta_upgrade();
                            }
                        });
                    });
                }
            }

            if app.update_running || !app.update_logs.is_empty() {
                ui.column().w_fill().bg_muted().rounded_md().p(8).gap(4).children(|ui| {
                    if app.update_running {
                        ui.row().gap(6).items_center().children(|ui| {
                            ui.spinner();
                            ui.text("正在执行升级，请稍候（请勿关闭窗口）…").text_size(13).font_medium();
                        });
                    }
                    ui.scroll().w_fill().h(140).children(|ui| {
                        for line in app.update_logs.iter().rev().take(25).rev() {
                            ui.text(line).text_size(13).mono().muted().w_fill();
                        }
                    });
                });
            }

            if !app.update_ready_tag.is_empty() {
                if ui.button(format!("重启为 {} 新版本（保留当前界面状态）", app.update_ready_tag)).small().primary().clicked() {
                    app.hot_reload_interface_with_fonts();
                }
            }
        });

        // ===== 默认清理模式与其他配置 =====
        kit::panel(ui, |ui| {
            ui.text("默认行为与权限").font_bold().text_size(15);
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text("默认处理模式").text_size(13).muted().w(130);
                let mut mi = (app.config.default_mode).min(2) as usize;
                ui.tabs(&mut mi, &[(0usize, "保险箱暂存（推荐）"), (1, "移到废纸篓"), (2, "直接彻底删除")]);
                if mi as u8 != app.config.default_mode {
                    app.config.default_mode = mi as u8;
                    app.app_mode_idx = mi;
                    app.dev.mode_idx = mi;
                    app.orphan_view.mode_idx = mi;
                    app.agent_mode_idx = mi;
                    app.save_cfg();
                }
            });
            let mut spot = app.config.scan_use_spotlight;
            ui.checkbox(&mut spot, "深度卸载扫描时使用 Spotlight 元数据补充定位");
            if spot != app.config.scan_use_spotlight {
                app.config.scan_use_spotlight = spot;
                app.save_cfg();
            }

            ui.row().w_fill().gap(8).pt(4).children(|ui| {
                if ui.button("完全磁盘访问设置").small().outline().clicked() {
                    fxcore::macos::open_full_disk_access_settings();
                }
                if ui.button("App 管理权限设置").small().outline().clicked() {
                    fxcore::macos::open_app_management_settings();
                }
                if ui.button("打开配置与数据目录").small().ghost().clicked() {
                    if let Some(h) = std::env::home_dir() {
                        fxcore::macos::open_in_finder(&h.join("Library/Application Support/fxClear").to_string_lossy());
                    }
                }
            });
        });
        });
    });
}
