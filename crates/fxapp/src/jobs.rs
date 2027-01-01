use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use fxcore::config::save_config;

use fxcore::process_mgr::list_processes;
use fxcore::updater::{check_updates, run_streaming_command};

use crate::state::FxClearApp;
use crate::worker::WorkerMsg;
use crate::state::{ClusterPending, NetFixPending};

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
            let items_with_eng = fxcore::orphan_scanner::scan_all_orphan_items(Arc::clone(&cancel), move |stage, count| {
                let _ = tx_p.send(WorkerMsg::OrphanProgress { job_gen, stage: stage.to_string(), count });
                w_p.wake();
            });
            if cancel.load(Ordering::Relaxed) {
                return;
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

    /// 启动「扫描清理」聚合扫描：按启用类别依次在后台线程扫描，每完成一类立即流式推送上屏。
    pub fn start_scan_hub(&mut self) {
        let Some(waker) = self.waker.clone() else { return };
        if self.exec_running { return; }
        self.scan_hub.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_hub.cancel = Arc::clone(&cancel);
        self.scan_hub.job_gen += 1;
        let job_gen = self.scan_hub.job_gen;
        self.scan_hub.started = true;
        self.scan_hub.scanning = true;
        self.scan_hub.done_cats.clear();
        self.scan_hub.entries.clear();
        self.scan_hub.checked.clear();
        self.scan_hub.pending_clean_ids.clear();
        self.scan_hub.show_all = false;
        self.scan_hub.expanded.clear();

        let cats: Vec<fxcore::scan_hub::ScanCategory> = fxcore::scan_hub::ScanCategory::all()
            .into_iter()
            .filter(|c| self.scan_hub.enabled[c.index()])
            .collect();
        self.scan_hub.stage = if cats.is_empty() { "请至少勾选一个扫描范围".into() } else { "正在准备扫描…".into() };
        if cats.is_empty() {
            self.scan_hub.scanning = false;
            return;
        }

        let tx = self.tx.clone();
        let opts = fxcore::scan_hub::ScanHubOptions {
            agent_retention_days: self.agent_retention_days.max(1),
            ..Default::default()
        };
        std::thread::spawn(move || {
            let total_cats = cats.len();
            for (idx, cat) in cats.into_iter().enumerate() {
                if cancel.load(Ordering::Relaxed) { break; }
                let prefix = format!("({}/{}) {}", idx + 1, total_cats, cat.title());
                let tx_p = tx.clone();
                let w_p = waker.clone();
                let entries = fxcore::scan_hub::scan_one_category(cat, &opts, &cancel, &move |sub: &str| {
                    let _ = tx_p.send(WorkerMsg::ScanHubProgress { job_gen, cat, stage: format!("{prefix}：{sub}") });
                    w_p.wake();
                });
                if cancel.load(Ordering::Relaxed) { break; }
                let _ = tx.send(WorkerMsg::ScanHubCategoryDone { job_gen, category: cat, entries });
                waker.wake();
            }
            let _ = tx.send(WorkerMsg::ScanHubFinished { job_gen });
            waker.wake();
        });
    }

    pub fn cancel_scan_hub(&mut self) {
        self.scan_hub.cancel.store(true, Ordering::Relaxed);
        self.scan_hub.stage = "正在停止扫描…".into();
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
            let pids: Vec<i32> = list.iter().map(|p| p.pid).collect();
            let fps = fxcore::mem_mgr::sample_footprints(&pids);
            let _ = tx.send(WorkerMsg::ProcsLoaded(list));
            let _ = tx.send(WorkerMsg::ProcFootprintsLoaded(fps));
            waker.wake();
        });
    }

    pub fn exec_signal_process(&mut self, pid: i32, force: bool) {
        // 消融实验对照：显式关闭 signal_guard 时退回旧的同步盲发逻辑（不检查互斥、不核验死活、不写账本）
        if !fxcore::models::ablation_factor_enabled("signal_guard") {
            match fxcore::process_mgr::signal_process(pid, force) {
                Ok(m) => self.toasts.push((m, 0)),
                Err(e) => self.toasts.push((e, 2)),
            }
            self.start_proc_refresh();
            return;
        }
        // 统一互斥：主清理/卸载任务进行中禁止裸发信号，避免边卸载边杀错或互相踩踏
        if self.exec_running {
            self.toasts.push(("当前有清理或卸载任务正在进行，请完成后再结束进程".into(), 2));
            return;
        }
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let (ok, mut msg) = match fxcore::process_mgr::signal_process(pid, force) {
                Ok(m) => (true, m),
                Err(e) => (false, e),
            };
            let start = std::time::Instant::now();
            let mut exited = false;
            while start.elapsed() < std::time::Duration::from_millis(2000) {
                if !fxcore::process_mgr::process_is_running(pid) {
                    exited = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if ok && !exited {
                msg = format!("已发送信号，但等待 2 秒后进程仍在运行（可能正在等待保存确认或忽略信号）");
            }
            let _ = tx.send(WorkerMsg::ProcessSignalDone { pid, ok, exited, msg });
            if let Some(w) = waker {
                w.wake();
            }
        });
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
            let res = fxcore::self_update::run_self_upgrade(&rel, &cancel, log_cb);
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


impl FxClearApp {
    /// 内存压力轻量采样（后台 1 个 vm_stat 子进程 + sysctl，不覆盖测试进程列表）。
    pub fn start_mem_pressure_refresh(&mut self) {
        if self.mem_pressure_loading {
            return;
        }
        self.mem_pressure_loading = true;
        self.mem_pressure_last = Some(std::time::Instant::now());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let info = fxcore::mem_mgr::sample_memory_pressure();
            let _ = tx.send(WorkerMsg::MemPressureLoaded(info));
            if let Some(w) = waker { w.wake(); }
        });
    }

    pub fn exec_cluster_pending(&mut self, pending: ClusterPending) {
        if self.exec_running || self.mem_action_running {
            self.toasts.push(("当前已有任务正在运行，请稍后再操作应用进程".into(), 2));
            return;
        }
        let is_restart = matches!(pending, ClusterPending::Restart { .. });
        let name = match &pending {
            ClusterPending::Quit { name, .. } => name.clone(),
            ClusterPending::Restart { name, .. } => name.clone(),
        };
        self.mem_action_running = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let (ok, msg) = match pending {
                ClusterPending::Quit { pids, force, .. } => {
                    let deadline = if force { 3000 } else { 5000 };
                    let out = fxcore::mem_mgr::quit_pids_verified(&pids, force, deadline);
                    (out.remaining_pids.is_empty(), format!("{name}：{}", out.message))
                }
                ClusterPending::Restart { app_path, .. } => {
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    match fxcore::mem_mgr::graceful_restart_app(&app_path, &cancel) {
                        Ok(m) => (true, format!("{name}：{m}")),
                        Err(e) => (false, format!("{name}：{e}")),
                    }
                }
            };
            let _ = tx.send(WorkerMsg::MemClusterActionDone { ok, msg, is_restart });
            if let Some(w) = waker { w.wake(); }
        });
    }

    pub fn start_network_diag(&mut self) {
        if self.net_diag_loading || self.net_fix_running {
            return;
        }
        self.net_diag_gen = self.net_diag_gen.wrapping_add(1);
        let job_gen = self.net_diag_gen;
        self.net_diag_loading = true;
        let mut listeners = Vec::new();
        for b in &self.port.list {
            for p in &b.processes {
                listeners.push((b.port, p.name.clone(), p.pid));
            }
        }
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let report = fxcore::net_diag::collect_network_report(&cancel, &listeners);
            let _ = tx.send(WorkerMsg::NetDiagDone { job_gen, report });
            if let Some(w) = waker { w.wake(); }
        });
    }

    pub fn exec_net_fix_pending(&mut self, pending: NetFixPending) {
        if self.net_fix_running || self.exec_running {
            self.toasts.push(("当前有任务正在进行，请完成后再修改网络设置".into(), 2));
            return;
        }
        self.net_fix_confirm = None;
        #[cfg(test)]
        {
            let _ = pending;
            // 测试环境绝不弹管理员密码框，只走内存消息验证回执处理
            let _ = self.tx.send(WorkerMsg::NetFixDone { ok: true, msg: "（测试环境模拟网络回执，未修改真实网络）".into() });
            return;
        }
        #[cfg(not(test))]
        {
            self.net_fix_running = true;
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            let report_iface = self.net_diag.as_ref().map(|r| (r.iface.clone(), r.need_service_name.clone())).unwrap_or_default();
            let restore_rec = if matches!(pending, NetFixPending::RestoreLatest) {
                self.net_snapshots.first().cloned()
            } else { None };

            std::thread::spawn(move || {
                let result: Result<String, String> = (|| {
                    if matches!(pending, NetFixPending::RestoreLatest) {
                        let rec = restore_rec.ok_or_else(|| "没有可还原的网络快照".to_string())?;
                        let cmds = fxcore::net_diag::build_restore_commands(&rec);
                        if cmds.is_empty() {
                            return Err("该快照无可还原命令".into());
                        }
                        fxcore::net_diag::execute_network_admin_script(&cmds)?;
                        let _ = fxcore::net_diag::delete_snapshot_record(&fxcore::net_diag::default_snapshot_root(), &rec.id);
                        std::thread::sleep(std::time::Duration::from_millis(1200));
                        Ok(format!("已还原到「{}」之前的网络设置，正在重新体检…", rec.summary))
                    } else {
                        let NetFixPending::Action(action) = pending else { return Err("未知动作".into()) };
                        let (iface, svc) = report_iface;
                        let service = if svc.is_empty() { "Wi-Fi".to_string() } else { svc };
                        let before = fxcore::net_diag::capture_service_snapshot(&service)
                            .ok_or_else(|| format!("无法读取网络服务「{service}」的原设置快照，已中止"))?;
                        let commands = if action == fxcore::net_diag::NetworkActionKind::DhcpRenew {
                            let renew = fxcore::net_diag::build_dhcp_renew_command(&iface)
                                .ok_or_else(|| "当前网卡名称不安全，拒绝执行 DHCP 续租".to_string())?;
                            vec![renew]
                        } else {
                            fxcore::net_diag::build_commands_for_action(action, &before)
                        };
                        if commands.is_empty() {
                            return Err("根据当前设置推导出的变更命令为空，未做改动".into());
                        }
                        let kind = match action {
                            fxcore::net_diag::NetworkActionKind::DisableDeadProxy => "proxy",
                            fxcore::net_diag::NetworkActionKind::SwitchPublicDns => "dns",
                            fxcore::net_diag::NetworkActionKind::DhcpRenew => "dhcp",
                        };
                        let summary = match action {
                            fxcore::net_diag::NetworkActionKind::DisableDeadProxy => "关闭失效系统代理".to_string(),
                            fxcore::net_diag::NetworkActionKind::SwitchPublicDns => "切换公共 DNS".to_string(),
                            fxcore::net_diag::NetworkActionKind::DhcpRenew => "DHCP 续租".to_string(),
                        };
                        let rec = fxcore::net_diag::NetFixSnapshotRecord {
                            id: format!("net-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)),
                            ts: fxcore::fsutil::now_timestamp(), kind: kind.into(), service: service.clone(),
                            iface: iface.clone(), before: before.clone(), summary,
                        };
                        // 执行前先存快照，保证即使改完部分失败也能还原
                        fxcore::net_diag::save_snapshot_record(&fxcore::net_diag::default_snapshot_root(), &rec)?;
                        fxcore::net_diag::execute_network_admin_script(&commands)?;

                        // 执行后核验效果（绝不只看命令退出码）
                        std::thread::sleep(std::time::Duration::from_millis(1500));
                        match action {
                            fxcore::net_diag::NetworkActionKind::DisableDeadProxy => {
                                let st = fxcore::net_info::get_proxy_status();
                                if st.enabled {
                                    Ok("已下发关闭指令，但部分系统代理仍开启（可在系统设置手动检查），快照已留存可还原".into())
                                } else {
                                    Ok("已关闭失效系统代理并实测确认已生效（快照已留存，可一键还原）".into())
                                }
                            }
                            fxcore::net_diag::NetworkActionKind::SwitchPublicDns => {
                                let after = fxcore::net_diag::capture_service_snapshot(&service).map(|s| s.dns_servers).unwrap_or_default();
                                if after.iter().any(|d| d == "223.5.5.5") {
                                    Ok("已切换至公共 DNS 并读回确认生效（原 DNS 快照已留存，可一键还原）".into())
                                } else {
                                    Ok(format!("已执行 DNS 切换，当前读回 DNS 为 {after:?}，快照已留存"))
                                }
                            }
                            fxcore::net_diag::NetworkActionKind::DhcpRenew => {
                                let ips = fxcore::net_diag::local_ipv4_for_iface(&iface);
                                if !ips.is_empty() && !ips.iter().all(|i| i.starts_with("169.254.")) {
                                    Ok(format!("DHCP 续租完成，当前网卡地址：{}", ips.join(", ")))
                                } else {
                                    Ok(format!("DHCP 已重新请求，当前读回地址为 {ips:?}（若仍为 169.254 请检查路由器 DHCP）"))
                                }
                            }
                        }
                    }
                })();
                let (ok, msg) = match result { Ok(m) => (true, m), Err(e) => (false, e) };
                let _ = tx.send(WorkerMsg::NetFixDone { ok, msg });
                if let Some(w) = waker { w.wake(); }
            });
        }
    }
}


impl FxClearApp {
    /// 无密码采集路由器本体分析（后台线程，全程只读）。
    pub fn start_router_info(&mut self) {
        if self.router_info_loading || self.router_action_running {
            return;
        }
        let gw = self.net_diag.as_ref().map(|r| r.gateway.clone()).filter(|s| !s.is_empty())
            .unwrap_or_else(|| "192.168.1.1".to_string());
        self.router_info_loading = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let lan_ip = fxcore::net_diag::local_ipv4_for_iface("en0").into_iter().next().unwrap_or_default();
            let info = fxcore::router_mgr::probe_router_info(&gw, &lan_ip);
            let _ = tx.send(WorkerMsg::RouterInfoLoaded(info));
            if let Some(w) = waker { w.wake(); }
        });
    }

    /// 登录华为光猫（严格只尝试一次、失败绝不重试防 3 次锁定；密码送入线程后立即从 UI 状态清空）。
    pub fn exec_router_login(&mut self) {
        if self.router_session_loading || self.router_action_running {
            return;
        }
        let user = self.router_user.trim().to_string();
        let pass = std::mem::take(&mut self.router_pass); // 立即清空 UI 密码框内存
        if user.is_empty() || pass.is_empty() {
            self.toasts.push(("请输入光猫管理员账号与密码（在光猫背面标签上）".into(), 2));
            return;
        }
        self.router_session_loading = true;
        let gw = self.router_info.as_ref().map(|r| r.gateway.clone()).or_else(|| self.net_diag.as_ref().map(|r| r.gateway.clone())).unwrap_or_else(|| "192.168.1.1".into());
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            match fxcore::router_mgr::HuaweiSession::login(&gw, &user, &pass) {
                Ok(sess) => {
                    let info = sess.collect_session_router_info().ok();
                    let _ = tx.send(WorkerMsg::RouterSessionDone {
                        ok: true, msg: "光猫管理员会话登录成功，已读取真实参数（密码未保存）".into(),
                        session: Some(sess), info,
                    });
                }
                Err(e) => {
                    let _ = tx.send(WorkerMsg::RouterSessionDone { ok: false, msg: e, session: None, info: None });
                }
            }
            if let Some(w) = waker { w.wake(); }
        });
    }

    pub fn clear_router_session(&mut self) {
        self.router_session = None;
        self.router_session_info = None;
        self.router_pass.clear();
        self.toasts.push(("已清除内存中的光猫会话".into(), 0));
    }

    pub fn exec_router_add_mapping(&mut self, ext_port: u16, internal_port: u16, proto: &str) {
        let local_ip = fxcore::net_diag::local_ipv4_for_iface("en0").into_iter().next().unwrap_or_else(|| "192.168.1.50".into());
        if ext_port == 0 || internal_port == 0 {
            self.toasts.push(("端口范围必须是 1~65535".into(), 2));
            return;
        }
        let gw = self.router_info.as_ref().map(|r| r.gateway.clone()).unwrap_or_else(|| "192.168.1.1".into());
        self.router_action_running = true;
        #[cfg(test)]
        {
            let _ = (gw, ext_port, internal_port, proto, local_ip);
            // 测试环境不访问真实路由器，直接测试回执处理
            let _ = self.tx.send(WorkerMsg::RouterActionDone { ok: true, msg: format!("（测试环境模拟映射回执 :{ext_port}）") });
            return;
        }
        #[cfg(not(test))]
        {
            let proto_s = proto.to_string();
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            std::thread::spawn(move || {
                let res = fxcore::router_mgr::upnp_add_port_mapping(&gw, ext_port, &proto_s, &local_ip, internal_port, "fxClear 映射");
                let (ok, msg) = match res { Ok(m) => (true, m), Err(e) => (false, e) };
                let _ = tx.send(WorkerMsg::RouterActionDone { ok, msg });
                if let Some(w) = waker { w.wake(); }
            });
        }
    }

    pub fn exec_router_confirmed_action(&mut self, act: crate::state::RouterPendingAction) {
        if self.router_action_running {
            self.toasts.push(("已有路由器配置正在执行中".into(), 2));
            return;
        }
        self.router_action_running = true;
        let gw = self.router_info.as_ref().map(|r| r.gateway.clone()).or_else(|| self.router_session_info.as_ref().map(|r| r.gateway.clone())).unwrap_or_else(|| "192.168.1.1".into());
        let sess = self.router_session.clone();
        #[cfg(test)]
        {
            let _ = (act, gw, sess);
            let _ = self.tx.send(WorkerMsg::RouterActionDone { ok: true, msg: "（测试环境模拟路由器配置回执）".into() });
            return;
        }
        #[cfg(not(test))]
        {
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            std::thread::spawn(move || {
                let cancel = std::sync::atomic::AtomicBool::new(false);
                let res = match act {
                    crate::state::RouterPendingAction::DeleteMap { port, proto } =>
                        fxcore::router_mgr::upnp_delete_port_mapping(&gw, port, &proto),
                    crate::state::RouterPendingAction::RebootUpnp =>
                        fxcore::router_mgr::upnp_reboot_router(&gw, &cancel),
                    crate::state::RouterPendingAction::RebootHuawei => match sess {
                        Some(s) => s.reboot_huawei_router(&cancel),
                        None => Err("登录会话已失效，请重新登录后再执行".into()),
                    },
                };
                let (ok, msg) = match res { Ok(m) => (true, m), Err(e) => (false, e) };
                let _ = tx.send(WorkerMsg::RouterActionDone { ok, msg });
                if let Some(w) = waker { w.wake(); }
            });
        }
    }
}


impl FxClearApp {
    pub fn start_router_tune(&mut self) {
        if self.router_tune_loading || self.tune_action_running { return; }
        self.router_tune_loading = true;
        let tx = self.tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let rt = fxcore::fsutil::run_process("/sbin/route", &["-n", "get", "default"], 3);
            let iface = fxcore::net_diag::parse_default_route(&rt.stdout).map(|r| r.iface).unwrap_or_else(|| "en0".into());
            let tr = fxcore::router_tune::audit_link_and_router_config(&iface);
            let _ = tx.send(WorkerMsg::RouterTuneLoaded(tr));
            if let Some(w) = waker { w.wake(); }
        });
    }

    pub fn exec_tune_action(&mut self, act: fxcore::router_tune::TuneAction) {
        if self.tune_action_running { return; }
        let Some(tr) = self.router_tune.clone() else { return; };
        self.tune_action_running = true;
        let mt_orig_prev = self.mtu_original.clone();
        #[cfg(test)]
        {
            let next_m = match act {
                fxcore::router_tune::TuneAction::ApplyOptimalMtu => Some((tr.service_name.clone(), tr.current_mtu)),
                fxcore::router_tune::TuneAction::RestoreMtu => None,
                _ => mt_orig_prev,
            };
            let _ = self.tx.send(WorkerMsg::RouterTuneActionDone { ok: true, msg: "（测试模拟调优回执）".into(), tune: Some(tr), mtu_original: next_m });
            let _ = mt_orig_prev;
            return;
        }
        #[cfg(not(test))]
        {
            let tx = self.tx.clone();
            let waker = self.waker.clone();
            let iface = tr.iface.clone();
            std::thread::spawn(move || {
                let svc = tr.service_name.clone();
                let res = match act {
                    fxcore::router_tune::TuneAction::RenegotiateNic =>
                        fxcore::router_tune::action_renegotiate_nic(&svc),
                    fxcore::router_tune::TuneAction::ApplyOptimalMtu =>
                        fxcore::router_tune::action_set_mtu(&svc, tr.path_mtu),
                    fxcore::router_tune::TuneAction::RestoreMtu => match &mt_orig_prev {
                        Some((_, orig_mtu)) => fxcore::router_tune::action_set_mtu(&svc, *orig_mtu),
                        None => Err("没有可还原的 MTU 快照".into()),
                    },
                    _ => Err("该操作无需后台执行".into()),
                };
                let next_m = match act {
                    fxcore::router_tune::TuneAction::ApplyOptimalMtu if res.is_ok() => Some((svc.clone(), tr.current_mtu)),
                    fxcore::router_tune::TuneAction::RestoreMtu if res.is_ok() => None,
                    _ => mt_orig_prev.clone(),
                };
                let fresh = fxcore::router_tune::audit_link_and_router_config(&iface);
                let (ok, msg) = match res { Ok(m) => (true, m), Err(e) => (false, e) };
                let _ = tx.send(WorkerMsg::RouterTuneActionDone { ok, msg, tune: Some(fresh), mtu_original: next_m });
                if let Some(w) = waker { w.wake(); }
            });
        }
    }
}
