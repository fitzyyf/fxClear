use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use fxcore::config::save_config;

use fxcore::process_mgr::list_processes;
use fxcore::updater::{check_updates, run_streaming_command};

use crate::state::FxClearApp;
use crate::worker::WorkerMsg;

impl FxClearApp {

    pub fn start_orphan_scan(&mut self) {
        let Some(waker) = self.waker.clone() else { return };
        self.orphan_view.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.orphan_view.cancel = Arc::clone(&cancel);
        self.orphan_view.job_gen += 1;
        let job_gen = self.orphan_view.job_gen;
        self.orphan_view.started = true;
        self.orphan_view.scanning = true;
        self.orphan_view.stage = "准备扫描无主残留…".into();
        self.orphan_view.items.clear();
        self.orphan_view.checked.clear();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let w_p = waker.clone();
            let items = fxcore::orphan_scanner::scan_orphans(Arc::clone(&cancel), move |stage, count| {
                let _ = tx_p.send(WorkerMsg::OrphanProgress { job_gen, stage: stage.to_string(), count });
                w_p.wake();
            });
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let mut items_with_eng = items.clone();
            for m in fxcore::engine_residue::scan_orphaned_engine_residues() {
                let li = m.leftover;
                if items_with_eng.iter().any(|x| !li.path.is_empty() && x.path == li.path) {
                    continue;
                }
                let plain_what = if li.path.starts_with("/private/etc/resolver") {
                    format!("{} 留下的本地域名解析配置（.local 域名指向已失效，删除不影响你正常上网和现有引擎）", m.engine_name)
                } else if li.name.contains("Context") {
                    format!("{} 卸载后留在 Docker 配置里的无效条目（删掉后 docker context ls 不再冒出失效条目）", m.engine_name)
                } else {
                    format!("{} 软件已经不在了，这是它留在主目录隐藏处的配置和日志残留", m.engine_name)
                };
                let mtime = fxcore::fsutil::mtime_of(&li.path).unwrap_or(0);
                items_with_eng.push(fxcore::models::OrphanItem {
                    id: li.id.clone(),
                    path: li.path.clone(),
                    name: li.name.clone(),
                    inferred_identifier: li.path.clone(),
                    size_bytes: li.size_bytes,
                    size_known: true,
                    reason: li.reason.clone(),
                    confidence: li.confidence,
                    needs_admin: li.needs_admin,
                    kind_label: "引擎卸载残留".to_string(),
                    verdict: 0,
                    plain_source: format!("{}（已卸载）", m.engine_name),
                    plain_what,
                    last_modified_ts: mtime,
                    action: fxcore::models::RemovalAction::Path(li.path.clone()),
                });
            }
            // 把 Dock 失效问号图标也统一并入 OrphanItem（action = DockRemove(本地路径)）
            if !cancel.load(Ordering::Relaxed) {
                for e in fxcore::dock_cleaner::scan_orphan_icons() {
                    if items_with_eng.iter().any(|x| x.id == format!("dock:{}", e.local_path)) { continue; }
                    items_with_eng.push(fxcore::models::OrphanItem {
                        id: format!("dock:{}", e.local_path),
                        name: format!("{} 的失效图标", e.label),
                        path: String::new(),
                        inferred_identifier: e.local_path.clone(),
                        size_bytes: 0,
                        size_known: true,
                        reason: format!("Dock 磁贴指向 {} 但该 App 已不存在", e.local_path),
                        confidence: 0.98,
                        needs_admin: false,
                        kind_label: "Dock 图标".into(),
                        verdict: 0,
                        plain_source: e.label.clone(),
                        plain_what: format!("程序坞上还留着「{}」的图标，但应用本体已经不存在了（会显示成问号）。清理后自动从 Dock 移除，不影响其他图标。", e.label),
                        last_modified_ts: 0,
                        action: fxcore::models::RemovalAction::DockRemove(e.local_path),
                    });
                }
            }
            let _ = tx.send(WorkerMsg::OrphansLoaded { job_gen, items: items_with_eng.clone() });
            waker.wake();
            for it in &items_with_eng {
                if cancel.load(Ordering::Relaxed) { break; }
                if !matches!(&it.action, fxcore::models::RemovalAction::Path(_)) || it.size_known { continue; }
                let s = fxcore::fsutil::total_size(&it.path, &cancel);
                if !cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(WorkerMsg::OrphanItemSize { job_gen, id: it.id.clone(), size: s });
                    waker.wake();
                }
            }
            waker.wake();
        });
    }

    pub fn save_cfg(&mut self) {
        self.proc_auto = self.config.proc_auto_refresh;
        let _ = save_config(&self.config);
    }

    pub fn start_check_updates(&mut self) {
        if self.updates_checking || self.upgrading {
            return;
        }
        self.start_check_system_update();
        let Some(waker) = self.waker.clone() else { return };
        self.updates_checking = true;
        self.updates_gen += 1;
        self.updates_stage = "开始检查更新…".into();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let w_p = waker.clone();
            let list = check_updates(true, move |stage| {
                let _ = tx_p.send(WorkerMsg::UpdateCheckStage(stage.to_string()));
                w_p.wake();
            });
            let _ = tx.send(WorkerMsg::UpdatesLoaded(list));
            waker.wake();
        });
    }

    /// 独立刷新「系统与自带应用更新（softwareupdate）」与 App Store mas 状态（与 Brew 检查互不阻塞）
    pub fn start_check_system_update(&mut self) {
        if self.sys_update_checking {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.sys_update_checking = true;
        self.sys_update_loaded = false;
        self.sys_update_stage = "正在向 Apple 服务器查询 macOS 与 Safari 更新…".into();
        self.sys_update_error.clear();
        self.sys_update_cancel.store(false, Ordering::Relaxed);
        let cancel = Arc::clone(&self.sys_update_cancel);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(WorkerMsg::SystemUpdateStage("正在查询 Apple 软件更新目录（约 5~20 秒）…".into()));
            waker.wake();
            let result = fxcore::system_update::scan_softwareupdate_network(&cancel);
            let history = fxcore::system_update::read_update_history();
            let mas = fxcore::system_update::check_mas_outdated();
            let mut app_store_count = 0usize;
            if let Ok(entries) = std::fs::read_dir("/Applications") {
                for e in entries.flatten() {
                    if e.path().extension().map(|x| x == "app").unwrap_or(false)
                        && e.path().join("Contents/_MASReceipt/receipt").is_file() {
                        app_store_count += 1;
                    }
                }
            }
            let _ = tx.send(WorkerMsg::SystemUpdateLoaded { result, history, mas, app_store_count });
            waker.wake();
        });
    }

    pub fn start_upgrade_selected(&mut self) {
        self.start_upgrade_ids(self.update_checked.clone());
    }

    pub fn start_upgrade_ids(&mut self, ids: std::collections::HashSet<String>) {
        if self.upgrading || self.updates_checking {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        let selected: Vec<_> = self
            .updates
            .iter()
            .filter(|c| c.can_one_click() && ids.contains(&c.id))
            .cloned()
            .collect();
        if selected.is_empty() {
            return;
        }
        self.upgrading = true;
        self.upgrade_cancel.store(false, Ordering::Relaxed);
        let cancel = Arc::clone(&self.upgrade_cancel);
        self.upgrade_logs.clear();
        self.upgrades_done = 0;
        self.upgrades_total = selected.len();
        let tx = self.tx.clone();

        std::thread::spawn(move || {
            let mut ok_cnt = 0usize;
            let mut fail_cnt = 0usize;
            let total = selected.len();
            for (i, c) in selected.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(WorkerMsg::UpgradeLog("用户取消了剩余批量升级任务".into()));
                    break;
                }
                let cmd = c.one_click_command().unwrap_or_default();
                let header = format!("==> [{}/{}] {} ({} → {}) : $ {}", i + 1, total, c.name, c.current_version, c.latest_version, cmd.join(" "));
                let _ = tx.send(WorkerMsg::UpgradeLog(header));
                waker.wake();

                let tx_l = tx.clone();
                let w_l = waker.clone();
                let ok = run_streaming_command(&cmd, &cancel, 600, move |line| {
                    if !line.trim().is_empty() {
                        let _ = tx_l.send(WorkerMsg::UpgradeLog(line));
                        w_l.wake();
                    }
                });
                if ok { ok_cnt += 1; } else { fail_cnt += 1; }
                let _ = tx.send(WorkerMsg::UpgradeOneDone { name: c.name.clone(), ok });
                waker.wake();
            }
            let _ = tx.send(WorkerMsg::UpgradeAllDone { ok: ok_cnt, fail: fail_cnt });
            waker.wake();
        });
    }

    pub fn cancel_upgrades(&mut self) {
        self.upgrade_cancel.store(true, Ordering::Relaxed);
        self.upgrade_logs.push("正在请求取消…".into());
    }

    pub fn start_docker_refresh(&mut self) {
        if self.docker_loading {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.docker_loading = true;
        self.docker_started = true;
        let tx = self.tx.clone();
        let sel_ctx = self.docker_selected_context.trim().to_string();
        std::thread::spawn(move || {
            let contexts = fxcore::docker_mgr::list_engine_contexts();
            let ctx_arg = if sel_ctx.is_empty() { None } else { Some(sel_ctx.as_str()) };
            let status = fxcore::docker_mgr::docker_status_for(ctx_arg);
            let images = if status.local_socket && status.engine_running {
                fxcore::docker_mgr::list_docker_images_for(&status.docker_bin, ctx_arg)
            } else {
                Vec::new()
            };
            let _ = tx.send(WorkerMsg::DockerLoaded { status, images, contexts });
            waker.wake();
        });
    }

    pub fn start_proc_refresh(&mut self) {
        if self.procs_loading {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.procs_loading = true;
        self.last_proc_refresh = Some(std::time::Instant::now());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let list = list_processes();
            let _ = tx.send(WorkerMsg::ProcsLoaded(list));
            waker.wake();
        });
    }

    pub fn exec_signal_process(&mut self, pid: i32, force: bool) {
        match fxcore::process_mgr::signal_process(pid, force) {
            Ok(msg) => self.toasts.push((msg, 0)),
            Err(msg) => self.toasts.push((msg, 2)),
        }
        self.start_proc_refresh();
    }

    pub fn open_app_uninstall_by_path(&mut self, app_path: &str) {
        self.page = 0;
        self.apps_sub_tab = 0;
        self.app_search.clear();
        self.app_filter = 0;
        if let Some(existing) = self.apps.iter().find(|a| a.path == app_path).cloned() {
            self.select_app(existing);
        } else if let Some(t) = fxcore::app_inventory::custom_app_target(std::path::Path::new(app_path)) {
            self.apps.push(t.clone());
            self.select_app(t);
        }
    }
}

impl FxClearApp {
    pub fn refresh_vault_batches(&mut self) {
        self.vault_batches = fxcore::vault::list_vault_batches();
    }

    pub fn start_port_refresh(&mut self, force: bool, manual: bool) {
        if self.ports_loading {
            return;
        }
        if !force && !self.port.auto {
            // 允许手动调用但保持时间戳更新一致
        }
        let Some(waker) = self.waker.clone() else { return };
        self.ports_loading = true;
        self.ports_started = true;
        self.last_port_refresh = Some(std::time::Instant::now());
        let listen_only = self.port.only_listen;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            // 用轻量 nettop -n（无 DNS 反查）获取两次采样差分算出每个进程的实时流量速率
            let run_once = || fxcore::fsutil::run_process("/usr/bin/nettop", &["-P", "-x", "-n", "-J", "bytes_in,bytes_out", "-l", "1"], 6);
            let s1 = run_once();
            let m1 = fxcore::network_flow::parse_nettop_cumulative(&s1.stdout);
            let t1 = std::time::Instant::now();
            std::thread::sleep(std::time::Duration::from_millis(900));
            let s2 = run_once();
            let m2 = fxcore::network_flow::parse_nettop_cumulative(&s2.stdout);
            let dt = t1.elapsed().as_secs_f64().max(0.3);
            let mut rates: HashMap<i32, (f64, f64)> = HashMap::new();
            if s1.ok() || !m1.is_empty() {
                for (pid, (in2, out2)) in &m2 {
                    if let Some((in1, out1)) = m1.get(pid) {
                        let rx = in2.saturating_sub(*in1) as f64 / dt;
                        let tx_b = out2.saturating_sub(*out1) as f64 / dt;
                        if rx > 0.0 || tx_b > 0.0 {
                            rates.insert(*pid, (rx, tx_b));
                        }
                    }
                }
            }
            let list = fxcore::port_mgr::list_ports_with_rates(listen_only, &rates);
            let _ = tx.send(WorkerMsg::PortsLoadedWithRates(list, rates, manual));
            waker.wake();
        });
    }

    pub fn start_excavate(&mut self) {
        if self.orphan_view.excavating {
            return;
        }
        let kw = self.orphan_view.excavate_kw.trim().to_string();
        if kw.chars().count() < 2 {
            self.toasts.push(("请输入至少 2 个字的软件名称或关键词（如 Sketch、钉钉、Postman）".into(), 1));
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.orphan_view.excavate_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        let cancel = self.orphan_view.excavate_cancel.clone();
        self.orphan_view.excavating = true;
        self.orphan_view.excavate_stage = format!("开始考古挖掘「{kw}」的遗留痕迹…");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_s = tx.clone();
            let w_s = waker.clone();
            let mut items = fxcore::orphan_scanner::excavate_keyword(&kw, cancel, move |stage| {
                let _ = tx_s.send(WorkerMsg::ExcavateStage(stage.to_string()));
                w_s.wake();
            });
            let cancel_flag = AtomicBool::new(false);
            for it in items.iter_mut().take(150) {
                it.size_bytes = fxcore::fsutil::total_size(&it.path, &cancel_flag);
                it.size_known = true;
            }
            let _ = tx.send(WorkerMsg::ExcavateDone { keyword: kw, items });
            waker.wake();
        });
    }

    pub fn run_restore_vault(&mut self, batch_id: &str) {
        if self.vault_task_running {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.vault_task_running = true;
        let tx = self.tx.clone();
        let bid = batch_id.to_string();
        std::thread::spawn(move || {
            let r = fxcore::vault::restore_vault_batch(&bid);
            let msg = if r.failed_count == 0 {
                format!("还原成功：{} 项已精确放回原位置", r.deleted_count)
            } else {
                format!("已还原 {} 项，{} 项未还原（上方查看原因）", r.deleted_count, r.failed_count)
            };
            let _ = tx.send(WorkerMsg::VaultTaskDone {
                label: "保险箱放回原处".into(),
                mode: fxcore::models::RemovalMode::Vault,
                toast_msg: msg,
                report: r,
            });
            waker.wake();
        });
    }

    pub fn run_purge_vault(&mut self, batch_id: &str) {
        if self.vault_task_running {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.vault_task_running = true;
        let tx = self.tx.clone();
        let bid = batch_id.to_string();
        std::thread::spawn(move || {
            let r = fxcore::vault::purge_vault_batch(&bid);
            let msg = if r.failed_count == 0 {
                format!("已从保险箱彻底清除，真正释放 {}", fxcore::models::format_bytes(r.freed_bytes))
            } else {
                "保险箱清理未完成（部分文件需管理员权限或正被占用）".into()
            };
            let _ = tx.send(WorkerMsg::VaultTaskDone {
                label: "保险箱彻底清空批次".into(),
                mode: fxcore::models::RemovalMode::Permanent,
                toast_msg: msg,
                report: r,
            });
            waker.wake();
        });
    }
}

impl FxClearApp {
    pub fn start_agent_load(&mut self) {
        let Some(waker) = self.waker.clone() else { return };
        self.agent_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.agent_cancel = Arc::clone(&cancel);
        self.agent_gen += 1;
        let job_gen = self.agent_gen;
        self.agent_loading = true;
        let days = self.agent_retention_days;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let items = fxcore::agent_cleaner::list_agent_cache_items(days);
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let _ = tx.send(WorkerMsg::AgentItemsLoaded(items.clone()));
            waker.wake();

            let tx_s = tx.clone();
            let w_s = waker.clone();
            fxcore::agent_cleaner::compute_agent_sizes(&items, cancel, move |id, sz| {
                let mut m = HashMap::new();
                m.insert(id.to_string(), sz);
                let _ = tx_s.send(WorkerMsg::AgentItemSizes(m));
                w_s.wake();
            });
            waker.wake();
            let _ = job_gen;
        });
    }

    pub fn start_git_inspect_only(&mut self, path: &str) {
        let Some(waker) = self.waker.clone() else { return };
        let p = path.to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::git_cleaner::inspect_repo(&p);
            let _ = tx.send(WorkerMsg::GitInspectResult { result: r });
            waker.wake();
        });
    }

    pub fn start_git_scan(&mut self, path: &str, min_mb: u32) {
        if self.git.scanning || path.trim().is_empty() {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.git.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.git.cancel = Arc::clone(&cancel);
        self.git.scanning = true;
        self.git.error.clear();
        self.git.last_result = None;
        self.git.last_summary.clear();
        self.git.scan_stage = "正在检查 Git 仓库状态…".into();
        let p = path.trim().to_string();
        let min_bytes = (min_mb.max(1) as u64) * 1024 * 1024;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_s = tx.clone();
            let w_s = waker.clone();
            let res = fxcore::git_cleaner::scan_large_blobs(&p, min_bytes, cancel, move |stage| {
                let _ = tx_s.send(WorkerMsg::GitScanStage(stage.to_string()));
                w_s.wake();
            });
            let _ = tx.send(WorkerMsg::GitScanDone { result: res });
            waker.wake();
        });
    }

    pub fn start_git_scan_only_blobs(&mut self) {
        // GitCleanDone 后复用扫描刷新大文件与 .git 大小
        if let Some(repo) = self.git.repo.clone() {
            let p = repo.path.clone();
            self.git.backups = fxcore::git_cleaner::list_git_backups(Some(&p));
            let min_mb = self.git.min_mb;
            self.start_git_scan(&p, min_mb);
        }
    }

    pub fn start_git_execute_plan(&mut self) {
        if self.git.cleaning {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        let Some(repo) = self.git.repo.clone() else { return };
        let chosen: Vec<fxcore::git_cleaner::GitLargeBlob> = self.git.blobs.iter().filter(|b| self.git.checked.contains(&b.sha)).cloned().collect();
        if chosen.is_empty() {
            return;
        }
        self.git.cleaning = true;
        self.git.clean_stage = "开始执行 Git 大文件清理…".into();
        self.git.clean_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        let cancel = self.git.clean_cancel.clone();
        let tx = self.tx.clone();

        let del_disk = self.git.del_disk;
        let add_ig = self.git.add_ignore;

        let mode_idx = self.git.mode_idx;
        let app_auto_stash = self.git.auto_stash;
        std::thread::spawn(move || {
            let result = if mode_idx == 1 {
                fxcore::git_cleaner::execute_head_removal(&repo.path, &chosen, del_disk, add_ig, cancel)
            } else {
                let shas: Vec<String> = chosen.iter().map(|b| b.sha.clone()).collect();
                let tx_s = tx.clone();
                let w_s = waker.clone();
                let auto_stash = app_auto_stash;
                fxcore::git_cleaner::execute_history_rewrite(&repo.path, &shas, auto_stash, cancel, move |stage| {
                    let _ = tx_s.send(WorkerMsg::GitCleanStage(stage.to_string()));
                    w_s.wake();
                })
            };
            let summary = match &result {
                Ok(r) => r.summary_message.clone(),
                Err(e) => e.clone(),
            };
            let _ = tx.send(WorkerMsg::GitCleanDone { result, summary_text: summary });
            waker.wake();
        });
    }

    pub fn start_git_rollback(&mut self, backup_id: &str) {
        if self.git.action_running {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.git.action_running = true;
        let bid = backup_id.to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::git_cleaner::rollback_git_backup(&bid);
            let (title, ok, msg) = match &r {
                Ok(res) => ("回滚恢复原历史".to_string(), true, res.summary_message.clone()),
                Err(e) => ("回滚未执行".to_string(), false, e.clone()),
            };
            let _ = tx.send(WorkerMsg::GitFinalActionDone { title, message: msg, ok, dot_before: 0, dot_after: 0 });
            waker.wake();
        });
    }

    pub fn start_git_finalize_gc(&mut self, backup_id: &str) {
        if self.git.action_running {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.git.action_running = true;
        let bid = backup_id.to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            match fxcore::git_cleaner::finalize_git_gc(&bid) {
                Ok((old_sz, new_sz)) => {
                    let freed = old_sz.saturating_sub(new_sz);
                    let msg = format!("已删除备份引用并执行 git gc --prune=now。.git 目录大小：{} → {}（实际释放 {}）", fxcore::models::format_bytes(old_sz), fxcore::models::format_bytes(new_sz), fxcore::models::format_bytes(freed));
                    let _ = tx.send(WorkerMsg::GitFinalActionDone { title: "GC 回收完成".into(), message: msg, ok: true, dot_before: old_sz, dot_after: new_sz });
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::GitFinalActionDone { title: "GC 回收失败".into(), message: e, ok: false, dot_before: 0, dot_after: 0 });
                }
            }
            waker.wake();
        });
    }
}


impl FxClearApp {
    pub fn start_privacy_scan_all(&mut self) {
        if self.priv_loading { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.priv_loading = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let notifs = fxcore::tcc_cleaner::scan_notification_orphans();
            let fda_ok = fxcore::tcc_cleaner::is_fda_readable_for_tcc();
            let tcc_rows = if fda_ok {
                fxcore::tcc_cleaner::scan_tcc_db_orphans()
            } else {
                Err("未开启完全磁盘访问".into())
            };
            let _ = tx.send(WorkerMsg::PrivacyScanDone { notifs, tcc_rows, fda_ok });
            waker.wake();
        });
    }

    pub fn start_clean_notif(&mut self, indices: Vec<usize>) {
        if self.priv_busy { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.priv_busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::tcc_cleaner::clean_notification_orphans(&indices);
            let _ = tx.send(WorkerMsg::PrivacyCleanDone(r));
            waker.wake();
        });
    }

    pub fn start_clean_tcc_rows(&mut self, rows: Vec<fxcore::tcc_cleaner::TccOrphanRow>) {
        if self.priv_busy { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.priv_busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::tcc_cleaner::clean_tcc_orphans(&rows);
            let _ = tx.send(WorkerMsg::PrivacyCleanDone(r));
            waker.wake();
        });
    }

    pub fn start_manual_tcc_reset(&mut self, bid: String) {
        if self.priv_busy { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.priv_busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::tcc_cleaner::manual_reset_app_permissions(&bid);
            let _ = tx.send(WorkerMsg::PrivacyCleanDone(r));
            waker.wake();
        });
    }

    pub fn start_set_gatekeeper(&mut self, allow: bool) {
        if self.priv_busy { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.priv_busy = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::launch_tweaks::set_gatekeeper_allow_anywhere(allow);
            let _ = tx.send(WorkerMsg::TweakActionDone(r));
            waker.wake();
        });
    }
}


impl FxClearApp {
    pub fn start_purge_old_git_backups(&mut self) {
        if self.git.action_running { return; }
        let Some(waker) = self.waker.clone() else { return };
        let Some(repo) = self.git.repo.clone() else { return };
        self.git.action_running = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            match fxcore::git_cleaner::purge_all_backups_and_gc(&repo.path) {
                Ok((old_sz, new_sz)) => {
                    let freed = old_sz.saturating_sub(new_sz);
                    let msg = format!("已清理全部历史备份引用并执行 git gc。.git 从 {} 缩小到 {}（释放 {}）", fxcore::models::format_bytes(old_sz), fxcore::models::format_bytes(new_sz), fxcore::models::format_bytes(freed));
                    let _ = tx.send(WorkerMsg::GitFinalActionDone { title: "旧备份清理完成".into(), message: msg, ok: true, dot_before: old_sz, dot_after: new_sz });
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::GitFinalActionDone { title: "旧备份清理失败".into(), message: e, ok: false, dot_before: 0, dot_after: 0 });
                }
            }
            waker.wake();
        });
    }

    pub fn start_check_self_update(&mut self) {
        if self.update_checking { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.update_checking = true;
        self.update_msg = "正在连接 GitHub 检查最新版本…".into();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::self_update::fetch_latest_release();
            let _ = tx.send(WorkerMsg::UpdateCheckResult(r));
            waker.wake();
        });
    }

    pub fn start_do_delta_upgrade(&mut self) {
        if self.update_running { return; }
        let Some(rel) = self.update_info.clone() else { return };
        let Some(waker) = self.waker.clone() else { return };
        self.update_running = true;
        self.update_logs.clear();
        let tag = rel.tag_name.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_log = tx.clone();
            let w_log = waker.clone();
            let log_cb = move |msg: &str| {
                let _ = tx_log.send(WorkerMsg::UpdateProgressLog(msg.to_string()));
                w_log.wake();
            };
            let cancel = AtomicBool::new(false);
            let res = fxcore::self_update::run_delta_patch_upgrade(&rel, &cancel, log_cb);
            match res {
                Ok(msg) => {
                    let _ = tx.send(WorkerMsg::UpdateUpgradeDone { ok: true, message: msg, tag });
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::UpdateUpgradeDone { ok: false, message: e, tag: String::new() });
                }
            }
            waker.wake();
        });
    }
}

impl FxClearApp {
    pub fn start_social_scan(&mut self) {
        let Some(waker) = self.waker.clone() else { return };
        self.social_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.social_cancel = Arc::clone(&cancel);
        self.social_loading = true;
        self.social_started = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let items = fxcore::social_cleaner::scan_social_items();
            if cancel.load(std::sync::atomic::Ordering::Relaxed) { return; }
            let _ = tx.send(WorkerMsg::SocialItemsLoaded(items.clone()));
            waker.wake();

            let tx_s = tx.clone();
            let w_s = waker.clone();
            fxcore::social_cleaner::compute_social_sizes(&items, cancel, move |id, size| {
                let _ = tx_s.send(WorkerMsg::SocialItemSize { id: id.to_string(), size });
                w_s.wake();
            });
            waker.wake();
        });
    }

    pub fn start_remove_stale_engine_context(&mut self, ctx_name: &str, extra_paths: Vec<String>) {
        let Some(waker) = self.waker.clone() else { return };
        let cname = ctx_name.to_string();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut notes: Vec<String> = Vec::new();
            if !cname.is_empty() {
                match fxcore::docker_mgr::remove_docker_context(&cname) {
                    Ok(m) => notes.push(m),
                    Err(e) => notes.push(e),
                }
            }
            let mut vault_paths: Vec<String> = Vec::new();
            let mut resolver_paths: Vec<String> = Vec::new();
            for p in extra_paths {
                if fxcore::engine_residue::is_valid_engine_resolver_file(&p) {
                    resolver_paths.push(p);
                } else if std::path::Path::new(&p).exists() {
                    vault_paths.push(p);
                }
            }
            if !vault_paths.is_empty() {
                let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let planned: Vec<fxcore::models::PlannedItem> = vault_paths.iter().map(|p| fxcore::models::PlannedItem {
                    label: p.clone(),
                    action: fxcore::models::RemovalAction::Path(p.clone()),
                    size_bytes: 0,
                }).collect();
                let rep = fxcore::removal::execute_removal(&planned, fxcore::models::RemovalMode::Vault, None, cancel, |_, _, _| {});
                notes.push(format!("已把 {} 个引擎目录移入保险箱（可还原），失败 {} 项", rep.trashed_count + rep.deleted_count, rep.failed_count));
            }
            for rp in resolver_paths {
                let script = format!("/bin/rm -f {}", fxcore::safety::shell_quote(&rp));
                let osa = format!("do shell script {} with administrator privileges", fxcore::safety::shell_quote(&script));
                let r = fxcore::fsutil::run_process("/usr/bin/osascript", &["-e", &osa], 120);
                if r.ok() {
                    notes.push(format!("已移除系统 DNS 配置残留 {}", rp));
                } else {
                    notes.push(format!("移除 {} 需管理员授权，已跳过或取消", rp));
                }
            }
            let msg = if notes.is_empty() { "未找到需要清理的残留项".to_string() } else { notes.join("；") };
            let _ = tx.send(WorkerMsg::DockerContextActionDone(Ok(msg)));
            waker.wake();
        });
    }

    pub fn start_dequarantine_app(&mut self, path: String) {
        if self.dequarantine_running { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.dequarantine_running = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let r = fxcore::launch_tweaks::dequarantine_single_app(&path);
            let (ok, msg) = match r {
                Ok(m) => (true, m),
                Err(e) => (false, e),
            };
            let _ = tx.send(WorkerMsg::DequarantineDone { ok, msg });
            waker.wake();
        });
    }
}

impl FxClearApp {
    pub fn refresh_lan_ips_now(&mut self) {
        self.lan_ips = fxcore::net_info::get_lan_ips();
    }

    pub fn start_public_ip_refresh(&mut self, force: bool) {
        if self.public_ip_loading { return; }
        let due = self.public_ip_fetched_at.map(|t| t.elapsed() >= std::time::Duration::from_secs(300)).unwrap_or(true);
        if !force && !due && self.public_ip_info.is_some() { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.public_ip_loading = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let routes = fxcore::net_info::fetch_network_routes_info();
            let _ = tx.send(WorkerMsg::NetRoutesLoaded(routes));
            waker.wake();
        });
    }

    pub fn start_port_protocol_probe(&mut self, force: bool) {
        if self.port.protocol_probing || self.port.list.is_empty() { return; }
        // 只对本页前 80 个可见端口做真实协议探测（防止超大端口表耗时过长）
        let mut items: Vec<(String, u16, String, String, String, String)> = Vec::new();
        for b in self.port.list.iter().take(80) {
            if !force && self.port.protocols.get(&b.id).map(|p| !p.badge_label.contains("推断")).unwrap_or(false) {
                continue; // 已实测确认的端口不重复探测
            }
            let pnames = b.processes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(",");
            items.push((b.id.clone(), b.port, b.proto.clone(), b.state.clone(), b.addr.clone(), pnames));
        }
        if items.is_empty() { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.port.protocol_probing = true;
        let lan_ip = self.lan_ips.iter().find(|l| l.is_primary).or_else(|| self.lan_ips.first()).map(|l| l.ip.clone());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let pairs = fxcore::net_info::probe_ports_batch(items, lan_ip);
            let map: std::collections::HashMap<String, fxcore::net_info::ProtocolAnalysis> = pairs.into_iter().collect();
            let _ = tx.send(WorkerMsg::PortProtocolsDone(map));
            waker.wake();
        });
    }
}


impl FxClearApp {
    /// 启动常驻上传监测后台线程（只启动一次；暂停时线程只睡眠零 nettop 开销）
    pub fn start_upload_worker(&mut self) {
        if self.upload_worker_started { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.upload_worker_started = true;
        self.upload_running_flag.store(true, Ordering::Relaxed);
        self.upload_paused_flag.store(self.upload_paused, Ordering::Relaxed);
        let running = Arc::clone(&self.upload_running_flag);
        let paused = Arc::clone(&self.upload_paused_flag);
        let reset = Arc::clone(&self.upload_reset_flag);
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut tracker = fxcore::upload_monitor::UploadTracker::new();
            loop {
                if !running.load(Ordering::Relaxed) { break; }
                if paused.load(Ordering::Relaxed) {
                    tracker.reset_baseline_keep_stats();
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    continue;
                }
                if reset.swap(false, Ordering::Relaxed) {
                    tracker.reset_session();
                }
                let snap = fxcore::upload_monitor::sample_live_upload(&mut tracker);
                if tx.send(WorkerMsg::UploadTick(snap)).is_err() { break; }
                waker.wake();
                std::thread::sleep(std::time::Duration::from_millis(1400));
            }
        });
    }

    pub fn toggle_upload_paused(&mut self) {
        self.upload_paused = !self.upload_paused;
        self.upload_paused_flag.store(self.upload_paused, Ordering::Relaxed);
    }

    pub fn request_upload_session_reset(&mut self) {
        self.upload_reset_flag.store(true, Ordering::Relaxed);
    }
}


impl FxClearApp {
    pub fn start_brew_market_load(&mut self) {
        if self.brew.market_loading { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.brew.market_loading = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let items = fxcore::brew_market::load_curated_packages();
            let _ = tx.send(WorkerMsg::BrewMarketLoaded(items));
            waker.wake();
        });
    }

    pub fn start_brew_search(&mut self, query: &str) {
        let q = query.trim().to_string();
        if q.is_empty() || self.brew.search_loading { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.brew.search_loading = true;
        self.brew.tab_idx = 3;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = fxcore::brew_market::search_brew_market(&q);
            let _ = tx.send(WorkerMsg::BrewSearchFinished { query: q, result });
            waker.wake();
        });
    }

    pub fn refresh_brew_installed_badges(&mut self) {
        if self.brew.dry_run { return; }
        let (f_inst, c_inst) = fxcore::brew_market::installed_brew_sets();
        let update = |it: &mut fxcore::brew_market::BrewItem| {
            it.is_installed = match it.kind {
                fxcore::brew_market::BrewKind::Formula => f_inst.contains(&it.token),
                fxcore::brew_market::BrewKind::Cask => c_inst.contains(&it.token),
            };
        };
        for it in &mut self.brew.market_items { update(it); }
        for it in &mut self.brew.search_results { update(it); }
    }

    /// 执行 brew 安装或卸载（后台流式输出 + 可取消杀净进程组；brew_dry_run 仅供无头 UI 测试记录意图）
    pub fn start_brew_action(&mut self, action: &str, kind: fxcore::brew_market::BrewKind, token: &str, title: &str) {
        if self.brew.action_running { return; }
        if !fxcore::brew_market::validate_brew_token(token) {
            self.toasts.push((format!("包名不合法：{}", token), 2));
            return;
        }
        if self.brew.dry_run {
            self.brew.dry_run_actions.push((action.to_string(), kind, token.to_string()));
            self.toasts.push((format!("（测试模式）已记录 {} {}", action, token), 0));
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.brew.action_running = true;
        self.brew.action_label = format!("{} {}（{}）", if action == "install" { "正在安装" } else { "正在卸载" }, title, token);
        self.brew.action_logs.clear();
        self.brew.log_expanded = true;
        self.brew.cancel_flag.store(false, Ordering::Relaxed);
        let cancel = Arc::clone(&self.brew.cancel_flag);
        let tx = self.tx.clone();
        let action_s = action.to_string();
        let tok_s = token.to_string();
        std::thread::spawn(move || {
            let tx_l = tx.clone();
            let w_l = waker.clone();
            let res = fxcore::brew_market::run_brew_action_stream(&action_s, kind, &tok_s, cancel, move |line| {
                let _ = tx_l.send(WorkerMsg::BrewActionLog(line));
                w_l.wake();
            });
            match res {
                Ok(msg) => { let _ = tx.send(WorkerMsg::BrewActionDone { summary: msg, is_err: false }); }
                Err(msg) => { let _ = tx.send(WorkerMsg::BrewActionDone { summary: msg, is_err: true }); }
            }
            waker.wake();
        });
    }

    pub fn cancel_brew_action(&mut self) {
        self.brew.cancel_flag.store(true, Ordering::Relaxed);
    }
}


impl FxClearApp {
    pub fn start_zombie_scan(&mut self) {
        if self.zombie_loading { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.zombie_loading = true;
        self.zombie_stage = "正在扫描项目目录（同时检测正在占用的进程）…".into();
        self.zombie_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::clone(&self.zombie_cancel);
        let tx = self.tx.clone();

        // 解析自定义扫描根或默认项目根
        let custom_roots: Vec<std::path::PathBuf> = self.zombie_roots_input.split(|c: char| c == ',' || c == '\n' || c == ';')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .collect();
        let roots = if custom_roots.is_empty() {
            fxcore::zombie_projects::default_project_roots()
        } else {
            custom_roots
        };
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let w_p = waker.clone();
            let res = fxcore::zombie_projects::scan_zombie_builds(&roots, 30, 5, &cancel, move |s| {
                let _ = tx_p.send(WorkerMsg::ZombieScanStage(s.to_string()));
                w_p.wake();
            });
            let _ = tx.send(WorkerMsg::ZombieScanDone(res));
            waker.wake();
        });
    }

    pub fn start_dup_scan(&mut self) {
        if self.dedup.loading { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.dedup.loading = true;
        self.dedup.stage = "正在准备重复文件扫描…".into();
        self.dedup.cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::clone(&self.dedup.cancel);
        let tx = self.tx.clone();

        let custom_dirs: Vec<std::path::PathBuf> = self.dedup.dirs_input.split(|c: char| c == ',' || c == '\n' || c == ';')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .collect();
        let roots = if custom_dirs.is_empty() {
            fxcore::dedup_cleaner::default_scan_dirs()
        } else {
            custom_dirs
        };
        let min_size: u64 = match self.dedup.min_size_idx {
            1 => 10 * 1024 * 1024,
            2 => 50 * 1024 * 1024,
            3 => 100 * 1024,
            _ => 1024 * 1024,
        };
        let policy = fxcore::dedup_cleaner::KeepPolicy::from_index(self.dedup.keep_idx);
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let w_p = waker.clone();
            let groups = fxcore::dedup_cleaner::scan_duplicates(&roots, min_size, policy, cancel, move |s| {
                let _ = tx_p.send(WorkerMsg::DupScanStage(s.to_string()));
                w_p.wake();
            });
            let _ = tx.send(WorkerMsg::DupScanDone(groups));
            waker.wake();
        });
    }

    /// 后台释放超过 days 天的保险箱批次（手动触发需先弹确认，days==0 需显式 allow_all）
    pub fn run_purge_vault_older_than(&mut self, days: u32, batch_ids: Vec<String>, is_auto: bool) {
        if self.vault_task_running { return; }
        let Some(waker) = self.waker.clone() else { return };
        self.vault_task_running = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut rep = fxcore::models::RemovalReport { requested_count: batch_ids.len(), ..Default::default() };
            for bid in &batch_ids {
                let r = fxcore::vault::purge_vault_batch(bid);
                rep.deleted_count += r.deleted_count;
                rep.failed_count += r.failed_count;
                rep.freed_bytes = rep.freed_bytes.saturating_add(r.freed_bytes);
                rep.failures.extend(r.failures);
            }
            if is_auto {
                let _ = tx.send(WorkerMsg::VaultAutoPurged(rep));
            } else {
                let msg = if rep.freed_bytes > 0 {
                    format!("保险箱自清完成：已彻底释放 {}（清理 {} 个超期批次）", fxcore::models::format_bytes(rep.freed_bytes), rep.deleted_count)
                } else {
                    "保险箱自清：未删除文件（可能已被清理）".into()
                };
                let _ = tx.send(WorkerMsg::VaultTaskDone {
                    label: format!("保险箱自清释放超期批次（{} 天前）", days),
                    mode: fxcore::models::RemovalMode::Permanent,
                    toast_msg: msg,
                    report: rep,
                });
            }
            waker.wake();
        });
    }

    /// 应用启动后至多尝试执行一次「保险箱自动过期清理」（仅当用户在偏好里主动设置了 >0 天且确有超期批次时才执行）
    pub fn maybe_run_auto_purge_vault(&mut self) {
        if self.vault_auto_purge_checked { return; }
        self.vault_auto_purge_checked = true;
        let days = self.config.vault_auto_purge_days;
        if days == 0 { return; }
        let now = fxcore::fsutil::now_timestamp();
        let expired: Vec<String> = fxcore::vault::filter_expired_batches(&self.vault_batches, now, days)
            .into_iter().map(|b| b.id).collect();
        if expired.is_empty() { return; }
        self.run_purge_vault_older_than(days, expired, true);
    }
}


impl FxClearApp {
    pub fn select_thread_target(&mut self, pid: i32, name: String) {
        if self.threads.target_pid == Some(pid) { return; }
        self.threads.target_pid = Some(pid);
        self.threads.target_name = name;
        self.threads.live_gen = self.threads.live_gen.wrapping_add(1);
        self.threads.stacks_gen = self.threads.stacks_gen.wrapping_add(1);
        self.threads.diag_gen = self.threads.diag_gen.wrapping_add(1);
        self.threads.diag_loading = false;
        self.threads.stacks_loading = false;
        self.threads.live_list.clear();
        self.threads.stacks.clear();
        self.threads.stacks_at = None;
        self.threads.diag = None;
        self.threads.selected_tid = None;
        self.threads.live_err.clear();
        self.threads.last_live_at = None;
    }

    pub fn start_thread_live_refresh(&mut self) {
        if self.threads.live_loading { return; }
        let Some(pid) = self.threads.target_pid else { return };
        let Some(waker) = self.waker.clone() else { return };
        self.threads.live_loading = true;
        self.threads.last_live_at = Some(std::time::Instant::now());
        self.threads.live_gen = self.threads.live_gen.wrapping_add(1);
        let job_gen = self.threads.live_gen;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            // proc_pidinfo 微秒级调用（N 个线程 N 次 syscall），<2ms 即完成
            let list = fxcore::thread_analyzer::fetch_threads_proc_info(pid, None);
            let _ = tx.send(WorkerMsg::ThreadsLiveLoaded { job_gen, pid, list });
            waker.wake();
        });
    }

    /// 抓一次调用栈快照（不做多轮停滞比对），更新所有线程的栈供点击查看
    pub fn start_thread_stack_snapshot(&mut self) {
        if self.threads.stacks_loading || self.threads.diag_loading { return; }
        let Some(pid) = self.threads.target_pid else { return };
        let Some(waker) = self.waker.clone() else { return };
        self.threads.stacks_loading = true;
        self.threads.stacks_gen = self.threads.stacks_gen.wrapping_add(1);
        let job_gen = self.threads.stacks_gen;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = fxcore::thread_analyzer::capture_sample(pid, 15).map(|cap| cap.threads);
            let _ = tx.send(WorkerMsg::ThreadStacksLoaded { job_gen, pid, result });
            waker.wake();
        });
    }

    pub fn start_thread_deadlock_scan(&mut self, window_ms: u64) {
        if self.threads.diag_loading { return; }
        let Some(pid) = self.threads.target_pid else { return };
        let Some(waker) = self.waker.clone() else { return };
        self.threads.diag_loading = true;
        self.threads.diag_stage = "准备开始死锁侦探扫描…".into();
        self.threads.diag_gen = self.threads.diag_gen.wrapping_add(1);
        let job_gen = self.threads.diag_gen;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let tx_s = tx.clone();
            let w_s = waker.clone();
            let result = fxcore::thread_analyzer::run_deadlock_scan(pid, window_ms, move |s| {
                let _ = tx_s.send(WorkerMsg::ThreadDiagStage { job_gen, stage: s.to_string() });
                w_s.wake();
            });
            let _ = tx.send(WorkerMsg::ThreadDiagDone { job_gen, result });
            waker.wake();
        });
    }
}
