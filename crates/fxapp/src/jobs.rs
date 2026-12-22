use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use fxcore::config::save_config;
use fxcore::docker_mgr::{docker_status, list_docker_images};
use fxcore::process_mgr::list_processes;
use fxcore::updater::{brew_upgrade_command, check_updates, run_streaming_command};

use crate::state::FxClearApp;
use crate::worker::WorkerMsg;

impl FxClearApp {
    pub fn save_cfg(&mut self) {
        self.proc_auto = self.config.proc_auto_refresh;
        let _ = save_config(&self.config);
    }

    pub fn start_check_updates(&mut self) {
        if self.updates_checking || self.upgrading {
            return;
        }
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
            .filter(|c| c.upgradable_via_brew() && ids.contains(&c.id))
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
            let Some(brew_exe) = fxcore::fsutil::find_executable("brew") else {
                let _ = tx.send(WorkerMsg::UpgradeLog("未找到 brew，无法执行升级".into()));
                let _ = tx.send(WorkerMsg::UpgradeAllDone { ok: 0, fail: selected.len() });
                waker.wake();
                return;
            };
            let mut ok_cnt = 0usize;
            let mut fail_cnt = 0usize;
            let total = selected.len();
            for (i, c) in selected.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(WorkerMsg::UpgradeLog("用户取消了剩余批量升级任务".into()));
                    break;
                }
                let cmd = c.brew_token.as_deref().map(|tok| brew_upgrade_command(c.kind, &brew_exe, tok)).unwrap_or_default();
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
        std::thread::spawn(move || {
            let status = docker_status();
            let images = if status.local_socket && status.engine_running {
                list_docker_images(&status.docker_bin)
            } else {
                Vec::new()
            };
            let _ = tx.send(WorkerMsg::DockerLoaded { status, images });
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

    pub fn start_port_refresh(&mut self, force: bool) {
        if self.ports_loading {
            return;
        }
        if !force && !self.port_auto {
            // 允许手动调用但保持时间戳更新一致
        }
        let Some(waker) = self.waker.clone() else { return };
        self.ports_loading = true;
        self.ports_started = true;
        self.last_port_refresh = Some(std::time::Instant::now());
        let listen_only = self.port_only_listen;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let list = fxcore::port_mgr::list_ports(listen_only);
            let _ = tx.send(WorkerMsg::PortsLoaded(list));
            waker.wake();
        });
    }

    pub fn start_excavate(&mut self) {
        if self.excavating {
            return;
        }
        let kw = self.excavate_kw.trim().to_string();
        if kw.chars().count() < 2 {
            self.toasts.push(("请输入至少 2 个字的软件名称或关键词（如 Sketch、钉钉、Postman）".into(), 1));
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.excavate_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        let cancel = self.excavate_cancel.clone();
        self.excavating = true;
        self.excavate_stage = format!("开始考古挖掘「{kw}」的遗留痕迹…");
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
        if self.git_scanning || path.trim().is_empty() {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.git_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.git_cancel = Arc::clone(&cancel);
        self.git_scanning = true;
        self.git_error.clear();
        self.git_last_result = None;
        self.git_last_summary.clear();
        self.git_scan_stage = "正在检查 Git 仓库状态…".into();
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
        if let Some(repo) = self.git_repo.clone() {
            let p = repo.path.clone();
            self.git_backups = fxcore::git_cleaner::list_git_backups(Some(&p));
            let min_mb = self.git_min_mb;
            self.start_git_scan(&p, min_mb);
        }
    }

    pub fn start_git_execute_plan(&mut self) {
        if self.git_cleaning {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        let Some(repo) = self.git_repo.clone() else { return };
        let chosen: Vec<fxcore::git_cleaner::GitLargeBlob> = self.git_blobs.iter().filter(|b| self.git_checked.contains(&b.sha)).cloned().collect();
        if chosen.is_empty() {
            return;
        }
        self.git_cleaning = true;
        self.git_clean_stage = "开始执行 Git 大文件清理…".into();
        self.git_clean_cancel.store(false, std::sync::atomic::Ordering::Relaxed);
        let cancel = self.git_clean_cancel.clone();
        let tx = self.tx.clone();

        let mode_idx = self.git_mode_idx;
        let del_disk = self.git_del_disk;
        let add_ig = self.git_add_ignore;

        std::thread::spawn(move || {
            let result = if mode_idx == 1 {
                fxcore::git_cleaner::execute_head_removal(&repo.path, &chosen, del_disk, add_ig, cancel)
            } else {
                let shas: Vec<String> = chosen.iter().map(|b| b.sha.clone()).collect();
                let tx_s = tx.clone();
                let w_s = waker.clone();
                fxcore::git_cleaner::execute_history_rewrite(&repo.path, &shas, cancel, move |stage| {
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
        if self.git_action_running {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.git_action_running = true;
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
        if self.git_action_running {
            return;
        }
        let Some(waker) = self.waker.clone() else { return };
        self.git_action_running = true;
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
