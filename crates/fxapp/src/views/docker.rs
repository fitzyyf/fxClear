use cpui::Ui;
use fxcore::docker_mgr::{builder_prune_cmd, docker_cmd, rmi_cmd};
use fxcore::models::{PlannedItem, RemovalAction, RemovalMode};

use crate::state::FxClearApp;
use crate::views::common::shorten_home;
use crate::worker::{ExecKind, PendingExec};

pub fn render_docker_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if !app.docker_started && !app.docker_loading {
        app.start_docker_refresh();
    }

    ui.column().w_fill().fill().px(16).py(14).gap(10).children(|ui| {
        ui.row().w_fill().justify_between().items_center().children(|ui| {
            ui.column().gap(2).children(|ui| {
                ui.text("容器引擎与 Docker 清理").font_bold().text_size(18);
                ui.text("支持 Docker Desktop / OrbStack / Kiri 等兼容 Docker API 的引擎，按 Context 独立清理，绝不修改你的默认引擎").text_sm().muted();
            });
            if ui.button("刷新 Docker 状态").icon(cpui::IconName::Refresh).small().outline().disabled(app.docker_loading || app.exec_running).clicked() {
                app.start_docker_refresh();
            }
        });

        // 本机容器引擎与 Docker Context 列表（支持 Kiri / OrbStack / Docker Desktop 多引擎）
        ui.card().w_fill().p(12).gap(8).children(|ui| {
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.text("本机 Docker 引擎与 Context").font_semibold();
                ui.row().gap(6).children(|ui| {
                    if !app.docker_selected_context.is_empty() {
                        if ui.button("回到当前默认引擎").small().outline().clicked() {
                            app.docker_selected_context.clear();
                            app.docker_img_checked.clear();
                            app.start_docker_refresh();
                        }
                    }
                    if ui.button("刷新引擎列表").small().ghost().clicked() {
                        app.start_docker_refresh();
                    }
                });
            });
            ui.text("Kiri、OrbStack、Docker Desktop 各自运行独立引擎；下方「查看/清理」仅作用于选中的引擎（不修改 docker context use 默认项）。软件已卸载留下的失效 context 可直接清理。").text_sm().muted().w_fill();

            let contexts = app.docker_contexts.clone();
            if contexts.is_empty() && !app.docker_loading {
                ui.text("暂未读取到 Docker context（请确认 docker 命令已安装）。").text_sm().muted();
            }

            for ctx in &contexts {
                let is_sel_target = (!app.docker_selected_context.is_empty() && app.docker_selected_context == ctx.name)
                    || (app.docker_selected_context.is_empty() && ctx.is_current);
                let cname = ctx.name.clone();
                let cname_for_rm = ctx.name.clone();
                let is_stale = ctx.is_stale;
                let is_current = ctx.is_current;
                let kind = ctx.engine_kind.clone();
                let ep = ctx.endpoint.clone();
                let note = ctx.note.clone();

                ui.column().w_fill().bg_muted().rounded_md().p(8).gap(4).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(&kind).font_semibold().text_sm().w(100);
                        ui.text(format!("context: {}", &cname)).text_sm().mono().font_medium().w(120).truncate();
                        if is_current { ui.badge("系统默认").primary(); }
                        if is_stale {
                            ui.badge("引擎已卸载·失效残留").danger();
                        } else if is_sel_target {
                            ui.badge("当前查看目标").success();
                        }
                        ui.spacer();
                        if is_stale && !is_current {
                            if ui.button("清理此残留…").small().danger().disabled(app.docker_loading).clicked() {
                                // 收集对应引擎的残留目录（如 ~/.kiri）与 resolver 文件
                                let mut paths = Vec::new();
                                let home = std::env::home_dir().unwrap_or_default();
                                let short_k = cname_for_rm.split('-').next().unwrap_or(&cname_for_rm).to_lowercase();
                                let hdir = home.join(format!(".{}", short_k));
                                if hdir.exists() { paths.push(hdir.to_string_lossy().into_owned()); }
                                let rf = format!("/private/etc/resolver/{}.local", short_k);
                                if fxcore::engine_residue::is_valid_engine_resolver_file(&rf) { paths.push(rf); }
                                app.confirm_remove_context = Some((cname_for_rm.clone(), paths));
                            }
                        } else if !is_sel_target && !is_stale && ctx.endpoint.starts_with("unix://") {
                            if ui.button("查看并清理此引擎").small().outline().disabled(app.docker_loading).clicked() {
                                app.docker_selected_context = cname.clone();
                                app.docker_img_checked.clear();
                                app.docker_prune_checked.clear();
                                app.start_docker_refresh();
                            }
                        }
                    });
                    ui.text(format!("Endpoint: {}", ep)).text_sm().muted().mono().w_fill().truncate();
                    ui.text(&note).text_sm().muted().w_fill();
                });
            }

            // 清理失效引擎残留的确认弹窗
            if app.confirm_remove_context.is_some() && !ui.is_dialog_open("fxclear_rm_ctx") {
                ui.open_dialog("fxclear_rm_ctx");
            }
            if let Some((cname, paths)) = app.confirm_remove_context.clone() {
                if ui.alert_dialog("fxclear_rm_ctx", format!("清理失效引擎「{cname}」的残留？"))
                    .description(format!(
                        "将执行以下清理（不影响正在使用的 OrbStack / Docker）：\n1. 通过 docker context rm 移除失效 context「{cname}」\n2. 把关联残留目录移入保险箱（可还原）：\n{}\n\n若包含 /etc/resolver 下的系统 DNS 残留，会弹一次管理员密码框删除。确认继续？",
                        if paths.is_empty() { "（无额外文件目录）".to_string() } else { paths.iter().map(|p| format!("• {p}")).collect::<Vec<_>>().join("\n") }
                    ))
                    .cancel("取消")
                    .confirm("确认清理")
                    .danger()
                    .confirmed()
                {
                    app.confirm_remove_context = None;
                    app.start_remove_stale_engine_context(&cname, paths);
                }
            }
            if ui.dialog_dismissed("fxclear_rm_ctx") {
                app.confirm_remove_context = None;
            }
        });

        // 引擎状态与 system df 卡片
        ui.card().w_fill().p(12).gap(6).children(|ui| {
            if let Some(st) = &app.docker_status {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    if !st.available {
                        ui.badge("未检测到 Docker").warning();
                    } else {
                        ui.badge(format!("Context: {}", if st.context_name.is_empty() { "default" } else { &st.context_name })).primary();
                        if st.local_socket { ui.badge("本机 Socket").success(); } else { ui.badge("远程 Context 已保护").danger(); }
                        if st.engine_running { ui.badge("引擎运行中").success(); } else { ui.badge("引擎未运行").warning(); }
                    }
                    ui.spacer();
                    if app.docker_loading {
                        ui.spinner();
                    }
                });
                ui.text(&st.note).text_sm().muted().w_fill();
                if !st.df_summary.is_empty() {
                    let bg = ui.theme().muted;
                    ui.column().w_fill().bg(bg).rounded_md().p(8).children(|ui| {
                        for line in st.df_summary.lines() {
                            ui.text(line).text_sm().mono();
                        }
                    });
                }
            } else {
                ui.row().gap(8).items_center().children(|ui| {
                    ui.spinner();
                    ui.text("正在检测 Docker 引擎与 context 状态…").text_sm().muted();
                });
            }
        });

        ui.scroll().w_fill().h_fill().gap(10).children(|ui| {
            let ready = app.docker_status.as_ref().map(|s| s.local_socket && s.engine_running).unwrap_or(false) && !app.exec_running;

            // 分类 prune 清理
            ui.card().w_fill().p(12).gap(8).children(|ui| {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text("分类一键清理（官方 prune）").font_semibold();
                    ui.text("危险项默认均不勾选").text_sm().muted();
                });

                let opts = [
                    ("builder", format!("构建缓存清理（最近 {} 小时内缓存保留）", app.config.docker_until_hours), "删除 24h 前未被复用的构建层缓存，安全可重建", 0u8),
                    ("dangling", "悬空镜像清理 (dangling images)".to_string(), "仅删除无标签且未被容器引用的镜像，安全可重新拉取", 0u8),
                    ("unused", "全部未使用镜像清理 (prune -a)".to_string(), "注意：含带标签但当前无容器在用的镜像，删除后需重新 docker pull", 1u8),
                    ("stopped", "已停止容器清理 (container prune)".to_string(), "删除所有 Exited 状态的容器，不碰正在运行的容器", 1u8),
                    ("volumes", "未挂载数据卷清理 (volume prune)".to_string(), "高危警告：可能永久删除数据库等重要数据卷，非确认清空绝不勾选！", 2u8),
                ];

                let mut toggles: Vec<(String, bool)> = Vec::new();
                for (key, title, detail, risk) in opts {
                    let mut c = app.docker_prune_checked.contains(key);
                    ui.column().w_fill().gap(2).py(2).children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.checkbox(&mut c, "").disabled(!ready);
                            ui.text(title).font_medium().w_fill();
                            match risk {
                                0 => { ui.badge("安全可重建").success(); }
                                1 => { ui.badge("谨慎").warning(); }
                                _ => { ui.badge("高危·含数据风险").danger(); }
                            };
                        });
                        ui.text(detail).text_sm().muted().ml(26);
                    });
                    if c != app.docker_prune_checked.contains(key) {
                        toggles.push((key.to_string(), c));
                    }
                }
                for (k, v) in toggles {
                    if v { app.docker_prune_checked.insert(k); } else { app.docker_prune_checked.remove(&k); }
                }

                let sel_keys = app.docker_prune_checked.clone();
                let has_danger = sel_keys.contains("unused") || sel_keys.contains("stopped") || sel_keys.contains("volumes");
                let mut run_prune = false;
                ui.row().w_fill().justify_end().children(|ui| {
                    if ui.button(format!("执行所选 prune 清理（{} 项）", sel_keys.len())).small().primary().disabled(!ready || sel_keys.is_empty()).clicked() {
                        run_prune = true;
                    }
                });
                if run_prune {
                    let bin = app.docker_status.as_ref().map(|s| s.docker_bin.clone()).unwrap_or_else(|| "docker".into());
                    let target_ctx = if app.docker_selected_context.is_empty() { None } else { Some(app.docker_selected_context.as_str()) };
                    let mut planned: Vec<PlannedItem> = Vec::new();
                    if sel_keys.contains("builder") {
                        planned.push(PlannedItem { label: "Docker 构建缓存清理".into(), action: RemovalAction::Command(wrap_ctx(target_ctx, builder_prune_cmd(&bin, app.config.docker_until_hours))), size_bytes: 0 });
                    }
                    if sel_keys.contains("dangling") {
                        planned.push(PlannedItem { label: "Docker 悬空镜像清理".into(), action: RemovalAction::Command(wrap_ctx(target_ctx, docker_cmd(&bin, &["image", "prune", "-f"]))), size_bytes: 0 });
                    }
                    if sel_keys.contains("unused") {
                        planned.push(PlannedItem { label: "Docker 未使用镜像清理".into(), action: RemovalAction::Command(wrap_ctx(target_ctx, docker_cmd(&bin, &["image", "prune", "-a", "-f"]))), size_bytes: 0 });
                    }
                    if sel_keys.contains("stopped") {
                        planned.push(PlannedItem { label: "Docker 已停止容器清理".into(), action: RemovalAction::Command(wrap_ctx(target_ctx, docker_cmd(&bin, &["container", "prune", "-f"]))), size_bytes: 0 });
                    }
                    if sel_keys.contains("volumes") {
                        planned.push(PlannedItem { label: "Docker 未挂载数据卷清理".into(), action: RemovalAction::Command(wrap_ctx(target_ctx, docker_cmd(&bin, &["volume", "prune", "-f"]))), size_bytes: 0 });
                    }
                    let warn = if sel_keys.contains("volumes") {
                        Some("你勾选了「数据卷清理 (volume prune)」！未挂载的数据卷（可能含数据库数据）将被永久删除，不可恢复。请再次确认。".to_string())
                    } else if has_danger {
                        Some("勾选了非默认的谨慎项：未使用镜像删除后需要重新拉取，已停止容器将被删除。确认不再使用再执行。".to_string())
                    } else { None };

                    app.pending_exec = Some(PendingExec {
                        kind: ExecKind::CleanDocker,
                        history_title: format!("Docker 空间清理（context: {}，{} 项）", app.docker_status.as_ref().map(|s| s.context_name.as_str()).unwrap_or("default"), planned.len()),
                        dialog_title: format!("确认对引擎 context「{}」执行 Docker prune 清理？", app.docker_status.as_ref().map(|s| s.context_name.as_str()).unwrap_or("default")),
                        mode: RemovalMode::Permanent,
                        items: planned,
                        terminate_app: None,
                        target: None,
                        admin_count: 0,
                        has_command: true,
                        est_bytes: 0,
                        extra_warning: warn,
                    });
                    app.open_confirm_now = true;
                }
            });

            // 镜像明细
            ui.card().w_fill().p(12).gap(8).children(|ui| {
                let unused_n = app.docker_images.iter().filter(|i| !i.in_use).count();
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text(format!("本地镜像明细（共 {} 个，未使用 {} 个）", app.docker_images.len(), unused_n)).font_semibold();
                    ui.text("在用的镜像禁止勾选；删除时不加 -f 由 Docker 二次把关").text_sm().muted();
                });
                ui.text_input(&mut app.docker_search).placeholder("过滤镜像名 / tag…").icon(cpui::IconName::Search).w_fill();

                let q = app.docker_search.trim().to_lowercase();
                let filtered: Vec<_> = app.docker_images.iter().filter(|i| {
                    q.is_empty() || i.repository.to_lowercase().contains(&q) || i.tag.to_lowercase().contains(&q)
                }).cloned().collect();

                let mut sel_all_unused = false;
                let mut clear_imgs = false;
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.row().gap(6).children(|ui| {
                        if ui.button("全选未使用镜像").small().outline().disabled(!ready || unused_n == 0).clicked() { sel_all_unused = true; }
                        if ui.button("全不选").small().ghost().clicked() { clear_imgs = true; }
                    });
                    ui.text(format!("已选 {} 个镜像", app.docker_img_checked.len())).text_sm().muted();
                });
                if sel_all_unused {
                    app.docker_img_checked = app.docker_images.iter().filter(|i| !i.in_use).map(|i| i.id.clone()).collect();
                } else if clear_imgs {
                    app.docker_img_checked.clear();
                }

                let mut toggles: Vec<(String, bool)> = Vec::new();
                for im in filtered.iter().take(300) {
                    let mut c = app.docker_img_checked.contains(&im.id);
                    let iid = im.id.clone();
                    let in_use = im.in_use;
                    let head_label = if im.repository == "<none>" { format!("<悬空镜像 {}>", im.short_id) } else { format!("{}:{}", im.repository, im.tag) };
                    ui.row().w_fill().px(6).py(5).gap(10).items_center().children(|ui| {
                        ui.checkbox(&mut c, "").disabled(in_use || !ready);
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.row().w_fill().gap(6).items_center().children(|ui| {
                                ui.text(&head_label).font_medium().truncate();
                                if in_use { ui.badge("容器引用中").success(); } else { ui.badge("未使用").warning(); }
                            });
                            ui.text(format!("镜像 ID: {}", im.short_id)).text_sm().muted().mono();
                        });
                        ui.text(&im.size_text).text_sm().mono().w(88).text_align(cpui::Align::End);
                    });
                    if c != app.docker_img_checked.contains(&iid) {
                        toggles.push((iid, c));
                    }
                }
                if app.docker_images.is_empty() && ready {
                    ui.text("本地暂无 Docker 镜像。").text_sm().muted().mt(8);
                }
                for (id, v) in toggles {
                    if v { app.docker_img_checked.insert(id); } else { app.docker_img_checked.remove(&id); }
                }

                ui.separator();
                let chosen: Vec<_> = app.docker_images.iter().filter(|i| !i.in_use && app.docker_img_checked.contains(&i.id)).cloned().collect();
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.text(format!("已选 {} 个未使用镜像", chosen.len())).font_semibold();
                        ui.text("通过 docker rmi 删除（官方直接删除，不进废纸篓，需重新 pull 恢复）").text_sm().muted();
                    });
                    if ui.button(format!("删除选中镜像 ({})", chosen.len())).small().danger().disabled(chosen.is_empty() || !ready).clicked() {
                        let bin = app.docker_status.as_ref().map(|s| s.docker_bin.clone()).unwrap_or_else(|| "docker".into());
                        let planned: Vec<PlannedItem> = chosen.iter().map(|im| PlannedItem {
                            label: format!("{}:{}", shorten_home(&im.repository), im.tag),
                            action: RemovalAction::Command(wrap_ctx(if app.docker_selected_context.is_empty() { None } else { Some(app.docker_selected_context.as_str()) }, rmi_cmd(&bin, &im.id))),
                            size_bytes: im.size_bytes_est,
                        }).collect();
                        let n = chosen.len();
                        app.pending_exec = Some(PendingExec {
                            kind: ExecKind::CleanDocker,
                            history_title: format!("删除指定 Docker 镜像（{} 个）", n),
                            dialog_title: format!("确认删除选中的 {} 个 Docker 镜像？", n),
                            mode: RemovalMode::Permanent,
                            items: planned,
                            terminate_app: None,
                            target: None,
                            admin_count: 0,
                            has_command: true,
                            est_bytes: chosen.iter().map(|i| i.size_bytes_est).sum(),
                            extra_warning: Some("这些镜像将从本地存储中移除（Docker 不经过废纸篓），后续使用需要重新从镜像仓库下载。".into()),
                        });
                        app.open_confirm_now = true;
                    }
                });
            });
        });
    });
}

fn wrap_ctx(ctx: Option<&str>, cmd: Vec<String>) -> Vec<String> {
    fxcore::docker_mgr::wrap_docker_command_for(ctx, cmd)
}
