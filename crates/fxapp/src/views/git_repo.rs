use cpui::Ui;
use fxcore::models::format_bytes;

use crate::state::FxClearApp;
use crate::views::shell::{bay_container, foundation_beam, load_strip, top_beam};

pub fn render_git_repo_page(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    // 处理拖入目录
    let dropped = ui.dropped_files().to_vec();
    for p in dropped {
        if p.is_dir() {
            app.git_path_input = p.to_string_lossy().into_owned();
            app.start_git_scan(&p.to_string_lossy(), app.git_min_mb);
            app.page = 9;
        }
    }

    // ===== 1. 顶梁 =====
    let mut pick_dir = false;
    top_beam(ui, "", "Git 历史大文件清理", "", |ui| {
        if ui.button("选择仓库目录…").small().outline().clicked() {
            pick_dir = true;
        }
    });
    if pick_dir {
        ui.show_file_dialog("fxclear_git_dir", cpui::FileDialog::open_folder().title("选择 Git 仓库目录").directory(std::env::home_dir().unwrap_or_default()));
    }

    // ===== 2. 荷载横梁（仓库状态参数） =====
    if let Some(r) = &app.git_repo {
        let big_total: u64 = app.git_blobs.iter().filter(|b| app.git_checked.contains(&b.sha)).map(|b| b.size_bytes).sum();
        let dirty_txt = if r.is_dirty { format!("脏（{} 处改动）", r.dirty_count) } else { "干净".to_string() };
        let head_txt = if app.git_blobs.iter().any(|b| b.in_head) {
            format!("{} 个在最新代码中", app.git_blobs.iter().filter(|b| b.in_head).count())
        } else {
            "仅存在于历史提交".to_string()
        };
        load_strip(ui, &[
            (".git 目录当前体积", format_bytes(r.dot_git_bytes)),
            ("分支 / 状态", format!("{} · {}", r.branch, dirty_txt)),
            ("大对象命中数", format!("{} 个（{}）", app.git_blobs.len(), head_txt)),
            ("已选 blob 逻辑大小", format_bytes(big_total)),
        ]);
    }

    // ===== 3. 柱网工作区 =====
    let mut run_scan = false;
    let mut threshold_change = false;

    bay_container(ui, |ui| {
        // 路径输入与阈值控制梁
        ui.column().w_fill().gap(8).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.icon(cpui::IconName::FolderOpen).size(18);
                ui.text("仓库路径").text_sm().font_medium().w(70);
                let submitted = ui.text_input(&mut app.git_path_input).placeholder("拖入任意 Git 仓库目录（或子目录）到这里，或手动输入路径…").w_fill().submitted();
                if ui.button("分析历史大文件").small().primary().disabled(app.git_scanning || app.git_cleaning).clicked() || (submitted && !app.git_scanning) {
                    run_scan = true;
                }
            });
            ui.row().w_fill().justify_between().items_center().children(|ui| {
                ui.row().gap(8).items_center().children(|ui| {
                    ui.text("大小阈值（blob 未压缩体积）").text_sm().muted();
                    let mut t_idx = match app.git_min_mb {
                        1 => 0usize, 5 => 1, 50 => 3, _ => 2,
                    };
                    ui.tabs(&mut t_idx, &[(0usize, "1 MB"), (1, "5 MB"), (2, "10 MB"), (3, "50 MB")]);
                    let new_mb = [1u32, 5, 10, 50][t_idx];
                    if new_mb != app.git_min_mb {
                        app.git_min_mb = new_mb;
                        threshold_change = true;
                    }
                });
                ui.text("可直接拖入仓库目录").text_sm().muted();
            });
        });

        if app.git_scanning {
            ui.row().w_fill().gap(8).items_center().py(8).children(|ui| {
                ui.spinner();
                ui.text(&app.git_scan_stage).text_sm().muted().w_fill();
                if ui.button("取消扫描").small().ghost().clicked() {
                    app.git_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            });
        }

        if !app.git_error.is_empty() {
            ui.alert(&app.git_error).warning();
        }

        // Git Object 原理科普折叠卡（让用户看懂为什么普通删除没用）
        let mut help_open = app.git_last_result.is_none() && app.git_repo.is_none();
        ui.collapsible("读懂原理：为什么 git rm 删了大文件，.git 反而没变小？").open(&mut help_open).children(|ui| {
            ui.column().w_fill().gap(6).py(4).children(|ui| {
                ui.text("Git 仓库里存的 4 种对象：commit（提交记录） → 指向 tree（目录快照） → 指向 blob（文件具体内容）。占空间的核心是 blob。").text_sm();
                ui.text("普通 git rm + git commit 只是在最新那次 tree 里删掉了指向 blob 的指针，历史 commit 仍然引用着这个 blob，所以它继续躺在 .git 的 packfile 里，clone/pull 照样下载！").text_sm();
                ui.text("· 方式 A「仅当前版本删除并提交」：执行 git rm（或 git rm --cached）+ git commit。当前代码干净了，但 .git 历史对象还在。").text_sm().font_medium();
                ui.text("· 方式 B「重写历史移除 git 对象（本工具推荐）」：用 git fast-export / fast-import 流式管道，按 blob 的 SHA 从所有分支与 Tag 的历史树中精确剔除该对象，重写提交引用。完成后自动保留 refs/fxclear-backup 备份引用（随时可一键回滚）；你确认仓库没问题后点「执行 GC」，旧 pack 才真正从硬盘删除、.git 体积才真正缩小。").text_sm().font_medium();
            });
        });
        if help_open { app.history_open.insert("git_help".into()); } else { app.history_open.remove("git_help"); }

        // 仓库详情与前置检查信息
        if let Some(r) = &app.git_repo {
            ui.column().w_fill().bg_muted().rounded_md().p(12).gap(4).children(|ui| {
                ui.text(format!("仓库根目录：{}　·　HEAD：{}", r.path, r.head_sha)).text_sm().mono().w_fill();
                ui.text(format!("最近提交：{}　·　累计提交数：{}　·　远程：{}", r.last_commit_summary, r.commit_count, if r.has_remote { "已配置（本工具绝不自动 git push）" } else { "无" })).text_sm().muted().w_fill();
                if let Some(prog) = &r.in_progress {
                    ui.text(format!("注意：{prog}。历史重写已禁用，请先解决后重试。")).text_sm();
                } else if r.is_dirty {
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.text(format!("工作区有 {} 处未提交改动：开启下方保护后清理时会自动 git stash 暂存现场，清理完自动恢复，不丢失你的代码。", r.dirty_count)).text_sm().font_medium();
                        ui.checkbox(&mut app.git_auto_stash, "自动暂存并恢复未提交改动（推荐开启，用 git stash 保护现场）");
                    });
                }
            });
        }

        // 历史遗留旧备份引用提醒（用户之前清理过但残留旧备份引用导致大文件被重扫/占体积的场景）
        if app.git_legacy_backup_refs > 0 {
            ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
                ui.row().w_fill().justify_between().items_center().children(|ui| {
                    ui.text(format!("检测到 {} 个历史回滚备份引用正在保留旧 Git 对象", app.git_legacy_backup_refs)).font_semibold().text_sm();
                    if ui.button("清理全部旧备份并立即 GC 瘦身").small().primary().disabled(app.git_action_running || app.git_cleaning).clicked() {
                        app.confirm_purge_legacy_backups = true;
                    }
                });
                ui.text("说明：每次历史清理时工具都会自动留一份备份引用以防您想反悔。在备份引用未被清理前，旧对象一直留在 .git 里无法被 GC 回收。若您确认近期改写的代码没有问题，点上方按钮清除所有历史备份引用并执行 GC，即可立即释放空间（清理后仅保留当前最新代码历史，不可再回滚到更早的历史版本）。").text_sm().muted().w_fill();
            });
            if app.confirm_purge_legacy_backups && !ui.is_dialog_open("fxclear_purge_legacy_bk") {
                ui.open_dialog("fxclear_purge_legacy_bk");
            }
            if app.confirm_purge_legacy_backups {
                if ui.alert_dialog("fxclear_purge_legacy_bk", "确认清理该仓库的全部历史备份并 GC？")
                    .description("将删除该仓库内所有 refs/fxclear-backup/ 备份引用并执行 git gc --prune=now 回收旧 pack 文件，.git 体积会立即真实缩小。当前工作区的代码文件与最新分支提交完全不变，只是无法再通过备份回滚到之前的旧历史。确认继续？")
                    .cancel("再想想")
                    .confirm("清理备份并释放空间")
                    .confirmed()
                {
                    app.confirm_purge_legacy_backups = false;
                    app.start_purge_old_git_backups();
                }
            }
            if ui.dialog_dismissed("fxclear_purge_legacy_bk") {
                app.confirm_purge_legacy_backups = false;
            }
        }

        // 最近一次清理结果与「回滚 / GC」操作面板（核心安全闭环）
        if !app.git_last_summary.is_empty() || app.git_action_running {
            ui.column().w_fill().bordered().rounded_md().p(12).gap(8).children(|ui| {
                ui.text("执行结果与后续确认").font_semibold();
                if app.git_action_running {
                    ui.row().gap(8).items_center().children(|ui| {
                        ui.spinner();
                        ui.text("正在执行 Git 引用恢复或 gc 物理回收（gc 可能需要几十秒）…").text_sm().muted();
                    });
                }
                if !app.git_last_summary.is_empty() {
                    ui.text(&app.git_last_summary).text_sm().w_fill().selectable();
                }

                // 找出当前仓库未执行 GC 的最近一个可回滚备份
                let rollback_candidate = app.git_backups.iter().find(|b| !b.cleaned_gc_done && app.git_last_result.as_ref().and_then(|r| r.backup_id.as_ref()) == Some(&b.id)).cloned()
                    .or_else(|| app.git_backups.iter().find(|b| !b.cleaned_gc_done).cloned());

                if let Some(bk) = rollback_candidate {
                    ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                        if ui.button(format!("↩ 反悔：回滚恢复原历史")).small().outline().disabled(app.git_action_running || app.git_cleaning).clicked() {
                            app.start_git_rollback(&bk.id);
                        }
                        if ui.button("✓ 确认无误，执行 GC 真正释放空间").small().primary().disabled(app.git_action_running || app.git_cleaning).clicked() {
                            app.start_git_finalize_gc(&bk.id);
                        }
                    });
                }
            });
        }

        // 大 blob 列表
        if !app.git_blobs.is_empty() {
            ui.row().w_fill().justify_between().items_center().pt(4).children(|ui| {
                ui.text(format!("历史中 ≥ {} 的 blob 对象（{} 个）", format_bytes(app.git_min_mb as u64 * 1024 * 1024), app.git_blobs.len())).font_bold().text_size(14);
                ui.row().gap(8).children(|ui| {
                    if ui.button("全选").small().ghost().clicked() {
                        app.git_checked = app.git_blobs.iter().map(|b| b.sha.clone()).collect();
                    }
                    if ui.button("全不选").small().ghost().clicked() {
                        app.git_checked.clear();
                    }
                });
            });

            let blobs = app.git_blobs.clone();
            ui.column().w_fill().children(|ui| {
                for (idx, b) in blobs.iter().enumerate() {
                    let mut c = app.git_checked.contains(&b.sha);
                    let sha = b.sha.clone();
                    let in_head = b.in_head;
                    let p_display = if !b.head_path.is_empty() { b.head_path.clone() } else { b.primary_path.clone() };
                    let extra_paths = if b.paths.len() > 1 { format!("（同一 blob 还被另外 {} 个路径引用）", b.paths.len() - 1) } else { String::new() };
                    let dt = if b.last_touch_date.is_empty() { "未知时间".to_string() } else { b.last_touch_date.clone() };
                    let sha_short = if b.sha.len() >= 10 { b.sha[..10].to_string() } else { b.sha.clone() };
                    let sz = b.size_bytes;

                    ui.column().w_fill().py(10).gap(4).children(|ui| {
                        ui.row().w_fill().gap(10).items_center().children(|ui| {
                            ui.checkbox(&mut c, "");
                            ui.text(format!("{}", p_display)).font_medium().w_fill().truncate();
                            if in_head {
                                ui.badge("最新代码仍引用").warning();
                            } else if b.in_remote_tracking_only {
                                ui.badge("仅 origin 跟踪引用残留");
                            } else {
                                ui.badge("仅历史残留").success();
                            }
                            ui.text(format_bytes(sz)).font_bold().mono().w(92).text_align(cpui::Align::End);
                        });
                        ui.row().w_fill().pl(28).children(|ui| {
                            ui.text(format!("blob {sha_short} · 最后引用 {dt} · 历史改动约 {} 次 · {extra_paths}", b.commit_refs)).text_sm().muted().mono().truncate();
                        });
                    });
                    hairline(ui);
                    let _ = idx;
                    if c { app.git_checked.insert(sha); } else { app.git_checked.remove(&sha); }
                }
            });
        } else if app.git_repo.is_some() && !app.git_scanning && app.git_error.is_empty() {
            ui.text("扫描完成：当前历史中没有超过所选阈值的 blob 对象（仓库很干净）。").text_sm().muted();
        }

        // 模式 A 专属参数（放在工作区底部让勾选不受底部空间挤压）
        if app.git_mode_idx == 1 {
            ui.row().w_fill().gap(16).items_center().pt(4).children(|ui| {
                ui.checkbox(&mut app.git_del_disk, "同时从当前磁盘文件夹删除这些文件（不勾则只停止 Git 跟踪、保留磁盘文件）");
                if !app.git_del_disk {
                    ui.checkbox(&mut app.git_add_ignore, "将保留的文件路径追加进 .gitignore 并一起提交");
                }
            });
        }
    });

    if run_scan || threshold_change {
        let p = app.git_path_input.trim().to_string();
        if !p.is_empty() {
            app.start_git_scan(&p, app.git_min_mb);
        }
    }

    // ===== 4. 基础地梁 =====
    foundation_beam(ui, |ui| {
        let chosen_count = app.git_blobs.iter().filter(|b| app.git_checked.contains(&b.sha)).count();
        ui.column().w_fill().gap(3).children(|ui| {
            ui.text(format!("已选 {} 个 blob 对象", chosen_count)).font_semibold();
            let status_reason = if chosen_count == 0 {
                "请先在上方列表勾选至少 1 个大文件（默认已全部勾选，可点「全选」）"
            } else if app.git_scanning {
                "正在后台扫描仓库，请稍候…"
            } else if app.git_action_running {
                "正在执行 Git 后台操作…"
            } else if app.git_mode_idx == 1 {
                "模式 A：仅当前版本 git rm + commit（不动历史 blob，.git 体积不变）"
            } else if app.git_auto_stash {
                "模式 B：重写历史剔除对象；若有未提交改动会自动 stash 保护并恢复"
            } else {
                "模式 B：重写历史（已关闭自动暂存，要求工作区干净）"
            };
            ui.text(status_reason).text_sm().muted();
        });

        let mut m = app.git_mode_idx;
        ui.tabs(&mut m, &[(0usize, "重写历史清除对象"), (1, "仅当前版本提交")]);
        if m != app.git_mode_idx { app.git_mode_idx = m; }

        if app.git_mode_idx == 0 {
            ui.checkbox(&mut app.git_auto_stash, "自动保护未提交改动");
        }

        if ui.button("执行大文件清理…").danger().disabled(chosen_count == 0 || app.git_cleaning || app.git_scanning || app.git_action_running).clicked() {
            app.git_pending_confirm_shas = app.git_checked.clone();
            app.git_show_confirm = true;
        }
    });

    draw_git_confirm_dialog(app, ui);
}

fn draw_git_confirm_dialog(app: &mut FxClearApp, ui: &mut Ui<'_>) {
    if app.git_show_confirm && !ui.is_dialog_open("fxclear_git_exec_confirm") {
        ui.open_dialog("fxclear_git_exec_confirm");
    }
    if !app.git_show_confirm {
        if ui.is_dialog_open("fxclear_git_exec_confirm") {
            ui.close_dialog("fxclear_git_exec_confirm");
        }
        return;
    }
    let is_rewrite = app.git_mode_idx == 0;
    let chosen: Vec<_> = app.git_blobs.iter().filter(|b| app.git_checked.contains(&b.sha)).collect();
    let n = chosen.len();
    let total_sz: u64 = chosen.iter().map(|b| b.size_bytes).sum();
    let in_head_n = chosen.iter().filter(|b| b.in_head).count();
    let repo_dirty = app.git_repo.as_ref().map(|r| r.is_dirty).unwrap_or(false);
    let repo_path = app.git_repo.as_ref().map(|r| r.path.clone()).unwrap_or_default();

    let mut cancel = false;
    let mut confirm = false;
    ui.dialog("fxclear_git_exec_confirm").title(if is_rewrite { "确认重写 Git 历史清除大对象？" } else { "确认在当前版本删除并提交？" }).children(|ui| {
        ui.column().w_fill().gap(12).children(|ui| {
            ui.row().w_fill().gap(8).children(|ui| {
                ui.column().w_fill().bg_muted().rounded_md().p(8).gap(2).children(|ui| {
                    ui.text("blob 对象数").text_sm().muted();
                    ui.text(format!("{n} 个")).font_semibold();
                });
                ui.column().w_fill().bg_muted().rounded_md().p(8).gap(2).children(|ui| {
                    ui.text("逻辑大小合计").text_sm().muted();
                    ui.text(format_bytes(total_sz)).font_semibold();
                });
                ui.column().w_fill().bg_muted().rounded_md().p(8).gap(2).children(|ui| {
                    ui.text("其中在 HEAD 中").text_sm().muted();
                    ui.text(format!("{in_head_n} 个")).font_semibold();
                });
            });
            ui.text(format!("目标仓库：{repo_path}")).text_sm().mono().w_fill();

            if is_rewrite {
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text("· 历史清理原理：用 git fast-export / fast-import 按 blob SHA 精确剔除历史树中的对象并重写所有分支引用（commit SHA 会变）。").text_sm().w_fill();
                    ui.text("· 安全兜底：自动创建 refs/fxclear-backup 备份引用。改完不立即物理删除，你可以先「一键回滚」，确认没问题后再执行 GC 释放磁盘空间。").text_sm().w_fill();
                    if repo_dirty {
                        if app.git_auto_stash {
                            ui.text("· 未提交改动保护：已开启自动 git stash，会先暂存您的未提交代码（含未跟踪新文件），清理完成后自动恢复。").text_sm().font_medium().w_fill();
                        } else {
                            ui.text("· 注意：当前工作区有未提交改动，且未开启自动暂存保护，执行将被拦截！请先开启底部「自动保护未提交改动」或手动 commit。").text_sm().font_medium().w_fill();
                        }
                    } else {
                        ui.text("· 已检查工作区状态：当前干净，允许安全改写。").text_sm().muted().w_fill();
                    }
                    ui.text("· 若有远程仓库：推送历史改写需要 git push --force-with-lease（本工具绝不自动推送）。").text_sm().muted().w_fill();
                });
            } else {
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text(if app.git_del_disk { "· 执行 git rm：同时删除磁盘工作区文件并提交一条新 commit。" } else { "· 执行 git rm --cached：只从 Git 索引移除并提交，磁盘上的文件原样保留。" }).text_sm().w_fill();
                    ui.text("· 只提交本次选中的文件，不会把你其他未暂存修改带进 commit。").text_sm().w_fill();
                    ui.text("· 提醒：该模式不清除历史 .git 中的 blob，仓库体积不会缩小。").text_sm().muted().w_fill();
                });
            }

            ui.row().w_fill().justify_end().gap(8).pt(4).children(|ui| {
                if ui.button("取消").small().outline().clicked() {
                    cancel = true;
                }
                if ui.button(if is_rewrite { "备份并开始重写" } else { "执行 git rm 并提交" }).small().primary().clicked() {
                    confirm = true;
                }
            });
        });
    });

    if cancel || ui.dialog_dismissed("fxclear_git_exec_confirm") {
        ui.close_dialog("fxclear_git_exec_confirm");
        app.git_show_confirm = false;
    } else if confirm {
        ui.close_dialog("fxclear_git_exec_confirm");
        app.git_show_confirm = false;
        app.start_git_execute_plan();
    }
}

fn hairline(ui: &mut Ui<'_>) {
    let c = ui.theme().border;
    ui.row().w_fill().h(1).bg(c).children(|_| {});
}
