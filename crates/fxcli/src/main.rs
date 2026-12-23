use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fxcore::app_inventory::{custom_app_target, list_installed_apps};
use fxcore::dev_cleaner::{dev_item_to_planned, list_dev_items};
use fxcore::fsutil;
use fxcore::history::{append_history, load_history, make_record};
use fxcore::leftover_scanner::scan_leftovers;
use fxcore::models::{AppSource, AppTarget, DevGroup, LeftoverItem, RemovalMode, ScanOptions};
use fxcore::orphan_scanner::scan_orphans;
use fxcore::removal::{execute_removal, planned_from_leftover, planned_from_orphan};
use fxcore::safety::lexical_standardize;

mod render;

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let msg = info.to_string();
        if msg.contains("Broken pipe") {
            std::process::exit(0);
        }
        eprintln!("程序错误: {info}");
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&args);
    std::process::exit(code);
}

fn run(args: &[String]) -> i32 {
    if args.is_empty() {
        render::print_help();
        return 0;
    }
    match args[0].as_str() {
        "version" | "--version" | "-V" => {
            println!("fxclear (澄净) v{}", env!("CARGO_PKG_VERSION"));
            0
        }
        "help" | "--help" | "-h" => {
            render::print_help();
            0
        }
        "list" => cmd_list(&args[1..]),
        "scan" => cmd_scan(&args[1..]),
        "uninstall" => cmd_uninstall(&args[1..]),
        "dev" => cmd_dev(&args[1..]),
        "orphans" => cmd_orphans(&args[1..]),
        "history" => cmd_history(&args[1..]),
        "outdated" => cmd_outdated(&args[1..]),
        "docker" => cmd_docker(&args[1..]),
        "ps" => cmd_ps(&args[1..]),
        "port" | "ports" => cmd_port(&args[1..]),
        "vault" => cmd_vault(&args[1..]),
        "agent-cache" | "agents" => cmd_agent_cache(&args[1..]),
        "social-cache" | "social" => cmd_social_cache(&args[1..]),
        "contexts" => cmd_contexts(&args[1..]),
        "dequarantine" => cmd_dequarantine(&args[1..]),
        "delta-pack" => cmd_delta_pack(&args[1..]),
        "apply-delta" => cmd_apply_delta(&args[1..]),
        "git-blobs" | "git" => cmd_git_blobs(&args[1..]),
        other => {
            eprintln!("未知子命令：{other}\n");
            render::print_help();
            1
        }
    }
}

fn has_flag(args: &[String], f: &str) -> bool {
    args.iter().any(|a| a == f)
}

fn opt_val(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn first_positional(args: &[String], flags_with_val: &[&str]) -> Option<String> {
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if flags_with_val.contains(&a.as_str()) {
            skip = true;
            continue;
        }
        if !a.starts_with('-') {
            return Some(a.clone());
        }
    }
    None
}

fn cmd_list(args: &[String]) -> i32 {
    let system = has_flag(args, "--system");
    let sizes = has_flag(args, "--sizes") || has_flag(args, "--json");
    let mut apps = list_installed_apps(system);
    if sizes {
        let cancel = AtomicBool::new(false);
        for a in &mut apps {
            if fxcore::models::path_exists(&a.path) {
                a.size_bytes = fsutil::total_size(&a.path, &cancel);
                a.size_known = true;
            }
        }
    }
    if has_flag(args, "--json") {
        println!("{}", serde_json::to_string_pretty(&apps).unwrap_or_default());
    } else {
        render::print_apps(&apps);
    }
    0
}

fn resolve_target(query: &str) -> Result<AppTarget, (String, i32)> {
    let apps = list_installed_apps(false);
    let looks_path = query.starts_with('/') || query.starts_with("~/") || query.starts_with("./") || query.starts_with("../");
    if looks_path {
        let std = lexical_standardize(query).to_string_lossy().into_owned();
        if !std.ends_with(".app") || !Path::new(&std).is_dir() {
            return Err((format!("路径不存在或不是 .app 应用包：{query}"), 1));
        }
        if let Some(found) = apps.into_iter().find(|a| lexical_standardize(&a.path).to_string_lossy() == std) {
            return Ok(found);
        }
        return custom_app_target(Path::new(&std)).ok_or_else(|| (format!("无法读取应用包信息：{std}"), 1));
    }

    let q = query.to_lowercase();
    let by_bid: Vec<AppTarget> = apps.iter().filter(|a| a.bundle_id.to_lowercase() == q).cloned().collect();
    if by_bid.len() == 1 {
        return Ok(by_bid.into_iter().next().unwrap());
    }
    let by_exact_name: Vec<AppTarget> = apps.iter().filter(|a| a.name.to_lowercase() == q).cloned().collect();
    if by_exact_name.len() == 1 {
        return Ok(by_exact_name.into_iter().next().unwrap());
    }

    let candidates: Vec<AppTarget> = if !by_bid.is_empty() {
        by_bid
    } else if !by_exact_name.is_empty() {
        by_exact_name
    } else {
        apps.into_iter().filter(|a| {
            a.name.to_lowercase().contains(&q)
                || (!a.bundle_id.is_empty() && a.bundle_id.to_lowercase().contains(&q))
                || (a.source == AppSource::HomebrewFormula && a.brew_token.as_deref() == Some(query))
        }).collect()
    };

    if candidates.is_empty() {
        return Err((format!("未找到匹配「{query}」的应用。可用 `fxclear list` 查看全部已安装应用。"), 1));
    }
    if candidates.len() > 1 {
        let lines: Vec<String> = candidates
            .iter()
            .map(|c| format!("  - {}  [{}]  {}", c.name, c.bundle_id, c.path))
            .collect();
        return Err((format!("「{query}」匹配到多个应用，请指定更完整的名称或直接传入 .app 完整路径：\n{}", lines.join("\n")), 2));
    }
    Ok(candidates.into_iter().next().unwrap())
}

fn do_scan(target: &AppTarget, quiet: bool) -> Vec<LeftoverItem> {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut last_stage = String::new();
    let items = scan_leftovers(target, ScanOptions::default(), cancel, |stage, snap, done| {
        if quiet || done {
            return;
        }
        if stage != last_stage {
            last_stage = stage.to_string();
            eprintln!("\r[扫描] {}（已发现 {} 项）        ", render::safe_text(stage), snap.len());
        }
    });
    if !quiet {
        eprintln!();
    }
    items
}

fn cmd_scan(args: &[String]) -> i32 {
    let Some(q) = first_positional(args, &[]) else {
        eprintln!("用法：fxclear scan <应用名|Bundle ID|.app路径> [--json]");
        return 1;
    };
    let target = match resolve_target(&q) {
        Ok(t) => t,
        Err((msg, code)) => {
            eprintln!("{msg}");
            return code;
        }
    };
    eprintln!("目标：{}  ({})\n路径：{}\n", render::safe_text(&target.name), render::safe_text(&target.bundle_id), render::safe_text(&target.path));
    let items = do_scan(&target, false);
    if has_flag(args, "--json") {
        println!("{}", serde_json::to_string_pretty(&items).unwrap_or_default());
    } else {
        render::print_leftovers(&items, true);
        eprintln!("\n这是只读预览（dry-run），未删除任何文件。执行卸载请用：fxclear uninstall {:?}", target.name);
    }
    0
}

fn confirm_or_refuse(yes: bool) -> bool {
    if yes {
        return true;
    }
    if !io::stdin().is_terminal() {
        eprintln!("拒绝执行：当前是非交互环境（stdin 非 TTY），必须显式传入 --yes 才会真正执行 --apply。");
        return false;
    }
    print!("请输入 yes 确认执行（输入其他任意内容或回车取消）: ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    if line.trim() == "yes" {
        true
    } else {
        eprintln!("已取消，未删除任何内容。");
        false
    }
}

fn cmd_uninstall(args: &[String]) -> i32 {
    let Some(q) = first_positional(args, &[]) else {
        eprintln!("用法：fxclear uninstall <应用名|.app路径> [--apply] [--permanent] [--yes] [--keep-user-data]");
        return 1;
    };
    let target = match resolve_target(&q) {
        Ok(t) => t,
        Err((msg, code)) => {
            eprintln!("{msg}");
            return code;
        }
    };
    if target.is_system || target.source == AppSource::SystemApp {
        eprintln!("安全保护：系统应用（{}）受 macOS 保护，拒绝通过本工具卸载。", target.name);
        return 1;
    }
    let apply = has_flag(args, "--apply");
    let mode = if has_flag(args, "--permanent") { RemovalMode::Permanent } else { RemovalMode::Trash };
    let keep_user_data = has_flag(args, "--keep-user-data");

    let items = do_scan(&target, !apply);
    let selected: Vec<LeftoverItem> = items
        .iter()
        .filter(|it| {
            if keep_user_data {
                matches!(it.risk, fxcore::models::RiskLevel::Safe | fxcore::models::RiskLevel::Standard)
            } else {
                it.default_selected
            }
        })
        .cloned()
        .collect();

    eprintln!("应用：{} ({})", render::safe_text(&target.name), render::safe_text(&target.path));
    render::print_leftovers(&selected, false);

    if !apply {
        eprintln!("\n未执行任何删除（dry-run）。确认无误后加 --apply 执行；默认移入废纸篓，--permanent 彻底删除。");
        return 0;
    }

    let needs_admin_count = selected.iter().filter(|i| i.needs_admin).count();
    eprintln!("\n即将处理 {} 个默认选中项，模式：{}。其中系统级需授权项 {} 个（弹 1 次 macOS 密码框）。", selected.len(), mode.label(), needs_admin_count);
    if !confirm_or_refuse(has_flag(args, "--yes")) {
        return 1;
    }

    let planned: Vec<_> = selected.iter().map(planned_from_leftover).collect();
    let cancel = Arc::new(AtomicBool::new(false));
    let terminate = if target.path.ends_with(".app") {
        Some((target.bundle_id.clone(), target.path.clone()))
    } else {
        None
    };
    let report = execute_removal(&planned, mode, terminate, cancel, |stage, done, total| {
        eprintln!("\r[执行] ({done}/{total}) {stage}                    ");
    });
    eprintln!("\n{}", report.summary_text());
    for f in report.failures.iter().take(30) {
        eprintln!("  ! {}", render::safe_text(f));
    }
    let rec = make_record(&format!("卸载 {}", target.name), mode, &report);
    if let Err(e) = append_history(&rec) {
        eprintln!("（历史记录写入失败：{e}）");
    }
    if report.failed_count == 0 { 0 } else { 3 }
}

fn cmd_dev(args: &[String]) -> i32 {
    let filter = opt_val(args, "--filter");
    let include_all = has_flag(args, "--include-rebuildable");
    let mut items = list_dev_items();
    eprintln!("正在统计开发数据体积…");
    let cancel = AtomicBool::new(false);
    for it in &mut items {
        let mut sum = 0u64;
        for p in &it.paths {
            sum += fsutil::total_size(p, &cancel);
        }
        it.size_bytes = sum;
        it.size_known = !it.paths.is_empty();
    }
    if let Some(f) = &filter {
        let fl = f.to_lowercase();
        items.retain(|it| {
            it.title.to_lowercase().contains(&fl)
                || it.detail.to_lowercase().contains(&fl)
                || DevGroup::title(it.group).to_lowercase().contains(&fl)
                || it.group.title().to_lowercase().contains(&fl)
        });
    }
    render::print_dev_items(&items);

    let selected: Vec<_> = items
        .iter()
        .filter(|it| it.enabled && (if include_all { true } else { it.default_selected }))
        .collect();
    let apply = has_flag(args, "--apply");
    if !apply {
        eprintln!("\n只读预览（未清理任何内容）。推荐清理项 {} 个；加 --apply 执行清理。", selected.len());
        return 0;
    }
    if selected.is_empty() {
        eprintln!("没有可执行的已选项。");
        return 0;
    }
    eprintln!("将执行 {} 个开发清理项（模式：{}；官方命令项立即生效）。", selected.len(), if has_flag(args, "--permanent") { RemovalMode::Permanent.label() } else { RemovalMode::Trash.label() });
    if !confirm_or_refuse(has_flag(args, "--yes")) {
        return 1;
    }
    let mode = if has_flag(args, "--permanent") { RemovalMode::Permanent } else { RemovalMode::Trash };
    let mut planned = Vec::new();
    for s in &selected {
        planned.extend(dev_item_to_planned(s));
    }
    let report = execute_removal(&planned, mode, None, Arc::new(AtomicBool::new(false)), |stage, done, total| {
        eprintln!("\r[清理] ({done}/{total}) {stage}                    ");
    });
    eprintln!("\n{}", report.summary_text());
    for f in report.failures.iter().take(30) {
        eprintln!("  ! {}", render::safe_text(f));
    }
    let _ = append_history(&make_record("开发数据清理", mode, &report));
    if report.failed_count == 0 { 0 } else { 3 }
}

fn cmd_orphans(args: &[String]) -> i32 {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut items = scan_orphans(Arc::clone(&cancel), |stage, n| {
        eprintln!("\r[扫描] {}（{} 项）          ", render::safe_text(stage), n);
    });
    eprintln!("\n正在统计体积…");
    for it in items.iter_mut().take(400) {
        it.size_bytes = fsutil::total_size(&it.path, &cancel);
        it.size_known = true;
    }
    items.sort_by(|a, b| b.confidence.partial_cmp(&a.confidence).unwrap_or(std::cmp::Ordering::Equal));
    render::print_orphans(&items.iter().take(200).cloned().collect::<Vec<_>>());

    let apply = has_flag(args, "--apply");
    if !apply {
        let v0 = items.iter().filter(|i| i.verdict == 0).count();
        eprintln!("\n只读预览（共 {} 项，其中铁证推荐删 {} 项）。确认清理铁证推荐项：fxclear orphans --apply --yes", items.len(), v0);
        return 0;
    }
    let selected: Vec<_> = if let Some(mc_str) = opt_val(args, "--min-confidence") {
        match mc_str.parse::<f64>() {
            Ok(mc) if (0.0..=1.0).contains(&mc) => items.iter().filter(|it| it.verdict <= 1 && it.confidence >= mc).collect(),
            _ => {
                eprintln!("--min-confidence 必须是 0.0 ~ 1.0 之间的数字");
                return 1;
            }
        }
    } else {
        items.iter().filter(|it| it.verdict == 0).collect()
    };
    if selected.is_empty() {
        eprintln!("没有符合条件的推荐清理项。");
        return 0;
    }
    eprintln!("将清理 {} 项已选中的无主残留（默认移到废纸篓）", selected.len());
    if !confirm_or_refuse(has_flag(args, "--yes")) {
        return 1;
    }
    let mode = if has_flag(args, "--permanent") { RemovalMode::Permanent } else { RemovalMode::Trash };
    let planned: Vec<_> = selected.iter().map(|o| planned_from_orphan(o)).collect();
    let report = execute_removal(&planned, mode, None, cancel, |_, _, _| {});
    eprintln!("{}", report.summary_text());
    let _ = append_history(&make_record("孤儿残留清理", mode, &report));
    if report.failed_count == 0 { 0 } else { 3 }
}


fn cmd_outdated(args: &[String]) -> i32 {
    let all = has_flag(args, "--all");
    let list = fxcore::updater::check_updates(all, |stage| eprintln!("[更新] {stage}"));
    let brew_n = list.iter().filter(|c| c.upgradable_via_brew()).count();
    for c in &list {
        if !all && !c.upgradable_via_brew() {
            continue;
        }
        println!("{:<36} {:<13} {:<16} -> {}", render::safe_text(&c.name), c.kind.label(), render::safe_text(&c.current_version), render::safe_text(&c.latest_version));
    }
    println!("\nBrew 可一键升级共 {} 项。升级请用 GUI「应用更新」页或在终端执行 brew upgrade。", brew_n);
    0
}

fn cmd_docker(args: &[String]) -> i32 {
    let ctx_name = opt_val(args, "--context");
    let ctx_arg = ctx_name.as_deref();
    let st = fxcore::docker_mgr::docker_status_for(ctx_arg);
    println!("Docker 状态: available={} context={} 本机socket={} 引擎运行={}", st.available, st.context_name, st.local_socket, st.engine_running);
    println!("{}", st.note);
    if !st.df_summary.is_empty() {
        println!("\n{}", st.df_summary);
    }
    if st.local_socket && st.engine_running {
        let images = fxcore::docker_mgr::list_docker_images_for(&st.docker_bin, ctx_arg);
        println!("\n本地镜像（{} 个）：", images.len());
        for im in &images {
            let status = if im.in_use { "容器引用中" } else { "未使用（可清理）" };
            println!("  {:<48} {:<10} {:<14} {}", format!("{}:{}", im.repository, im.tag), im.size_text, status, im.short_id);
        }
        if has_flag(args, "--rmi-unused") {
            let unused: Vec<_> = images.iter().filter(|i| !i.in_use).collect();
            if !unused.is_empty() && confirm_or_refuse(has_flag(args, "--yes")) {
                let mut planned = Vec::new();
                for im in &unused {
                    planned.push(fxcore::models::PlannedItem {
                        label: format!("{}:{}", im.repository, im.tag),
                        action: fxcore::models::RemovalAction::Command(fxcore::docker_mgr::wrap_docker_command_for(ctx_arg, fxcore::docker_mgr::rmi_cmd(&st.docker_bin, &im.id))),
                        size_bytes: im.size_bytes_est,
                    });
                }
                let rep = fxcore::removal::execute_removal(&planned, RemovalMode::Permanent, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
                println!("{}", rep.summary_text());
            }
        }
    }
    0
}

fn cmd_ps(args: &[String]) -> i32 {
    let mut list = fxcore::process_mgr::list_processes();
    let sort_cpu = has_flag(args, "--cpu");
    if sort_cpu {
        list.sort_by(|a, b| b.cpu_percent.partial_cmp(&a.cpu_percent).unwrap_or(std::cmp::Ordering::Equal));
    }
    for p in list.iter().take(60) {
        let tag = if p.protected { "保护" } else { "应用" };
        println!("{:>7}  {:>6.1}%  {:>10}  {:<6}  {}", p.pid, p.cpu_percent, fxcore::models::format_bytes(p.mem_bytes), tag, render::safe_text(&p.name));
    }
    0
}


fn cmd_port(args: &[String]) -> i32 {
    let all = has_flag(args, "--all") || args.iter().any(|a| a == "--all-connections");
    let list = fxcore::port_mgr::list_ports(!all);
    let q = first_positional(args, &[]).map(|s| s.to_lowercase());
    let mut shown = 0;
    for b in &list {
        if let Some(qq) = &q {
            let port_match = b.port.to_string() == *qq;
            let name_match = b.processes.iter().any(|p| p.name.to_lowercase().contains(qq) || p.command.to_lowercase().contains(qq));
            if !port_match && !name_match {
                continue;
            }
        }
        shown += 1;
        let mut procs_desc = Vec::new();
        for p in &b.processes {
            let tag = if p.protected { " [保护]" } else { "" };
            procs_desc.push(format!("{}(PID={}){}", render::safe_text(&p.name), p.pid, tag));
        }
        let lan = if b.exposed_lan { "局域网开放" } else { "仅本机" };
        println!("{:<4} {:<6} {:<8} {:<10} 绑定={:<14} 占用: {}", b.proto, b.port, b.state, lan, render::safe_text(&b.addr), procs_desc.join(", "));
        for p in &b.processes {
            if !p.command.is_empty() && p.command != p.name {
                println!("      └─ {}", render::safe_text(&p.command).chars().take(120).collect::<String>());
            }
        }
    }
    println!("\n共匹配 {} 个端口项。结束某进程可在 GUI「端口查看」页操作，或谨慎执行 kill <PID>。", shown);
    0
}


fn cmd_vault(args: &[String]) -> i32 {
    let batches = fxcore::vault::list_vault_batches();
    println!("当前保险箱内暂存 {} 个批次：", batches.len());
    for b in &batches {
        println!("  [{}] {}  |  {}  |  {} 项 / 约 {}", b.id, b.date_text, b.title, b.exists_count(), fxcore::models::format_bytes(b.total_bytes()));
    }
    if let Some(sub) = args.get(1).map(|s| s.as_str()) {
        if sub == "restore" {
            if let Some(id) = args.get(2) {
                if !confirm_or_refuse(has_flag(args, "--yes")) {
                    return 1;
                }
                let r = fxcore::vault::restore_vault_batch(id);
                println!("{}", r.summary_text());
                for f in &r.failures { println!("  ! {}", render::safe_text(f)); }
            } else {
                eprintln!("用法：fxclear vault restore <批次ID> [--yes]");
                return 1;
            }
        }
    }
    0
}



fn cmd_contexts(args: &[String]) -> i32 {
    let list = fxcore::docker_mgr::list_engine_contexts();
    println!("本机检测到的 Docker 引擎与 Context（{} 个）：", list.len());
    for c in &list {
        let cur = if c.is_current { "*" } else { " " };
        let state = if c.is_stale { "【失效残留：引擎已卸载】" } else if c.socket_exists { "【Socket 就绪】" } else { "【未运行】" };
        println!(" {} {:<14} {:<16} {} {}", cur, c.name, c.engine_kind, state, c.endpoint);
        println!("      {}", c.note);
    }

    let residues = fxcore::engine_residue::scan_orphaned_engine_residues();
    if !residues.is_empty() {
        println!("\n检测到已卸载容器引擎的跨目录残留（{} 项）：", residues.len());
        for r in &residues {
            let loc = if r.leftover.path.is_empty() { "（Docker context 配置）".to_string() } else { r.leftover.path.clone() };
            println!("  [{}] {} — {}", r.engine_name, r.leftover.name, loc);
        }
        println!("\n提示：在「澄净」界面「Docker 清理」或「孤儿残留」页可一键确认清理（默认进保险箱可还原）。");
    }

    if let Some(rm_name) = opt_val(args, "--rm-stale") {
        if !confirm_or_refuse(has_flag(args, "--yes")) { return 1; }
        match fxcore::docker_mgr::remove_docker_context(&rm_name) {
            Ok(m) => println!("\n{}", m),
            Err(e) => { eprintln!("\n{}", e); return 3; }
        }
    }
    0
}


fn cmd_delta_pack(args: &[String]) -> i32 {
    // 生成 .cxdelta 增量升级包（用于发布时针对上一个官方 Release 二进制制作差分包）
    let (Some(old_g), Some(new_g), Some(from), Some(to), Some(out_p)) = (
        opt_val(args, "--old-gui"), opt_val(args, "--new-gui"), opt_val(args, "--from"), opt_val(args, "--to"), opt_val(args, "--out")
    ) else {
        eprintln!("用法：fxclear delta-pack --old-gui <旧主程序> --new-gui <新主程序> [--old-cli <旧CLI> --new-cli <新CLI>] --from <旧版本号> --to <新版本号> --out <输出.cxdelta>");
        return 1;
    };
    let read_file = |p: &str| -> Result<Vec<u8>, String> {
        std::fs::read(p).map_err(|e| format!("读取文件 {} 失败: {e}", p))
    };
    let old_bytes = match read_file(&old_g) { Ok(v) => v, Err(e) => { eprintln!("{}", e); return 2; } };
    let new_bytes = match read_file(&new_g) { Ok(v) => v, Err(e) => { eprintln!("{}", e); return 2; } };
    let old_c = match opt_val(args, "--old-cli") { Some(p) => match read_file(&p) { Ok(v) => Some(v), Err(e) => { eprintln!("{}", e); return 2; } }, None => None };
    let new_c = match opt_val(args, "--new-cli") { Some(p) => match read_file(&p) { Ok(v) => Some(v), Err(e) => { eprintln!("{}", e); return 2; } }, None => None };

    let t0 = std::time::Instant::now();
    let pkg = match fxcore::delta_patch::create_delta_package(
        &old_bytes, &new_bytes,
        old_c.as_deref(), new_c.as_deref(),
        &from, &to,
    ) {
        Ok(p) => p,
        Err(e) => { eprintln!("生成增量包失败: {e}"); return 3; }
    };
    if let Err(e) = std::fs::write(&out_p, &pkg) { eprintln!("写出增量包失败: {}", e); return 2; }
    println!("增量包已生成: {}（耗时 {:.2}s）", out_p, t0.elapsed().as_secs_f64());
    println!("  旧主程序: {:.2} MB -> 新主程序: {:.2} MB", old_bytes.len() as f64/1048576.0, new_bytes.len() as f64/1048576.0);
    println!("  增量包大小: {:.2} KB（占全量主程序的 {:.2}%）", pkg.len() as f64/1024.0, pkg.len() as f64 / old_bytes.len().max(1) as f64 * 100.0);
    println!("  新主程序 SHA-256: {}", fxcore::delta_patch::sha256_hex(&new_bytes));
    0
}

fn cmd_apply_delta(args: &[String]) -> i32 {
    let (Some(pkg_p), Some(gui_t)) = (first_positional(args, &["--target", "--target-cli"]), opt_val(args, "--target")) else {
        eprintln!("用法：fxclear apply-delta <补丁包.cxdelta> --target <目标主程序路径> [--target-cli <目标CLI路径>]");
        return 1;
    };
    let bytes = match std::fs::read(&pkg_p) { Ok(v) => v, Err(e) => { eprintln!("读取增量包失败: {}", e); return 2; } };
    let cli_t = opt_val(args, "--target-cli").map(std::path::PathBuf::from);
    match fxcore::delta_patch::apply_delta_to_files(&bytes, std::path::Path::new(&gui_t), cli_t.as_deref()) {
        Ok(h) => { println!("增量升级成功：{} → {}", h.from_version, h.to_version); 0 }
        Err(e) => { eprintln!("增量升级失败: {e}"); 3 }
    }
}

fn cmd_dequarantine(args: &[String]) -> i32 {
    let Some(path) = first_positional(args, &[]) else {
        eprintln!("用法：fxclear dequarantine <App路径.app> [--yes]");
        eprintln!("用途：为单个下载的未签名软件移除 Gatekeeper 隔离属性（macOS 15+ 已不支持全局「任何来源」，请按软件单独放行）。");
        return 1;
    };
    if !confirm_or_refuse(has_flag(args, "--yes")) { return 1; }
    match fxcore::launch_tweaks::dequarantine_single_app(&path) {
        Ok(m) => { println!("{}", m); 0 }
        Err(e) => { eprintln!("{}", e); 3 }
    }
}


fn cmd_social_cache(args: &[String]) -> i32 {
    let mut items = fxcore::social_cleaner::scan_social_items();
    let cancel = Arc::new(AtomicBool::new(false));
    for it in &mut items {
        let mut sz = fxcore::fsutil::total_size(&it.path, &cancel);
        for s in &it.group_siblings {
            if s != &it.path { sz += fxcore::fsutil::total_size(s, &cancel); }
        }
        it.size_bytes = sz;
        it.size_known = true;
    }
    let mut last_ag = String::new();
    for it in &items {
        if it.app_name != last_ag {
            last_ag = it.app_name.clone();
            println!("\n■ {}", last_ag);
        }
        let sel = if it.default_selected { "[默认勾]" } else if it.tier == fxcore::social_cleaner::SocialTier::ChatTextDatabase { "[受保护]" } else { "[默认不勾]" };
        println!("  {} {:>10}  {} [{}]", sel, fxcore::models::format_bytes(it.size_bytes), it.title, it.tier.label());
        println!("      路径: {}", render::safe_text(&it.path));
        println!("      说明: {}", render::safe_text(&it.detail).chars().take(140).collect::<String>());
    }

    if has_flag(args, "--apply") {
        let only_safe = !has_flag(args, "--include-media-files");
        let chosen: Vec<_> = items.iter().filter(|i| {
            if only_safe { i.tier == fxcore::social_cleaner::SocialTier::PureCache } else { i.default_selected }
        }).cloned().collect();
        if chosen.is_empty() { println!("没有可执行项"); return 0; }
        if !confirm_or_refuse(has_flag(args, "--yes")) { return 1; }
        let planned = fxcore::social_cleaner::plan_non_db_items(&chosen);
        let rep = fxcore::removal::execute_removal(&planned, RemovalMode::Vault, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        println!("\n{}", rep.summary_text());
        let _ = append_history(&make_record("社交纯缓存清理", RemovalMode::Vault, &rep));
    }
    0
}

fn cmd_agent_cache(args: &[String]) -> i32 {
    let days: u32 = opt_val(args, "--days").and_then(|s| s.parse().ok()).unwrap_or(30);
    let mut items = fxcore::agent_cleaner::list_agent_cache_items(days);
    let cancel = AtomicBool::new(false);
    let mut sum_by_id = std::collections::HashMap::new();
    for it in &items {
        let mut s = 0u64;
        for p in &it.paths {
            s += fxcore::fsutil::total_size(p, &cancel);
        }
        sum_by_id.insert(it.id.clone(), s);
    }
    for it in &mut items {
        it.size_bytes = sum_by_id.get(&it.id).copied().unwrap_or(0);
        it.size_known = true;
    }
    let mut last_ag = String::new();
    for it in &items {
        if it.agent_name != last_ag {
            last_ag = it.agent_name.clone();
            println!("\n■ {}", last_ag);
        }
        let sel = if it.default_selected { "[默认勾]" } else { "[默认不勾]" };
        println!("  {} {:>10}  {}（{}）— {} 个路径", sel, fxcore::models::format_bytes(it.size_bytes), it.title, it.kind.label(), it.paths.len());
        println!("      {}", render::safe_text(&it.detail).chars().take(120).collect::<String>());
    }
    println!("\n默认仅预览（不删任何东西）。执行纯缓存/日志清理：fxclear agent-cache --apply --yes");
    if has_flag(args, "--apply") {
        if !confirm_or_refuse(has_flag(args, "--yes")) { return 1; }
        let mut planned = Vec::new();
        for it in items.iter().filter(|i| i.default_selected && !i.paths.is_empty()) {
            planned.extend(fxcore::agent_cleaner::agent_item_to_planned(it));
        }
        let mode = RemovalMode::Vault;
        let rep = fxcore::removal::execute_removal(&planned, mode, None, Arc::new(AtomicBool::new(false)), |_, _, _| {});
        println!("\n{}", rep.summary_text());
        let _ = append_history(&make_record("AI Agent 缓存清理", mode, &rep));
    }
    0
}

fn cmd_git_blobs(args: &[String]) -> i32 {
    let Some(path) = first_positional(args, &[]) else {
        eprintln!("用法：fxclear git-blobs <仓库路径> [--min-mb 10] [--rewrite] [--shas sha1,sha2]");
        return 1;
    };
    let min_mb: u64 = opt_val(args, "--min-mb").and_then(|s| s.parse().ok()).unwrap_or(10);
    let cancel = Arc::new(AtomicBool::new(false));
    let (info, blobs) = match fxcore::git_cleaner::scan_large_blobs(&path, min_mb * 1024 * 1024, cancel.clone(), |s| eprintln!("[扫描] {s}")) {
        Ok(v) => v,
        Err(e) => { eprintln!("{e}"); return 1; }
    };
    println!("\n仓库: {}  分支: {}  提交数: {}  .git 体积: {}  工作区: {}", info.path, info.branch, info.commit_count, fxcore::models::format_bytes(info.dot_git_bytes), if info.is_dirty { "有未提交改动" } else { "干净" });
    for b in &blobs {
        println!("  {:>10}  {}  [{}]  sha={}  最后引用={}", fxcore::models::format_bytes(b.size_bytes), render::safe_text(&b.primary_path), if b.in_head { "当前HEAD仍引用" } else { "仅历史残留" }, &b.sha[..10], b.last_touch_date);
    }
    println!("\n共找到 {} 个大 blob（仅只读扫描）。", blobs.len());
    if has_flag(args, "--rewrite") {
        let shas: Vec<String> = match opt_val(args, "--shas") {
            Some(s) => s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
            None => blobs.iter().map(|b| b.sha.clone()).collect(),
        };
        if !confirm_or_refuse(has_flag(args, "--yes")) { return 1; }
        match fxcore::git_cleaner::execute_history_rewrite(&info.path, &shas, !has_flag(args, "no-stash"), cancel, |s| eprintln!("[改写] {s}")) {
            Ok(r) => {
                println!("\n{}", r.summary_message);
                if let Some(bid) = r.backup_id {
                    println!("批次 ID: {}（如需回滚：fxclear git-blobs {} --rollback {} --yes；如需最终 GC：--gc {} --yes）", bid, info.path, bid, bid);
                }
            }
            Err(e) => { eprintln!("\n执行失败: {e}"); return 3; }
        }
    }
    if let Some(bid) = opt_val(args, "--rollback") {
        if !confirm_or_refuse(has_flag(args, "--yes")) { return 1; }
        match fxcore::git_cleaner::rollback_git_backup(&bid) {
            Ok(r) => println!("{}", r.summary_message),
            Err(e) => { eprintln!("回滚失败: {e}"); return 3; }
        }
    }
    if let Some(bid) = opt_val(args, "--gc") {
        if !confirm_or_refuse(has_flag(args, "--yes")) { return 1; }
        match fxcore::git_cleaner::finalize_git_gc(&bid) {
            Ok((old_s, new_s)) => println!("GC 完成：.git 从 {} 缩小到 {}，释放 {}", fxcore::models::format_bytes(old_s), fxcore::models::format_bytes(new_s), fxcore::models::format_bytes(old_s.saturating_sub(new_s))),
            Err(e) => { eprintln!("GC 失败: {e}"); return 3; }
        }
    }
    0
}

fn cmd_history(args: &[String]) -> i32 {
    let items = load_history();
    if has_flag(args, "--json") {
        println!("{}", serde_json::to_string_pretty(&items).unwrap_or_default());
    } else {
        render::print_history(&items);
    }
    0
}

