use std::collections::VecDeque;

use cpui::{FillRule, Path, Rect, Sizing, Ui};
use fxcore::models::format_bytes;
use fxcore::network_flow::format_throughput;
use fxcore::upload_monitor::{is_protected_uploader, sort_and_filter_upload_items, UploadProcessStat, UploadSortMode};

use crate::state::FxClearApp;

/// 折线坐标纯计算（用于折线图绘制，范围严格落在画布内，峰值贴顶）
pub fn sparkline_points(history: &VecDeque<f64>, w: f32, h: f32) -> Vec<(f32, f32)> {
    if history.is_empty() || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let max_v = history.iter().cloned().fold(64.0 * 1024.0, f64::max); // 最小刻度 64 KB/s
    let n = history.len();
    if n == 1 {
        let v = history[0];
        let y = h - (v / max_v).clamp(0.0, 1.0) as f32 * (h - 3.0) - 1.5;
        return vec![(0.0, y), (w, y)];
    }
    history.iter().enumerate().map(|(i, &v)| {
        let x = (i as f32) / ((n - 1) as f32) * w;
        let ratio = (v / max_v).clamp(0.0, 1.0) as f32;
        let y = h - ratio * (h - 4.0) - 2.0;
        (x, y)
    }).collect()
}

fn fmt_duration_cn(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let m = s / 60;
    let rem = s % 60;
    if m >= 60 {
        format!("{} 小时 {} 分", m / 60, m % 60)
    } else if m > 0 {
        format!("{} 分 {} 秒", m, rem)
    } else {
        format!("{} 秒", rem)
    }
}

pub fn render_upload_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.upload_worker_started {
        app.start_upload_worker();
    }

    let snap = app.upload_snapshot.clone().unwrap_or_default();
    let uploading_now_n = snap.items.iter().filter(|i| i.is_running && i.is_uploading_now()).count();

    ui.column().w_fill().h_fill().px(20).py(14).gap(10).children(|ui| {
        // 顶栏
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(3).children(|ui| {
                ui.text("上传监控").font_bold().text_size(22);
                ui.text("看看是谁正在把流量传到公网").text_sm().muted();
            });
            ui.row().gap(8).items_center().children(|ui| {
                if app.upload_paused {
                    ui.badge("已暂停");
                } else {
                    ui.badge("实时监测中").success();
                }
                if ui.button(if app.upload_paused { "继续监测" } else { "暂停监测" }).small().outline().clicked() {
                    app.toggle_upload_paused();
                }
                if ui.button("清零重计").small().outline().tooltip("清空累计统计，从当前时刻重新统计上传量").clicked() {
                    app.request_upload_session_reset();
                    app.upload_snapshot = None;
                }
            });
        });

        // 四张温润概览卡
        ui.row().w_fill().gap(10).children(|ui| {
            summary_card(ui, "当前总上传 ↑", format_throughput(snap.total_tx_bps), &format!("总下载 ↓ {}", format_throughput(snap.total_rx_bps)), true);
            summary_card(ui, "监测以来总上传", format_bytes(snap.session_total_tx_bytes), "开启监测后累计（抓突发）", false);
            summary_card(ui, "正在上传的程序", format!("{} 个", uploading_now_n), "实时上传速率 ≥ 1 KB/s", false);
            summary_card(ui, "本次监测时长", fmt_duration_cn(snap.monitoring_secs), if app.upload_paused { "当前已暂停采样" } else { "每约 2 秒刷新一次" }, false);
        });

        // 温暖说明条
        ui.row().w_fill().bg_muted().rounded_md().px(12).py(8).items_center().gap(8).children(|ui| {
            ui.text("传完就停或传完就退出的程序也会保留 60 秒，方便抓住「传完就跑」的后台").text_sm().muted().w_fill();
        });

        // ===== 进化 2：今日公网上传去向账本（剔除局域网流量、跨进程重启合并累计、落盘不丢） =====
        draw_upload_ledger_card(app, ui);

        // 过滤与排序行
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            ui.text_input(&mut app.upload_search).placeholder("搜索程序名、PID 或对方 IP…").icon(cpui::IconName::Search).w_fill();
            if !app.upload_search.is_empty() && ui.button("✕").small().ghost().tooltip("清空搜索").clicked() {
                app.upload_search.clear();
            }
            ui.tabs(&mut app.upload_sort_idx, &[(0usize, "实时上传"), (1, "累计上传"), (2, "峰值"), (3, "下载")]);
            ui.checkbox(&mut app.upload_only_uploaded, "只看传过数据的");
        });

        // 处理列表数据
        let mut items: Vec<UploadProcessStat> = snap.items.clone();
        sort_and_filter_upload_items(
            &mut items,
            UploadSortMode::from_index(app.upload_sort_idx),
            app.upload_only_uploaded,
            &app.upload_search,
        );

        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.text(format!("显示 {} 个程序", items.len())).font_semibold().text_sm();
            if app.upload_only_uploaded {
                ui.text("勾选框可取消以查看全部有网络的进程").text_sm().muted();
            } else {
                ui.text("当前显示全部网络进程").text_sm().muted();
            }
        });

        // 列表滚动区（外层 h_fill 必须，确保内部滚动区拿满剩余高度）
        ui.column().w_fill().h_fill().gap(8).children(|ui| {
            if items.is_empty() {
                ui.column().w_fill().bg_muted().rounded_md().p(24).gap(6).items_center().children(|ui| {
                    ui.text(if app.upload_paused { "监测已暂停，点右上角「继续监测」恢复查看" } else if app.upload_only_uploaded { "暂时还没发现正在上传或传过数据的程序，网络很清净～" } else { "没有找到匹配的进程" })
                        .font_semibold().text_sm();
                    if app.upload_only_uploaded && !app.upload_paused {
                        ui.text("刚打开需等 2～3 秒采样出数据").text_sm().muted();
                    }
                });
            }
            ui.scroll().w_fill().h_fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    for it in items.iter().take(120) {
                        draw_upload_card(app, ui, it);
                    }
                });
            });
        });
    });

    // 根级二次确认弹窗（不受列表刷新/筛选/滚动影响）
    if let Some((pid, pname)) = app.upload_pending_kill.clone() {
        if !ui.is_dialog_open("fxclear_upload_kill_confirm") {
            ui.open_dialog("fxclear_upload_kill_confirm");
        }
        if ui.alert_dialog("fxclear_upload_kill_confirm", format!("确认强制结束 {}（PID {}）？", pname, pid))
            .description("将立即发送强制结束信号（SIGKILL），进程内尚未保存的数据可能丢失。建议优先点击卡片上的「优雅退出」。确认继续？")
            .cancel("取消")
            .confirm("确认强制结束")
            .danger()
            .confirmed()
        {
            app.upload_pending_kill = None;
            app.exec_signal_process(pid, true);
        }
        if ui.dialog_dismissed("fxclear_upload_kill_confirm") {
            app.upload_pending_kill = None;
        }
    }
}

fn summary_card(ui: &mut Ui<'_>, label: &str, value: String, sub: &str, highlight: bool) {
    let surface = ui.theme().surface;
    let accent = ui.theme().accent;
    ui.column().w_fill().children(|ui| {
        let bg = if highlight { accent.alpha(0.13) } else { surface };
        ui.column().w_fill().bg(bg).bordered().rounded_lg().p(12).gap(4).children(|ui| {
            ui.text(label).text_sm().muted().w_fill();
            let col = if highlight { accent } else { ui.theme().foreground };
            ui.text(value).font_bold().text_size(19).mono().text_color(col).truncate().w_fill();
            ui.text(sub).text_sm().muted().w_fill().line_clamp(1);
        });
    });
}

fn draw_upload_card(app: &mut FxClearApp, ui: &mut Ui<'_>, it: &UploadProcessStat) {
    let protected = is_protected_uploader(it.pid, &it.exe_path, &it.name);
    let pid = it.pid;
    let name = it.name.clone();
    let mut do_term = false;
    let mut do_kill = false;
    let mut jump_ports = false;

    ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
        // 第一行：名称 + 状态徽标 + 上传/下载速率
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(&it.name).font_bold().text_size(15).truncate();
            ui.text(format!("PID {}", it.pid)).text_sm().mono().muted();
            if !it.is_running {
                ui.badge("已退出 · 留档").warning();
            } else if it.is_uploading_now() {
                ui.badge("正在上传").primary();
            }
            if protected {
                ui.badge("系统保护");
            }

            ui.spacer();
            let rate_col = if it.tx_bps >= 1024.0 * 1024.0 {
                ui.theme().danger // 超过 1MB/s 的大上传用珊瑚红醒目提示
            } else if it.is_uploading_now() {
                ui.theme().accent
            } else {
                ui.theme().muted_foreground
            };
            ui.text(format!("↑ {}", format_throughput(it.tx_bps))).font_bold().text_size(16).mono().text_color(rate_col);
            ui.text(format!("↓ {}", format_throughput(it.rx_bps))).text_sm().mono().muted();
        });

        // 第二行：监控累计上传 + 峰值 + 占比条 + 历史折线图
        ui.row().w_fill().gap(12).items_center().children(|ui| {
            ui.column().w_fill().gap(6).children(|ui| {
                ui.row().w_fill().gap(20).children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text("监测以来上传").text_sm().muted();
                        ui.text(format_bytes(it.session_tx_bytes)).font_bold().text_size(15).mono();
                    });
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text("峰值上传").text_sm().muted();
                        ui.text(format_throughput(it.peak_tx_bps)).text_sm().mono();
                    });
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text("占当前上传").text_sm().muted();
                        ui.text(format!("{:.1}%", it.share_percent)).text_sm().font_semibold().mono();
                    });
                });
                if it.share_percent > 0.0 {
                    let frac = (it.share_percent as f64 / 100.0).clamp(0.0, 1.0);
                    ui.progress(Some(frac));
                }
            });

            ui.column().w(190.0).gap(2).children(|ui| {
                ui.text("上传速率走势").text_sm().muted();
                let hist = it.history_tx_bps.clone();
                let accent = ui.theme().accent;
                ui.canvas(Sizing::FILL, 34.0).paint(move |p| {
                    let (w, h) = p.size();
                    if w < 10.0 || h < 10.0 { return; }
                    p.rounded(Rect::new(0.0, 0.0, w, h), 4.0, accent.alpha(0.06));
                    let pts = sparkline_points(&hist, w, h);
                    if pts.len() >= 2 {
                        let mut area = Path::new();
                        area.move_to(pts[0].0, h);
                        for &(x, y) in &pts { area.line_to(x, y); }
                        area.line_to(pts[pts.len() - 1].0, h);
                        area.close();
                        p.fill_path(&area, FillRule::NonZero, accent.alpha(0.20));
                        for i in 1..pts.len() {
                            p.line(pts[i - 1], pts[i], 1.8, accent);
                        }
                    }
                });
            });
        });

        // 第三行：去向对端 + 操作按钮
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text("去向").text_sm().font_semibold().muted();
            if it.peers.is_empty() {
                let hint = if !it.is_running {
                    "进程已退出，连接已断开"
                } else if it.session_tx_bytes > 0 {
                    "当前无外部活跃连接（可能刚传完已断开，或正走代理隧道）"
                } else {
                    "暂无外部连接记录"
                };
                ui.text(hint).text_sm().muted().w_fill().truncate();
            } else {
                let total = it.peers.len();
                let mut chips: Vec<(String, bool)> = Vec::new();
                for p in it.peers.iter().take(3) {
                    chips.push((format!("{} {}:{}", if p.is_public { "公网" } else { "内网" }, p.ip, p.port), p.is_public));
                }
                for (txt, is_pub) in chips {
                    if is_pub { ui.badge(txt).warning(); } else { ui.badge(txt); }
                }
                if total > 3 {
                    ui.text(format!("+{}", total - 3)).text_sm().muted();
                }
                ui.spacer();
            }

            if !protected && it.is_running {
                if ui.button("优雅退出").small().outline().clicked() { do_term = true; }
                if ui.button("强制结束").small().danger().clicked() { do_kill = true; }
            }
            if it.is_running {
                if ui.button("看连接").small().ghost().tooltip("跳到端口页查看该进程的全部网络连接").clicked() {
                    jump_ports = true;
                }
            }
        });
    });

    if do_term {
        app.exec_signal_process(pid, false);
        app.toasts.push((format!("已向 {}（PID {}）发送优雅退出请求", name, pid), 1));
    }
    if do_kill {
        app.upload_pending_kill = Some((pid, name));
    }
    if jump_ports {
        app.page = 8;
        app.port.search = pid.to_string();
    }
}

#[cfg(test)]
mod spark_tests {
    use super::*;

    #[test]
    fn sparkline_points_in_bounds_and_monotonic_x() {
        assert!(sparkline_points(&VecDeque::new(), 100.0, 30.0).is_empty());
        let one = sparkline_points(&VecDeque::from(vec![5000.0]), 100.0, 30.0);
        assert_eq!(one.len(), 2);

        let h = VecDeque::from(vec![0.0, 1024.0 * 1024.0, 512.0 * 1024.0, 0.0, 2.0 * 1024.0 * 1024.0]);
        let pts = sparkline_points(&h, 200.0, 40.0);
        assert_eq!(pts.len(), 5);
        for (x, y) in &pts {
            assert!(*x >= -0.01 && *x <= 200.01 && *y >= -0.01 && *y <= 40.01, "坐标越界: {:?}", (x, y));
        }
        for w in pts.windows(2) {
            assert!(w[1].0 > w[0].0);
        }
        // 最大值点 y 最小（最靠上）
        let min_y = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min);
        assert!((pts[4].1 - min_y).abs() < 0.01, "最大值应对应最高点 y={}", pts[4].1);
    }
}


fn draw_upload_ledger_card(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    // 同步刷新一次最新展示行（与后台轮询双保险）
    if app.ledger.last_refresh.map(|t| t.elapsed() >= std::time::Duration::from_secs(2)).unwrap_or(true) {
        app.ledger.rows = app.ledger.tracker.sorted_public_entries().into_iter().take(15).collect();
        app.ledger.total_public = app.ledger.tracker.total_public_bytes();
        app.ledger.last_refresh = Some(std::time::Instant::now());
    }
    let total_pub = app.ledger.total_public;
    let mut clear_ledger = false;

    ui.column().w_fill().bordered().rounded_md().px(12).py(10).gap(8).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.row().gap(10).items_center().children(|ui| {
                ui.text("今日公网账本").font_bold().text_size(14);
                ui.badge(format!("今日已传出 {}", format_bytes(total_pub))).primary().tooltip("只统计流出到公网的上传量，局域网内部互传不计入；同一程序重启换 PID 后仍合并累计；账本自动保存在本地，重启软件不丢");
                ui.text(if app.upload_paused { "监测已暂停（暂停累计）" } else { "监测开启时持续记账（切到别的页面也不停）" }).text_sm().muted();
            });
            ui.row().gap(6).items_center().children(|ui| {
                if ui.button(if app.ledger.expanded { "收起账本" } else { "查看去向明细" }).small().outline().clicked() {
                    app.ledger.expanded = !app.ledger.expanded;
                }
                if ui.button("账本清零").small().ghost().tooltip("仅清空今日公网账本累计，不影响上方实时流量速度显示").clicked() {
                    clear_ledger = true;
                }
            });
        });

        if app.ledger.rows.is_empty() {
            ui.text("今天还没有统计到公网上传流量——后台正在安静看着呢").text_sm().muted();
        } else {
            let max_bytes = app.ledger.rows.first().map(|r| r.total_public_bytes).unwrap_or(1).max(1);
            let accent = ui.theme().accent;
            let rows_view: Vec<(String, String, f32)> = app.ledger.rows.iter().take(if app.ledger.expanded { 12 } else { 5 }).map(|r| {
                (r.name.clone(), format_bytes(r.total_public_bytes), r.total_public_bytes as f32 / max_bytes as f32)
            }).collect();
            for (name, bytes_s, frac) in rows_view {
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.text(name).text_sm().font_medium().w(180).truncate();
                    ui.canvas(cpui::Sizing::FILL, 8).paint(move |p| {
                        let (w, _h) = p.size();
                        p.rounded(cpui::Rect::new(0.0, 0.0, w.max(1.0), 6.0), 3.0, p.theme().muted);
                        p.rounded(cpui::Rect::new(0.0, 0.0, (w * frac).max(2.0), 6.0), 3.0, accent);
                    });
                    ui.text(bytes_s).text_sm().mono().w(92).text_align(cpui::Align::End);
                });
            }

            if app.ledger.expanded {
                ui.separator();
                ui.text("主要上传去向（公网对端 IP 与归属）").text_sm().font_semibold().muted();
                for r in app.ledger.rows.iter().take(8) {
                    if r.total_public_bytes == 0 { continue; }
                    let mut dsts: Vec<(String, u64)> = r.destinations.clone();
                    dsts.sort_by(|a, b| b.1.cmp(&a.1));
                    let dst_txt = dsts.iter().take(3).map(|(ip, b)| {
                        format!("{} ({}, {})", ip, fxcore::upload_ledger::describe_ip_origin(ip), format_bytes(*b))
                    }).collect::<Vec<_>>().join("  ·  ");
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(format!("{} 累计 {}", r.name, format_bytes(r.total_public_bytes))).text_sm().font_semibold().w(230).truncate();
                        { let show_s = if dst_txt.is_empty() { "（对端连接已关闭，暂无具体 IP 快照）".to_string() } else { dst_txt.clone() }; ui.text(show_s).text_sm().mono().muted().w_fill().truncate().tooltip(&dst_txt); }
                    });
                }
            }
        }
    });

    if clear_ledger {
        app.ledger.tracker.reset_today();
        app.ledger.rows.clear();
        app.ledger.total_public = 0;
        app.toasts.push(("今日公网上传账本已清零（不影响实时速率监测）".into(), 0));
    }
}
