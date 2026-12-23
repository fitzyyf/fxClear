use std::collections::BTreeMap;

use fxcore::models::{
    format_bytes, AppSource, AppTarget, DevGroup, HistoryRecord, LeftoverItem, OrphanItem, RiskLevel,
};

pub fn safe_text(s: &str) -> String {
    s.chars()
        .filter(|c| {
            if *c == '\n' || *c == '\t' {
                return true;
            }
            let u = *c as u32;
            if u < 0x20 || (0x7f..=0x9f).contains(&u) {
                return false;
            }
            if matches!(u, 0x200E | 0x200F | 0xFEFF) || (0x202A..=0x202E).contains(&u) || (0x2066..=0x2069).contains(&u) {
                return false;
            }
            true
        })
        .collect()
}

fn shorten_home(p: &str) -> String {
    let h = std::env::home_dir().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
    if !h.is_empty() {
        if let Some(rest) = p.strip_prefix(&h) {
            return format!("~{rest}");
        }
    }
    p.to_string()
}

pub fn print_help() {
    println!(
        r#"fxClear (fxclear) — macOS 深度卸载与开发包清理命令行（Rust 核心引擎）

用法：
  fxclear list [--system] [--sizes] [--json]
      列出已安装应用（含 Homebrew Cask / Formula），--sizes 计算体积

  fxclear scan <应用名|BundleID|.app路径> [--json]
      只读深度残留扫描预览（默认不删除任何东西）

  fxclear uninstall <应用名|.app路径> [--apply] [--permanent] [--yes] [--keep-user-data]
      卸载应用并清理隐藏配置残留。默认 dry-run 预览！
      --apply         真正执行（非交互终端必须同时加 --yes）
      --permanent     直接彻底删除（默认移入系统废纸篓，可恢复）
      --keep-user-data 只删安全/常规残留，保留个人数据

  fxclear dev [--filter 关键词] [--include-rebuildable] [--apply] [--permanent] [--yes]
      开发包缓存 / SDK / 运行时版本 / IDE 构建产物清理预览与执行

  fxclear orphans [--apply --min-confidence 0.85 --yes] [--permanent]
      扫描已卸载软件留下的无主残留（默认只列铁证/较确定项，--apply 默认只删 verdict=0 的铁证项）

  fxclear outdated [--all]
      通过 brew outdated 检测可升级包（--all 附带 App Store / 自更新渠道）

  fxclear docker [--rmi-unused --yes]
      查看 Docker 引擎状态、system df 与镜像列表；--rmi-unused 需配合 --yes 删除未使用镜像

  fxclear ps [--cpu]
      查看占用最高的进程（默认按内存，--cpu 按 CPU）

  fxclear social-cache [--apply --yes]
      社交软件缓存分级预览（默认只执行纯缓存清理，聊天文字库受保护绝不动）

  fxclear agent-cache [--days 30] [--apply --yes]
      AI Coding Agent 缓存清理预览与执行（默认清理纯缓存/日志，会话历史按天数筛选）

  fxclear git-blobs <目录> [--min-mb 10] [--rewrite --yes] [--rollback ID --yes] [--gc ID --yes]
      Git 历史大文件（blob 对象）扫描、历史重写、一键回滚与 GC 释放空间

  fxclear vault [restore <批次ID> [--yes]]
      查看保险箱暂存批次或将指定批次精确还原到原位置

  fxclear history [--json]
      查看历史清理记录

示例：
  fxclear scan Shottr
  fxclear uninstall "IINA"                # 仅预览
  fxclear uninstall "IINA" --apply        # 移入废纸篓
  fxclear dev --filter npm
"#
    );
}

pub fn print_apps(apps: &[AppTarget]) {
    println!("{:<34} {:<13} {:<14} {:<30} {:>10}  {}", "名称", "来源", "版本", "Bundle ID", "大小", "路径");
    println!("{}", "-".repeat(150));
    for a in apps {
        let mut name = safe_text(&a.name);
        if a.is_running {
            name.push_str("*");
        }
        if name.chars().count() > 32 {
            name = name.chars().take(30).collect::<String>() + "…";
        }
        let size = if a.size_known { format_bytes(a.size_bytes) } else { "-".into() };
        let ver: String = a.version.chars().take(13).collect();
        let bid: String = safe_text(&a.bundle_id).chars().take(29).collect();
        let tag = if a.is_system { "系统应用" } else { a.source.label() };
        println!("{:<34} {:<13} {:<14} {:<30} {:>10}  {}", name, tag, ver, bid, size, safe_text(&a.path));
    }
    println!("\n共 {} 个应用（带 * 表示正在运行）", apps.len());
    let _ = AppSource::UserApp;
}

pub fn print_leftovers(items: &[LeftoverItem], verbose: bool) {
    let mut groups: BTreeMap<u32, (&'static str, Vec<&LeftoverItem>)> = BTreeMap::new();
    for it in items {
        let e = groups.entry(it.category.order()).or_insert_with(|| (it.category.title(), Vec::new()));
        e.1.push(it);
    }
    let mut total_sel_bytes = 0u64;
    let mut sel_count = 0usize;
    for (_, (title, list)) in groups {
        println!("\n【{}】（{} 项）", title, list.len());
        for it in list {
            if it.default_selected {
                sel_count += 1;
                total_sel_bytes += it.size_bytes;
            }
            let flag = if it.default_selected { "[建议勾]" } else { "[谨慎]  " };
            let size = format_bytes(it.size_bytes);
            let act_tag = match &it.action {
                fxcore::models::RemovalAction::Command(_) => " [命令]",
                fxcore::models::RemovalAction::PkgutilForget(_) => " [pkg注销]",
                _ => "",
            };
            if verbose {
                println!("  {} {:>10}  {}{}  ——  {}", flag, size, safe_text(&it.name), act_tag, safe_text(&it.reason));
                println!("        路径: {}", safe_text(&shorten_home(&it.path)));
            } else {
                println!("  - {:>10}  {}{}", size, safe_text(&it.name), act_tag);
            }
        }
    }
    println!("\n默认建议勾选合计：{} 项（约 {}）；本次预览展示 {} 项", sel_count, format_bytes(total_sel_bytes), items.len());
    let _ = items.iter().map(|i| i.risk == RiskLevel::Safe).count();
}

pub fn print_dev_items(items: &[DevCleanItemAlias]) {
    for g in DevGroup::all() {
        let in_group: Vec<_> = items.iter().filter(|i| i.group == g).collect();
        if in_group.is_empty() {
            continue;
        }
        println!("\n■ {}", g.title());
        for it in in_group {
            let sel = if !it.enabled {
                "[不可用]".to_string()
            } else if it.default_selected {
                "[默认勾]".to_string()
            } else {
                "[默认不勾]".to_string()
            };
            let size = if it.command.is_some() && it.paths.is_empty() {
                "命令后释放".to_string()
            } else {
                format_bytes(it.size_bytes)
            };
            println!("  {} {:>12}  {}  ——  {}", sel, size, safe_text(&it.title), it.risk.label());
            println!("      说明: {}", safe_text(&it.detail));
            if let Some(reason) = &it.disabled_reason {
                println!("      原因: {}", safe_text(reason));
            }
            if !it.paths.is_empty() {
                let ps: Vec<String> = it.paths.iter().map(|p| safe_text(&shorten_home(p))).collect();
                println!("      路径: {}", ps.join(" ; "));
            } else if let Some(cmd) = &it.command {
                println!("      命令: {}", safe_text(&cmd.join(" ")));
            }
        }
    }
}

use fxcore::models::DevCleanItem as DevCleanItemAlias;

pub fn print_orphans(items: &[OrphanItem]) {
    for it in items {
        let tag = match it.verdict {
            0 => "[推荐删 · 铁证]",
            1 => "[看看再删]",
            _ => "[不建议动]",
        };
        println!(
            "  {}  {:>10}  {}  ({})",
            tag,
            format_bytes(it.size_bytes),
            safe_text(&it.plain_source),
            safe_text(&it.kind_label)
        );
        println!("        说明: {}", safe_text(&it.plain_what));
        println!("        路径: {}", safe_text(&shorten_home(&it.path)));
    }
}

pub fn print_history(items: &[HistoryRecord]) {
    if items.is_empty() {
        println!("暂无清理记录。完成一次卸载或清理后会自动记录在这里。");
        return;
    }
    for r in items {
        println!(
            "{}  |  {}  |  {}  |  废纸篓 {} 项 / 直删 {} 项 / 失败 {} 项",
            r.date_text, safe_text(&r.title), r.mode, r.trashed_count, r.deleted_count, r.failed_count
        );
        println!("    已释放 {}，另有 {} 在废纸篓（清倒后释放）", format_bytes(r.freed_bytes), format_bytes(r.trashed_bytes));
        for f in r.failures.iter().take(5) {
            println!("    ! {}", safe_text(f));
        }
    }
}
