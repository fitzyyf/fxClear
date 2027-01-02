use std::fs;
use std::path::{Path, PathBuf};


use crate::docker_mgr::{find_docker, list_engine_contexts};

/// 通过读取 ~/.docker/contexts/meta/*/meta.json 精确找到某个 context 的专属目录（纯读文件，无子进程开销）
pub fn find_context_meta_dir(aliases: &[&str]) -> Option<PathBuf> {
    let meta_root = home_dir().join(".docker/contexts/meta");
    let rd = fs::read_dir(&meta_root).ok()?;
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_dir() { continue; }
        let mf = p.join("meta.json");
        if let Ok(txt) = fs::read_to_string(&mf) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                if let Some(n) = v.get("Name").and_then(|x| x.as_str()) {
                    if aliases.iter().any(|a| *a == n) {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}
use crate::fsutil;
use crate::models::{LeftoverCategory, LeftoverItem, RemovalAction, RiskLevel};
use crate::safety::home_dir;

/// 第三方容器/开发引擎的品牌画像（用于精准挖掘跨目录残留：家目录隐藏目录、Docker context、DNS resolver）
struct EngineProfile {
    app_name: &'static str,          // 卸载的 App 名（如 Kiri）
    app_paths: &'static [&'static str], // 主程序可能路径
    cli_names: &'static [&'static str], // 关联 CLI 名
    home_hidden_dir: &'static str,   // 家目录下的隐藏目录名（如 ".kiri"）
    domain_file: &'static str,       // /etc/resolver/ 下的文件名（如 "kiri.local"）
    context_aliases: &'static [&'static str], // docker context 名称别名（如 "kiri"）
}

const PROFILES: &[EngineProfile] = &[
    EngineProfile {
        app_name: "Kiri",
        app_paths: &["/Applications/Kiri.app"],
        cli_names: &["kiri"],
        home_hidden_dir: ".kiri",
        domain_file: "kiri.local",
        context_aliases: &["kiri"],
    },
    EngineProfile {
        app_name: "OrbStack",
        app_paths: &["/Applications/OrbStack.app"],
        cli_names: &["orbctl", "orb"],
        home_hidden_dir: ".orbstack",
        domain_file: "",
        context_aliases: &["orbstack"],
    },
];

/// 判断某引擎的主程序是否仍存在于系统中（已卸载则不再存在）
pub fn is_engine_app_installed(app_paths: &[&str]) -> bool {
    for p in app_paths {
        if Path::new(p).exists() {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
pub struct EngineResidueMatch {
    pub engine_name: String,
    pub leftover: LeftoverItem,
}

/// 专门检测「已卸载的容器/开发引擎」遗留在家目录隐藏目录、Docker context、/etc/resolver 的残留
pub fn scan_orphaned_engine_residues() -> Vec<EngineResidueMatch> {
    let h = home_dir();
    let mut out: Vec<EngineResidueMatch> = Vec::new();

    for prof in PROFILES {
        if is_engine_app_installed(prof.app_paths) {
            continue; // 引擎主程序还在安装，绝不当孤儿清理
        }

        // 1. 家目录隐藏目录 ~/.kiri
        let hdir = h.join(prof.home_hidden_dir);
        if fs::symlink_metadata(&hdir).is_ok() {
            let p = hdir.to_string_lossy().into_owned();
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let sz = fsutil::total_size(&p, &cancel);
            let mut item = LeftoverItem::new(
                &p,
                LeftoverCategory::HomeHidden,
                RiskLevel::Standard,
                true,
                format!("{} 引擎主程序已卸载，遗留家目录隐藏目录（含失效软链接与日志）", prof.app_name),
                0.98,
            );
            item.size_bytes = sz;
            item.name = format!("{} 数据目录 ({})", prof.app_name, prof.home_hidden_dir);
            out.push(EngineResidueMatch { engine_name: prof.app_name.to_string(), leftover: item });
        }

        // 2. 失效的 Docker context（定位到专属 meta 目录 ~/.docker/contexts/meta/<uuid>/，可安全移入保险箱）
        if let Some(meta_dir) = find_context_meta_dir(prof.context_aliases) {
            let p = meta_dir.to_string_lossy().into_owned();
            let mut item = LeftoverItem::new(
                &p,
                LeftoverCategory::Other,
                RiskLevel::Safe,
                true,
                format!("{} 已卸载，但 Docker 配置里残留了失效的 context 条目（执行 docker context ls 仍能看到却无法连接）", prof.app_name),
                1.0,
            );
            item.name = format!("Docker 残留 Context 配置目录");
            out.push(EngineResidueMatch { engine_name: prof.app_name.to_string(), leftover: item });
        }

        // 3. /etc/resolver/ 本地域名 DNS 解析配置残留
        if !prof.domain_file.is_empty() {
            let resolver_path = format!("/private/etc/resolver/{}", prof.domain_file);
            if is_valid_engine_resolver_file(&resolver_path) {
                let mut item = LeftoverItem::new(
                    &resolver_path,
                    LeftoverCategory::SystemSupport,
                    RiskLevel::Standard,
                    true,
                    format!("{} 用于解析 *.{} 本地域名的系统 DNS 配置，软件卸载后仍残留在 /etc/resolver 中", prof.app_name, prof.domain_file.trim_end_matches(".local")),
                    1.0,
                );
                item.name = format!("/etc/resolver/{}", prof.domain_file);
                item.needs_admin = true;
                out.push(EngineResidueMatch { engine_name: prof.app_name.to_string(), leftover: item });
            }
        }
    }

    out
}

/// 严格验证一个路径是否确实是某容器/开发引擎写在 /etc/resolver 下的 DNS 配置文件（防误删系统文件）
pub fn is_valid_engine_resolver_file(path: &str) -> bool {
    let p = Path::new(path);
    // 只允许 /private/etc/resolver/ 或 /etc/resolver/ 下、以已知第三方引擎域名命名的普通文件
    let parent_ok = matches!(p.parent().and_then(|s| s.to_str()), Some("/private/etc/resolver") | Some("/etc/resolver"));
    if !parent_ok {
        return false;
    }
    let Some(fname) = p.file_name().and_then(|s| s.to_str()) else { return false };
    let known_names = PROFILES.iter().filter(|pr| !pr.domain_file.is_empty()).map(|pr| pr.domain_file).collect::<Vec<_>>();
    if !known_names.contains(&fname) {
        return false;
    }
    let Ok(md) = fs::symlink_metadata(p) else { return false };
    if !md.is_file() {
        return false; // 不删符号链接或目录
    }
    if let Ok(text) = fs::read_to_string(p) {
        let t = text.to_lowercase();
        if !t.contains("nameserver") {
            return false; // 内容不像 resolver 配置就不碰
        }
    }
    true
}

/// 扫描指定卸载目标对应的「家目录隐藏点目录 / Docker Context / DNS resolver」扩展残留（供卸载扫描器调用）
pub fn extra_residues_for_uninstall(app_name: &str, bundle_id: &str, cli_names: &[String]) -> Vec<LeftoverItem> {
    let h = home_dir();
    let mut items: Vec<LeftoverItem> = Vec::new();
    let lower_name = app_name.to_lowercase();

    for prof in PROFILES {
        let name_match = lower_name == prof.app_name.to_lowercase()
            || lower_name == prof.home_hidden_dir.trim_start_matches('.')
            || prof.cli_names.iter().any(|c| cli_names.iter().any(|u| u.eq_ignore_ascii_case(c)));
        if !name_match {
            continue;
        }
        // 若主程序 App 还在 /Applications 且是卸载预览阶段，也允许列出 ~/.kiri（卸载本意就是要删整个软件！）
        // 卸载扫描器调用本函数时用户就是想卸载它，所以不论当前 App 是否存在都检测其专属数据目录
        let hdir = h.join(prof.home_hidden_dir);
        if fs::symlink_metadata(&hdir).is_ok() {
            let p = hdir.to_string_lossy().into_owned();
            let mut it = LeftoverItem::new(&p, LeftoverCategory::HomeHidden, RiskLevel::Standard, true,
                format!("{} 专属数据与运行目录（家目录隐藏文件夹，位于 Library 之外）", prof.app_name), 0.98);
            it.size_bytes = fsutil::total_size(&p, &std::sync::atomic::AtomicBool::new(false));
            items.push(it);
        }

        if let Some(docker_bin) = find_docker() {
            for ctx in list_engine_contexts() {
                if prof.context_aliases.iter().any(|a| ctx.name == *a)
                    && !ctx.is_current
                {
                    // 只在目标 App 确实即将被卸载时移除对应 context（卸载时传 target 进来即为此意）
                    let cmd = vec![docker_bin.clone(), "context".into(), "rm".into(), ctx.name.clone()];
                    let mut it = LeftoverItem::new("", LeftoverCategory::Other, RiskLevel::Standard, false,
                        format!("属于 {} 的 Docker context「{}」（仅在同时卸载该引擎且不保留 context 时勾选）", prof.app_name, ctx.name), 0.9);
                    it.name = format!("Docker Context：{}", ctx.name);
                    it.action = RemovalAction::Command(cmd);
                    items.push(it);
                }
            }
        }

        if !prof.domain_file.is_empty() {
            let rp = format!("/private/etc/resolver/{}", prof.domain_file);
            if is_valid_engine_resolver_file(&rp) {
                let mut it = LeftoverItem::new(&rp, LeftoverCategory::SystemSupport, RiskLevel::Standard, true,
                    format!("{} 注册的 *.local 本地域名 DNS 解析配置（/etc/resolver/{}）", prof.app_name, prof.domain_file), 1.0);
                it.needs_admin = true;
                items.push(it);
            }
        }
    }

    let _ = bundle_id;
    items
}

// ==================== 系统 DNS resolver 残留统一批处理清理（单次密码框 + 预检 + 回读核验） ====================

/// 纯函数：构造 resolver 文件批量删除脚本（供单元测试直接本地 sh -n 与真实执行验证）。
pub fn build_resolver_rm_script(paths: &[String], res_path: &str) -> String {
    let mut s = String::from("#!/bin/sh\n");
    let rq = crate::safety::shell_quote(res_path);
    for (i, p) in paths.iter().enumerate() {
        let pq = crate::safety::shell_quote(p);
        s.push_str(&format!(
            "if /bin/rm -f {pq} >/dev/null 2>&1; then echo \"OK {i}\" >> {rq}; else echo \"FAIL {i}\" >> {rq}; fi\n"
        ));
    }
    s
}

/// 一次性管理员批处理清理所有系统 DNS resolver 残留文件（只弹 1 次密码框，执行后逐文件回读磁盘确认）。
pub fn remove_resolver_files_batch(paths: &[String]) -> Result<(usize, Vec<String>), String> {
    if paths.is_empty() {
        return Ok((0, Vec::new()));
    }
    let mut valid_paths: Vec<String> = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    for p in paths {
        if is_valid_engine_resolver_file(p) {
            valid_paths.push(p.clone());
        } else {
            errs.push(format!("安全拦截非白名单路径，未动：{}", p));
        }
    }
    if valid_paths.is_empty() {
        return Ok((0, errs));
    }

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let res_path = std::env::temp_dir().join(format!("fxc-resolver-rm-{}-{}.res", std::process::id(), nanos)).to_string_lossy().into_owned();
    let script = build_resolver_rm_script(&valid_paths, &res_path);
    let _ = std::fs::write(&res_path, b"");

    let out = crate::fsutil::run_admin_shell_script(&script, 900, 240);
    let res_txt = std::fs::read_to_string(&res_path).unwrap_or_default();
    let _ = std::fs::remove_file(&res_path);

    if out.cancelled {
        return Err("已取消管理员授权，系统 DNS 残留文件保留未动".into());
    }

    let mut removed = 0usize;
    for (i, rp) in valid_paths.iter().enumerate() {
        let receipt_ok = res_txt.lines().any(|l| l.trim() == format!("OK {i}"));
        if receipt_ok && !crate::fsutil::exists_no_follow(rp) {
            removed += 1;
        } else {
            errs.push(crate::fsutil::admin_outcome_failure_text(&out, rp));
        }
    }
    Ok((removed, errs))
}

#[cfg(test)]
mod resolver_batch_tests {
    use super::*;

    #[test]
    fn resolver_script_syntax_check_and_local_execution_verified() {
        let dir = std::env::temp_dir().join(format!("fxc_res_test_{}_{}", std::process::id(), crate::fsutil::now_timestamp()));
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.conf");
        let f2 = dir.join("b.conf");
        std::fs::write(&f1, b"x").unwrap();
        std::fs::write(&f2, b"y").unwrap();
        let paths = vec![f1.to_string_lossy().into_owned(), f2.to_string_lossy().into_owned()];
        let res_p = dir.join("r.res").to_string_lossy().into_owned();
        let script = build_resolver_rm_script(&paths, &res_p);
        assert!(!script.contains("then ;"));
        let sp = dir.join("r.sh");
        std::fs::write(&sp, &script).unwrap();
        assert!(crate::fsutil::run_process("/bin/sh", &["-n", &sp.to_string_lossy()], 5).ok());
        assert!(crate::fsutil::run_process("/bin/sh", &[&sp.to_string_lossy()], 10).ok());
        assert!(!f1.exists() && !f2.exists(), "脚本真实执行后目标文件必须已删除");
        assert_eq!(crate::fsutil::run_process("/bin/cat", &[&res_p], 5).stdout.lines().filter(|l| l.starts_with("OK ")).count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
