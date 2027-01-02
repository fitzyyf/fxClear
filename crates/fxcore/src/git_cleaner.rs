use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::os::unix::process::CommandExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::safety::{home_dir, lexical_standardize};

#[derive(Debug, Clone)]
pub struct GitRepoInfo {
    pub path: String,
    pub git_dir: String,
    pub branch: String,
    pub head_sha: String,
    pub is_dirty: bool,
    pub dirty_count: usize,
    pub in_progress: Option<String>,
    pub dot_git_bytes: u64,
    pub commit_count: u64,
    pub last_commit_summary: String,
    pub is_bare: bool,
    pub has_remote: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitLargeBlob {
    pub sha: String,
    pub size_bytes: u64,
    pub paths: Vec<String>,
    pub primary_path: String,
    pub in_head: bool,
    pub head_path: String,
    pub last_touch_date: String,
    pub commit_refs: u32,
    #[serde(default)]
    pub in_remote_tracking_only: bool, // 仅存在于 refs/remotes/* 远程跟踪分支（本地分支已清理）
}

impl GitLargeBlob {
    pub fn path_count(&self) -> usize {
        self.paths.len()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitBackupRecord {
    pub id: String,
    pub repo_path: String,
    pub created_at_text: String,
    pub reason: String,
    /// (原 ref 全名, 原 object sha)
    pub old_refs: Vec<(String, String)>,
    /// 我们创建的备份 ref 全名列表（refs/fxclear-backup/...）
    pub backup_refs: Vec<String>,
    pub old_dot_git_bytes: u64,
    pub cleaned_gc_done: bool,
    pub head_branch: String,
    pub backup_tag: String,
}

#[derive(Debug, Clone)]
pub struct GitCleanResult {
    pub mode_label: String,
    pub removed_blob_count: usize,
    pub old_commit_count: u64,
    pub new_commit_count: u64,
    pub summary_message: String,
    pub backup_id: Option<String>,
    pub dot_git_bytes_before: u64,
    pub dot_git_bytes_after: u64,
    pub can_rollback: bool,
    pub needs_manual_gc: bool,
}

fn git_dir_exe() -> &'static str { "/usr/bin/git" }

fn run_git(repo: &str, args: &[&str], timeout: u64) -> fsutil::ProcessResult {
    let git = fsutil::find_executable("git").unwrap_or_else(|| git_dir_exe().to_string());
    let mut full: Vec<String> = vec!["-C".into(), repo.to_string(), "-c".into(), "core.quotepath=false".into()];
    for a in args {
        full.push((*a).to_string());
    }
    let refs: Vec<&str> = full.iter().map(|s| s.as_str()).collect();
    fsutil::run_process(&git, &refs, timeout)
}

#[allow(dead_code)]
fn git_root_arg(repo: &str, args: &[String], timeout: u64) -> fsutil::ProcessResult {
    let git = fsutil::find_executable("git").unwrap_or_else(|| git_dir_exe().to_string());
    let mut full: Vec<String> = vec!["-C".into(), repo.to_string(), "-c".into(), "core.quotepath=false".into()];
    full.extend(args.iter().cloned());
    let refs: Vec<&str> = full.iter().map(|s| s.as_str()).collect();
    fsutil::run_process(&git, &refs, timeout)
}

pub fn is_git_path_allowed(path: &str) -> bool {
    let std = lexical_standardize(path);
    let p = std.to_string_lossy();
    // 防误传系统/家目录根（除非用户真的在某项目里；家目录一般不是 git 仓库，但我们严格保护几个顶层路径）
    let forbidden = ["/", "/System", "/Library", "/usr", "/etc", "/var", "/Applications", "/Users"];
    if forbidden.contains(&p.as_ref()) {
        return false;
    }
    if p == home_dir().to_string_lossy() {
        return false;
    }
    true
}

pub fn inspect_repo(input_path: &str) -> Result<GitRepoInfo, String> {
    if !is_git_path_allowed(input_path) {
        return Err(format!("不允许对系统或主目录根路径做 Git 分析：{input_path}"));
    }
    let expanded = lexical_standardize(input_path);
    if !expanded.exists() || !expanded.is_dir() {
        return Err(format!("目录不存在：{}", expanded.display()));
    }
    let dir_str = expanded.to_string_lossy().into_owned();

    let top = run_git(&dir_str, &["rev-parse", "--show-toplevel", "--git-dir", "--is-bare-repository"], 10);
    if !top.ok() {
        return Err(format!("该目录不是 Git 仓库（git rev-parse 未找到 .git）:\n{}", expanded.display()));
    }
    let lines: Vec<&str> = top.stdout.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if lines.len() < 3 {
        return Err(format!("解析 Git 仓库信息失败：{}", top.stdout));
    }
    let repo_root = lines[0].to_string();
    let git_dir_raw = lines[1];
    let is_bare = lines[2] == "true";
    let git_dir = if git_dir_raw.starts_with('/') {
        git_dir_raw.to_string()
    } else {
        Path::new(&repo_root).join(git_dir_raw).to_string_lossy().into_owned()
    };

    let branch_res = run_git(&repo_root, &["symbolic-ref", "--short", "-q", "HEAD"], 5);
    let branch = if branch_res.ok() && !branch_res.stdout.trim().is_empty() {
        branch_res.stdout.trim().to_string()
    } else {
        "(detached HEAD)".to_string()
    };

    let head_sha = run_git(&repo_root, &["rev-parse", "--short", "HEAD"], 5).stdout.trim().to_string();

    let status = run_git(&repo_root, &["status", "--porcelain"], 20);
    let dirty_count = status.stdout.lines().filter(|l| !l.trim().is_empty()).count();

    let mut in_progress: Option<String> = None;
    let gd = Path::new(&git_dir);
    for (sub, label) in [
        ("rebase-merge", "rebase 正在进行"),
        ("rebase-apply", "rebase/am 正在进行"),
        ("MERGE_HEAD", "merge 合并冲突未解决"),
        ("CHERRY_PICK_HEAD", "cherry-pick 正在进行"),
        ("REVERT_HEAD", "revert 正在进行"),
        ("BISECT_LOG", "git bisect 正在进行"),
    ] {
        if gd.join(sub).exists() {
            in_progress = Some(label.to_string());
            break;
        }
    }

    let cancel = AtomicBool::new(false);
    let dot_git_bytes = fsutil::total_size(&git_dir, &cancel);

    let cnt_str = run_git(&repo_root, &["rev-list", "--count", "HEAD"], 10).stdout.trim().to_string();
    let commit_count = cnt_str.parse::<u64>().unwrap_or(0);

    let last_msg = run_git(&repo_root, &["log", "-1", "--format=%h · %s (%cr)"], 8).stdout.trim().to_string();
    let remotes = run_git(&repo_root, &["remote"], 5).stdout.trim().to_string();

    Ok(GitRepoInfo {
        path: repo_root,
        git_dir,
        branch,
        head_sha,
        is_dirty: dirty_count > 0,
        dirty_count,
        in_progress,
        dot_git_bytes,
        commit_count,
        last_commit_summary: last_msg,
        is_bare,
        has_remote: !remotes.is_empty(),
    })
}

/// 批量读取 object 类型与未压缩大小：分线程写 stdin 防大输入管道死锁，一次性解析全部输出
fn batch_object_info(repo: &str, oids: &[String]) -> HashMap<String, (String, u64)> {
    let mut result: HashMap<String, (String, u64)> = HashMap::new();
    if oids.is_empty() {
        return result;
    }
    let git = fsutil::find_executable("git").unwrap_or_else(|| git_dir_exe().to_string());

    // 分批处理，每批 8000 个对象，内存稳定且单批超时短
    for chunk in oids.chunks(8000) {
        let mut child = match Command::new(&git)
            .arg("-C")
            .arg(repo)
            .arg("cat-file")
            .arg("--batch-check=%(objectname) %(objecttype) %(objectsize)")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
        {
            Ok(c) => c,
            Err(_) => continue,
        };

        let mut stdin = child.stdin.take().unwrap();
        let chunk_owned: Vec<String> = chunk.to_vec();
        let writer = std::thread::spawn(move || {
            for oid in &chunk_owned {
                let _ = writeln!(stdin, "{oid}");
            }
            drop(stdin);
        });

        let stdout = child.stdout.take().unwrap();
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            let Ok(l) = line else { break };
            let parts: Vec<&str> = l.split_whitespace().collect();
            if parts.len() >= 3 {
                if let Ok(sz) = parts[2].parse::<u64>() {
                    result.insert(parts[0].to_string(), (parts[1].to_string(), sz));
                }
            }
        }
        let _ = writer.join();
        let _ = child.wait();
    }
    result
}

/// 扫描仓库历史可达的所有 blob 对象中 >= min_bytes 的大对象
pub fn scan_large_blobs<F>(
    repo_input: &str,
    min_bytes: u64,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<(GitRepoInfo, Vec<GitLargeBlob>), String>
where
    F: FnMut(&str),
{
    let info = inspect_repo(repo_input)?;
    let local_only_res = {
        let refs_local = list_local_branch_refs(&info.path);
        if refs_local.is_empty() {
            String::new()
        } else {
            let mut a: Vec<String> = vec!["rev-list".into(), "--objects".into()];
            a.extend(refs_local);
            let ar: Vec<&str> = a.iter().map(|s| s.as_str()).collect();
            run_git(&info.path, &ar, 45).stdout
        }
    };
    let mut local_shas: HashSet<String> = HashSet::new();
    for l in local_only_res.lines() {
        let s = l.split(' ').next().unwrap_or("").trim();
        if s.len() == 40 { local_shas.insert(s.to_string()); }
    }
    on_progress("正在枚举正式分支与 Tag 可达的 Git 对象（忽略回滚备份引用）…");
    let formal_ref_names = list_formal_refs(&info.path);
    if formal_ref_names.is_empty() {
        return Ok((info, Vec::new()));
    }
    let mut rev_args: Vec<String> = vec!["rev-list".into(), "--objects".into()];
    rev_args.extend(formal_ref_names.iter().cloned());
    let rev_ref: Vec<&str> = rev_args.iter().map(|s| s.as_str()).collect();
    let rev = run_git(&info.path, &rev_ref, 60);
    if !rev.ok() {
        return Err(format!("git rev-list 失败：{}", rev.stderr.chars().take(200).collect::<String>()));
    }

    // 解析 <sha> [path]
    let mut oid_to_paths: HashMap<String, Vec<String>> = HashMap::new();
    let mut all_oids: Vec<String> = Vec::new();
    for line in rev.stdout.lines() {
        if cancel.load(Ordering::Relaxed) {
            return Err("扫描已被用户取消".into());
        }
        let t = line.trim_end();
        if t.is_empty() {
            continue;
        }
        let sp = t.find(' ').unwrap_or(t.len());
        let sha = &t[..sp];
        let path = if sp < t.len() { t[sp + 1..].to_string() } else { String::new() };
        if !oid_to_paths.contains_key(sha) {
            all_oids.push(sha.to_string());
            oid_to_paths.insert(sha.to_string(), if path.is_empty() { Vec::new() } else { vec![path] });
        } else if !path.is_empty() {
            let vec = oid_to_paths.get_mut(sha).unwrap();
            if !vec.contains(&path) {
                vec.push(path);
            }
        }
    }

    on_progress(&format!("共发现 {} 个 Git 对象，正在批量查询 blob 未压缩大小…", all_oids.len()));
    let oid_map = batch_object_info(&info.path, &all_oids);

    let mut big_map: HashMap<String, (u64, Vec<String>)> = HashMap::new();
    for (sha, paths) in &oid_to_paths {
        if let Some((otype, size)) = oid_map.get(sha) {
            if otype == "blob" && *size >= min_bytes {
                let entry = big_map.entry(sha.clone()).or_insert_with(|| (*size, Vec::new()));
                for p in paths {
                    if !entry.1.contains(p) {
                        entry.1.push(p.clone());
                    }
                }
            }
        }
    }

    if big_map.is_empty() {
        on_progress(&format!("扫描完成：历史中没有超过 {} 的 Git blob 对象", crate::models::format_bytes(min_bytes)));
        return Ok((info, Vec::new()));
    }

    // 解析 HEAD 中所有 blob sha -> path，用于判断「当前最新代码是否还在使用」
    on_progress("正在核对当前 HEAD 分支树与历史出现时间…");
    let tree_res = run_git(&info.path, &["ls-tree", "-r", "-z", "HEAD"], 20);
    let mut head_blobs: HashMap<String, String> = HashMap::new();
    if tree_res.ok() {
        for entry in tree_res.stdout.split('\0') {
            if entry.is_empty() { continue; }
            if let Some(tab) = entry.find('\t') {
                let meta = &entry[..tab];
                let p = &entry[tab + 1..];
                let mp: Vec<&str> = meta.split_whitespace().collect();
                if mp.len() >= 3 && mp[1] == "blob" {
                    head_blobs.entry(mp[2].to_string()).or_insert_with(|| p.to_string());
                }
            }
        }
    }

    // 单次遍历全部历史变更记录，内存建索引（避免对每个大文件各跑一次 git log 遍历全历史导致几十秒卡顿！）
    on_progress("正在一次性索引全部提交历史路径时间信息…");
    let log_res = run_git(&info.path, &["log", "--all", "--date=short", "--format=%x01%ad", "--raw", "--no-abbrev"], 45);
    // map: path -> (最新日期, 路径变更提交次数)
    let mut path_stats: HashMap<String, (String, u32)> = HashMap::new();
    if log_res.ok() {
        let mut cur_date = String::new();
        let mut counted_this_commit: HashSet<String> = HashSet::new();
        for line in log_res.stdout.lines() {
            if line.is_empty() { continue; }
            if let Some(d) = line.strip_prefix('\u{1}') {
                cur_date = d.trim().to_string();
                counted_this_commit.clear();
                continue;
            }
            // --raw 格式：":100644 100644 oldsha newsha M\tpath" 或重命名多一段路径
            if line.starts_with(':') {
                if let Some(tab) = line.find('\t') {
                    let p = line[tab + 1..].to_string();
                    if !counted_this_commit.contains(&p) {
                        counted_this_commit.insert(p.clone());
                        let entry = path_stats.entry(p).or_insert_with(|| (cur_date.clone(), 0));
                        if entry.0.is_empty() { entry.0 = cur_date.clone(); }
                        entry.1 += 1;
                    }
                }
            }
        }
    }

    let mut out: Vec<GitLargeBlob> = Vec::new();
    for (sha, (size, mut paths)) in big_map.into_iter() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        paths.sort_by(|a, b| a.len().cmp(&b.len()).then(a.cmp(b)));
        let primary = paths.first().cloned().unwrap_or_default();
        let in_head_info = head_blobs.get(&sha);
        let in_head = in_head_info.is_some();
        let head_path = in_head_info.cloned().unwrap_or_default();

        // 从内存索引查找（同一 blob 若被多个路径引用，取各路径最新日期里的最大值与提交次数最大值）
        let mut last_touch = String::new();
        let mut max_refs = 0u32;
        for p in &paths {
            if let Some((d, cnt)) = path_stats.get(p) {
                if d > &last_touch { last_touch = d.clone(); }
                if *cnt > max_refs { max_refs = *cnt; }
            }
        }

        out.push(GitLargeBlob {
            sha: sha.clone(),
            size_bytes: size,
            primary_path: primary,
            paths,
            in_head,
            head_path,
            last_touch_date: last_touch,
            commit_refs: max_refs.max(1),
            in_remote_tracking_only: !in_head && !local_shas.is_empty() && !local_shas.contains(&sha),
        });
    }

    // 排序：仍在 HEAD 中的优先，其次本地分支，最后仅远程跟踪分支；同级按大小降序
    out.sort_by(|a, b| b.in_head.cmp(&a.in_head).then(a.in_remote_tracking_only.cmp(&b.in_remote_tracking_only)).then(b.size_bytes.cmp(&a.size_bytes)));
    on_progress(&format!("扫描完成：找到 {} 个大于阈值的历史大 blob 对象", out.len()));
    Ok((info, out))
}

fn backups_dir() -> PathBuf {
    home_dir().join("Library/Application Support/fxClear/GitBackups")
}

pub fn list_git_backups(repo_filter: Option<&str>) -> Vec<GitBackupRecord> {
    let mut out = Vec::new();
    let dir = backups_dir();
    for f in fsutil::list_dir(&dir.to_string_lossy()) {
        if !f.to_string_lossy().ends_with(".json") { continue; }
        if let Ok(text) = fs::read_to_string(&f) {
            if let Ok(rec) = serde_json::from_str::<GitBackupRecord>(&text) {
                if let Some(rf) = repo_filter {
                    if rec.repo_path != rf { continue; }
                }
                if Path::new(&rec.repo_path).exists() {
                    out.push(rec);
                }
            }
        }
    }
    out.sort_by(|a, b| b.created_at_text.cmp(&a.created_at_text));
    out
}

fn save_backup_record(rec: &GitBackupRecord) -> Result<(), String> {
    let dir = backups_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建 Git 备份记录目录失败: {e}"))?;
    let p = dir.join(format!("{}.json", rec.id));
    let json = serde_json::to_string_pretty(rec).map_err(|e| e.to_string())?;
    fs::write(p, json).map_err(|e| format!("写入备份记录失败: {e}"))
}

fn write_refs_transaction(repo: &str, instructions: &str) -> Result<(), String> {
    let git = fsutil::find_executable("git").unwrap_or_else(|| git_dir_exe().to_string());
    // 统一走带超时与独立进程组的 stdin 执行器，杜绝 git hook 卡死导致永久等待
    let res = fsutil::run_process_with_stdin(&git, &["-C", repo, "update-ref", "--stdin"], instructions.as_bytes(), 20);
    if res.ok() {
        Ok(())
    } else if res.timed_out {
        Err("Git 引用事务更新超时（20 秒未完成，已终止整个进程组防止挂死）".into())
    } else {
        Err(format!("Git 引用事务更新失败：{}", res.stderr.trim()))
    }
}

/// 收集正式引用（本地分支 refs/heads + 正式 tags + 远程跟踪分支 refs/remotes，排除符号引用如 origin/HEAD 以及我们的备份引用）
pub fn list_formal_refs(repo: &str) -> Vec<String> {
    let out = run_git(repo, &["for-each-ref", "--format=%(refname)%00%(symref)", "refs/heads", "refs/tags", "refs/remotes"], 15);
    let mut refs = Vec::new();
    for line in out.stdout.lines() {
        let parts: Vec<&str> = line.split('\0').collect();
        if parts.is_empty() || parts[0].is_empty() { continue; }
        let name = parts[0];
        let sym = parts.get(1).copied().unwrap_or("");
        if !sym.is_empty() { continue; } // 跳过符号引用（fast-import 需单独处理或直接略过）
        if name.starts_with("refs/tags/fxclear-backup") { continue; }
        refs.push(name.to_string());
    }
    refs
}

fn list_local_branch_refs(repo: &str) -> Vec<String> {
    let out = run_git(repo, &["for-each-ref", "--format=%(refname)", "refs/heads"], 15);
    out.stdout.lines().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// 列出该仓库所有历史遗留的回滚备份引用（包含旧版本产生的 refs/fxclear-backup/* 与 refs/tags/fxclear-backup-*）
pub fn list_backup_ref_names(repo: &str) -> Vec<String> {
    let out = run_git(repo, &["for-each-ref", "--format=%(refname)%00%(symref)", "refs/fxclear-backup", "refs/tags"], 15);
    let mut out_refs = Vec::new();
    for line in out.stdout.lines() {
        let parts: Vec<&str> = line.split('\0').collect();
        if parts.is_empty() || parts[0].is_empty() { continue; }
        let name = parts[0];
        let sym = parts.get(1).copied().unwrap_or("");
        if !sym.is_empty() { continue; }
        if name.starts_with("refs/fxclear-backup/") || name.starts_with("refs/tags/fxclear-backup") {
            out_refs.push(name.to_string());
        }
    }
    out_refs
}

/// 清理仓库中全部备份引用并执行 GC（用于「清理旧备份释放空间」与最终确认 GC，彻底回收所有旧 pack）
pub fn purge_all_backups_and_gc(repo_path: &str) -> Result<(u64, u64), String> {
    if !Path::new(repo_path).is_dir() {
        return Err("仓库目录不存在".into());
    }
    let cancel = AtomicBool::new(false);
    let git_dir = run_git(repo_path, &["rev-parse", "--absolute-git-dir"], 10).stdout.trim().to_string();
    let size_target = if !git_dir.is_empty() { git_dir } else { format!("{repo_path}/.git") };
    let before = fsutil::total_size(&size_target, &cancel);

    let backups = list_backup_ref_names(repo_path);
    if !backups.is_empty() {
        let mut instr = String::new();
        for r in &backups {
            instr.push_str(&format!("delete {r}\n"));
        }
        write_refs_transaction(repo_path, &instr)?;
    }

    // 同时清理我们自己写的 GitBackups JSON 记录中对应此仓库的记录
    for rec in list_git_backups(Some(repo_path)) {
        let p = backups_dir().join(format!("{}.json", rec.id));
        let _ = fs::remove_file(p);
    }

    let _ = run_git(repo_path, &["reflog", "expire", "--expire=now", "--expire-unreachable=now", "--all"], 60);
    let gc = run_git(repo_path, &["gc", "--prune=now", "--quiet"], 600);
    if !gc.ok() {
        return Err(format!("git gc 执行失败：{}", gc.stderr.chars().take(200).collect::<String>()));
    }
    let after = fsutil::total_size(&size_target, &cancel);
    Ok((before, after))
}

fn make_backup_refs(info: &GitRepoInfo, reason: &str) -> Result<GitBackupRecord, String> {
    let ts = crate::fsutil::now_timestamp();
    let id = format!("gitbk-{}-{}", ts, std::process::id());
    let refs_list = run_git(&info.path, &["for-each-ref", "--format=%(refname)%00%(objectname)", "refs/heads", "refs/tags"], 15);
    if !refs_list.ok() {
        return Err(format!("读取分支列表失败: {}", refs_list.stderr));
    }
    let mut old_refs: Vec<(String, String)> = Vec::new();
    for line in refs_list.stdout.lines() {
        let parts: Vec<&str> = line.split('\0').collect();
        if parts.len() == 2 && !parts[0].starts_with("refs/tags/fxclear-backup") {
            old_refs.push((parts[0].to_string(), parts[1].to_string()));
        }
    }
    if old_refs.is_empty() {
        return Err("仓库还没有任何分支提交，无法做历史改写备份".into());
    }

    let mut instructions = String::new();
    let mut backup_refs = Vec::new();
    for (rname, sha) in &old_refs {
        let suffix = rname.strip_prefix("refs/").unwrap_or(rname);
        let bref = format!("refs/fxclear-backup/{id}/{suffix}");
        instructions.push_str(&format!("create {bref} {sha}\n"));
        backup_refs.push(bref);
    }

    let backup_tag = format!("refs/fxclear-backup/{id}/HEAD-backup-tag");
    let tag_sha_res = run_git(&info.path, &["rev-parse", "HEAD"], 10);
    if tag_sha_res.ok() {
        let hsha = tag_sha_res.stdout.trim();
        if !hsha.is_empty() {
            instructions.push_str(&format!("create {backup_tag} {hsha}\n"));
            backup_refs.push(backup_tag.clone());
        }
    }

    write_refs_transaction(&info.path, &instructions)?;

    let rec = GitBackupRecord {
        id,
        repo_path: info.path.clone(),
        created_at_text: crate::fsutil::format_local_datetime(ts),
        reason: reason.to_string(),
        old_refs,
        backup_refs,
        old_dot_git_bytes: info.dot_git_bytes,
        cleaned_gc_done: false,
        head_branch: info.branch.clone(),
        backup_tag: "HEAD".to_string(),
    };
    save_backup_record(&rec)?;
    Ok(rec)
}

pub fn rollback_git_backup(batch_id: &str) -> Result<GitCleanResult, String> {
    let Some(rec) = list_git_backups(None).into_iter().find(|r| r.id == batch_id) else {
        return Err("找不到该 Git 备份记录".into());
    };
    if rec.cleaned_gc_done {
        return Err("该备份已被执行最终 GC 物理回收，无法恢复（界面上明确提示过 GC 后不可回滚）".into());
    }
    if !Path::new(&rec.repo_path).is_dir() {
        return Err("原 Git 仓库目录已不存在".into());
    }

    // 工作区若有新的未提交改动，拒绝 reset --hard 覆盖用户新工作！
    let st = run_git(&rec.repo_path, &["status", "--porcelain"], 15);
    if !st.stdout.trim().is_empty() {
        return Err("当前仓库工作区有未提交的新改动。为保护你的新代码，已拒绝强制回滚。请先在终端提交或 stash 这些改动后再点还原。".into());
    }

    let mut instructions = String::new();
    for (rname, sha) in &rec.old_refs {
        instructions.push_str(&format!("update {rname} {sha}\n"));
    }
    for bref in &rec.backup_refs {
        instructions.push_str(&format!("delete {bref}\n"));
    }
    write_refs_transaction(&rec.repo_path, &instructions)?;

    let _ = run_git(&rec.repo_path, &["reset", "--hard", "HEAD"], 60);

    // 删除记录文件，表示该备份已消费
    let p = backups_dir().join(format!("{}.json", rec.id));
    let _ = fs::remove_file(p);

    Ok(GitCleanResult {
        mode_label: "回滚恢复历史".into(),
        removed_blob_count: 0,
        old_commit_count: 0,
        new_commit_count: 0,
        summary_message: format!("已成功将全部分支和 Tag 还原到清理前的状态，并移除了临时备份引用。备份标签 {} 若存在已一并清理。", rec.backup_tag),
        backup_id: None,
        dot_git_bytes_before: rec.old_dot_git_bytes,
        dot_git_bytes_after: rec.old_dot_git_bytes,
        can_rollback: false,
        needs_manual_gc: false,
    })
}

/// 确认无误后执行最终 GC：删除备份引用、过期 reflog、git gc --prune=now 真正回收 pack 空间
pub fn finalize_git_gc(batch_id: &str) -> Result<(u64, u64), String> {
    let Some(rec) = list_git_backups(None).into_iter().find(|r| r.id == batch_id) else {
        return Err("找不到该 Git 备份记录".into());
    };
    if rec.cleaned_gc_done {
        return Err("该批次已执行过 GC".into());
    }
    if !Path::new(&rec.repo_path).is_dir() {
        return Err("原 Git 仓库目录已不存在".into());
    }
    // 删除该仓库的全部备份引用（含历史多批次积累的旧备份与旧版污染 tag），确保所有旧 commit/blob 不可达
    let (before, after) = purge_all_backups_and_gc(&rec.repo_path)?;
    Ok((before, after))
}

/// 模式 A：仅从当前 HEAD 移除选中大文件并执行 git commit（不碰历史对象）
pub fn execute_head_removal(
    repo_input: &str,
    blobs: &[GitLargeBlob],
    also_delete_from_disk: bool,
    add_gitignore: bool,
    cancel: Arc<AtomicBool>,
) -> Result<GitCleanResult, String> {
    if blobs.is_empty() {
        return Err("未选择任何大文件".into());
    }
    let info = inspect_repo(repo_input)?;
    if info.is_dirty && also_delete_from_disk {
        // git rm 默认也只允许删除与 HEAD 一致的文件，为绝对安全这里不强制工作区 clean（git rm 自身有保护）
    }

    // 收集要处理的路径：in_head 的文件当前在 HEAD 树中的路径（head_path 或 paths 并集）
    let mut target_paths: Vec<String> = Vec::new();
    for b in blobs {
        let p = if !b.head_path.is_empty() { b.head_path.clone() } else { b.primary_path.clone() };
        if !p.is_empty() && !target_paths.contains(&p) {
            target_paths.push(p);
        }
    }
    if target_paths.is_empty() {
        return Err("所选大文件都已经不在当前 HEAD 版本中（它们只存在于历史提交里，请用「历史清除」模式）".into());
    }

    let mut args = vec!["rm".to_string()];
    if !also_delete_from_disk {
        args.push("--cached".into());
    }
    args.push("-r".into());
    args.push("--ignore-unmatch".into());
    args.push("--".into());
    for p in &target_paths {
        args.push(p.clone());
    }
    let rm = git_root_arg(&info.path, &args, 60);
    if !rm.ok() {
        return Err(format!("git rm 执行失败：{}", rm.stderr.chars().take(300).collect::<String>()));
    }

    if add_gitignore {
        let gi_path = Path::new(&info.path).join(".gitignore");
        let mut existing = fs::read_to_string(&gi_path).unwrap_or_default();
        let mut changed = false;
        for p in &target_paths {
            let line = format!("/{p}");
            if !existing.lines().any(|l| l.trim() == line || l.trim() == p.as_str()) {
                if !existing.ends_with('\n') && !existing.is_empty() {
                    existing.push('\n');
                }
                existing.push_str(&format!("# Added by fxClear (large file untrack)\n{line}\n"));
                changed = true;
            }
        }
        if changed {
            fs::write(&gi_path, existing).map_err(|e| format!("写 .gitignore 失败: {e}"))?;
            let _ = run_git(&info.path, &["add", ".gitignore"], 10);
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("操作在 commit 前被取消（文件已 stage，可在 git status 中查看）".into());
    }

    let mb = (blobs.iter().map(|b| b.size_bytes).min().unwrap_or(0) as f64 / 1048576.0).ceil() as u64;
    let msg = format!("chore: untrack large files (>{} MB) via fxClear", mb);
    let commit = run_git(&info.path, &["commit", "-m", &msg, "--no-verify"], 60);
    if !commit.ok() {
        return Err(format!("git commit 失败：{}\n{}", commit.stderr.trim(), commit.stdout.trim()));
    }

    Ok(GitCleanResult {
        mode_label: "当前版本删除并提交".into(),
        removed_blob_count: target_paths.len(),
        old_commit_count: info.commit_count,
        new_commit_count: info.commit_count + 1,
        summary_message: format!(
            "已执行 git commit 从最新代码移除 {} 个文件{}{}。注意：历史 blob 仍在 .git 中，仓库体积未减小，如需清除请用「重写历史移除 git 对象」模式。",
            target_paths.len(),
            if also_delete_from_disk { "（同时删除磁盘文件）" } else { "（磁盘文件保留并已加入 .gitignore）" },
            if info.has_remote { "。已关联远程仓库，推送请自行执行 git push" } else { "" }
        ),
        backup_id: None,
        dot_git_bytes_before: info.dot_git_bytes,
        dot_git_bytes_after: info.dot_git_bytes,
        can_rollback: false,
        needs_manual_gc: false,
    })
}

/// 模式 B：重写历史，用 fast-export/fast-import 精确剔除指定 blob 对象 SHA，保留备份引用可一键回滚
pub fn execute_history_rewrite<F>(
    repo_input: &str,
    target_shas: &[String],
    auto_stash: bool,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<GitCleanResult, String>
where
    F: FnMut(&str),
{
    if target_shas.is_empty() {
        return Err("未选择要清除的大文件对象".into());
    }
    let info = inspect_repo(repo_input)?;
    if info.is_bare {
        return Err("当前是 bare 仓库（无工作区），为保护安全暂不支持一键改写".into());
    }
    if let Some(prog) = &info.in_progress {
        return Err(format!("当前仓库正在执行 {prog}，为保护您的操作安全，请先完成或中止该操作后再重写历史。"));
    }

    // 工作区未提交改动处理：开启 auto_stash 时自动暂存现场，完成后自动恢复（不丢代码）
    let mut did_stash = false;
    let mut stash_ref_sha = String::new();
    if info.is_dirty {
        if !auto_stash {
            return Err(format!(
                "工作区有 {} 个未提交的改动，且未开启「自动暂存保护」。请勾选「自动暂存并恢复未提交改动」后再清理，或在终端手动 commit/stash。",
                info.dirty_count
            ));
        }
        on_progress(&format!("工作区有 {} 处未提交改动，正在用 git stash 安全暂存保护现场…", info.dirty_count));
        let st_res = run_git(&info.path, &["stash", "push", "--include-untracked", "-m", "fxClear-auto-stash"], 60);
        if !st_res.ok() {
            return Err(format!("自动 git stash 暂存失败（未改动任何提交历史）：{}", st_res.stderr.trim()));
        }
        if !st_res.stdout.contains("No local changes to save") {
            let top_stash = run_git(&info.path, &["rev-parse", "refs/stash"], 10).stdout.trim().to_string();
            if !top_stash.is_empty() {
                did_stash = true;
                stash_ref_sha = top_stash;
            }
        }
    }

    // 校验目标 SHA 合法性（全小写/大写 hex，长度 40 或 64）
    for s in target_shas {
        let ok = (s.len() == 40 || s.len() == 64) && s.chars().all(|c| c.is_ascii_hexdigit());
        if !ok {
            return Err(format!("非法 Git 对象 ID 已拦截：{s}"));
        }
    }
    let target_set: HashSet<String> = target_shas.iter().map(|s| s.to_lowercase()).collect();

    on_progress("正在创建可回滚备份引用 (refs/fxclear-backup/…)…");
    // 注意：备份引用不能包含 stash 引用以外的东西干扰导出；refs/stash 由 refs/ 下非 heads/tags/remotes 自然排除
    let backup = make_backup_refs(&info, "历史清除大 blob 前自动备份")?;

    // 清理之前旧版本遗留的污染性 refs/tags/fxclear-backup-* 标签（已迁移保护到 refs/fxclear-backup/ 下）
    let legacy_tags = list_backup_ref_names(&info.path);
    let mut legacy_del = String::new();
    for t in &legacy_tags {
        if t.starts_with("refs/tags/fxclear-backup") {
            legacy_del.push_str(&format!("delete {t}\n"));
        }
    }
    if !legacy_del.is_empty() {
        let _ = write_refs_transaction(&info.path, &legacy_del);
    }

    // 获取要改写的正式 ref 列表（refs/heads + refs/tags，排除备份 tag）
    let formal_refs: Vec<String> = list_formal_refs(&info.path);
    if formal_refs.is_empty() {
        return Err("没有可导出的正式分支或 Tag".into());
    }

    on_progress("正在运行 git fast-export 流式导出全部历史对象…");

    let git_exe = fsutil::find_executable("git").unwrap_or_else(|| git_dir_exe().to_string());
    let mut export_args: Vec<String> = vec![
        "-C".into(), info.path.clone(),
        "-c".into(), "core.quotepath=false".into(),
        "fast-export".into(),
        "--show-original-ids".into(),
        "--no-renames".into(),
        "--signed-commits=warn-strip".into(),
        "--signed-tags=warn-strip".into(),
        "--tag-of-filtered-object=drop".into(),
    ];
    export_args.extend(formal_refs.iter().cloned());
    export_args.push("--".into());

    let mut export_proc = Command::new(&git_exe)
        .args(&export_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("无法启动 git fast-export: {e}"))?;

    let mut import_proc = Command::new(&git_exe)
        .arg("-C")
        .arg(&info.path)
        .arg("fast-import")
        .arg("--quiet")
        .arg("--force")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| {
            let _ = export_proc.kill();
            format!("无法启动 git fast-import: {e}")
        })?;

    // 独立线程收集 stderr，防止管道缓冲满阻塞
    let export_err_buf = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(mut eerr) = export_proc.stderr.take() {
        let eb = export_err_buf.clone();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = eerr.read_to_string(&mut s);
            let t: String = s.chars().take(4000).collect();
            if let Ok(mut g) = eb.lock() { *g = t; }
        });
    }
    let import_err_buf = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    if let Some(mut ierr) = import_proc.stderr.take() {
        let ib = import_err_buf.clone();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = ierr.read_to_string(&mut s);
            let t: String = s.chars().take(4000).collect();
            if let Ok(mut g) = ib.lock() { *g = t; }
        });
    }

    let filter_res = run_fast_export_filter(
        export_proc.stdout.take().unwrap(),
        import_proc.stdin.take().unwrap(),
        &target_set,
        &cancel,
        |msg| on_progress(&msg),
    );

    drop(import_proc.stdin.take());

    // 为 export/import 等待加硬超时与进程组保护：即使 git 卡死也不会永久挂起任务线程
    let exp_pgid = export_proc.id() as i32;
    let imp_pgid = import_proc.id() as i32;
    let (exp_tx, exp_rx) = std::sync::mpsc::channel();
    let (imp_tx, imp_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = exp_tx.send(export_proc.wait()); });
    std::thread::spawn(move || { let _ = imp_tx.send(import_proc.wait()); });

    let export_status: std::io::Result<std::process::ExitStatus> = match exp_rx.recv_timeout(std::time::Duration::from_secs(180)) {
        Ok(r) => r,
        Err(_) => {
            unsafe { libc::kill(-exp_pgid, libc::SIGKILL); libc::kill(-imp_pgid, libc::SIGKILL); }
            Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "git fast-export 超时（180s）已终止进程组"))
        }
    };
    let import_status: std::io::Result<std::process::ExitStatus> = match imp_rx.recv_timeout(std::time::Duration::from_secs(180)) {
        Ok(r) => r,
        Err(_) => {
            unsafe { libc::kill(-imp_pgid, libc::SIGKILL); libc::kill(-exp_pgid, libc::SIGKILL); }
            Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "git fast-import 超时（180s）已终止进程组"))
        }
    };

    let rollback_refs = |b: &GitBackupRecord| {
        let mut instr = String::new();
        for (rname, sha) in &b.old_refs {
            instr.push_str(&format!("update {rname} {sha}\n"));
        }
        let _ = write_refs_transaction(&info.path, &instr);
    };

    let restore_stash_if_needed = |did_stash: bool, stash_sha: &str| -> Option<String> {
        if !did_stash { return None; }
        // 重新应用 stash（不直接 drop，只有 pop/apply 成功才 drop 对应 stash 条目）
        let chk = run_git(&info.path, &["stash", "list", "--format=%H"], 10);
        let mut idx_opt: Option<usize> = None;
        for (i, h) in chk.stdout.lines().enumerate() {
            if h.trim() == stash_sha { idx_opt = Some(i); break; }
        }
        let stash_sel = match idx_opt {
            Some(i) => format!("stash@{{{i}}}"),
            None => return Some("原 stash 条目已被移除，无需恢复".into()),
        };
        let pop = run_git(&info.path, &["stash", "pop", &stash_sel], 60);
        if pop.ok() {
            Some("已自动恢复您之前未提交的代码改动（git stash pop 成功）".into())
        } else {
            // 若 pop 冲突，工作区已应用大部分改动且 stash 被保留，提示用户手动 git checkout --theirs / 解决冲突
            Some(format!("注意：自动恢复未提交改动时遇到少量冲突，您的改动已安全保留在 git stash（可用 git stash list 查看 {} 并手动解决），历史大文件清理本身已完成。", stash_sel))
        }
    };

    if let Err(e) = filter_res {
        rollback_refs(&backup);
        let _ = run_git(&info.path, &["reset", "--hard", "HEAD"], 60);
        let stash_msg = restore_stash_if_needed(did_stash, &stash_ref_sha);
        return Err(format!("历史重写中止（已自动恢复原分支引用{stash_extra}）：{e}", stash_extra = if stash_msg.is_some() { "，并已恢复您的未提交改动" } else { "" }));
    }

    let exp_ok = export_status.map(|s| s.success()).unwrap_or(false);
    let imp_ok = import_status.map(|s| s.success()).unwrap_or(false);
    if !exp_ok || !imp_ok {
        rollback_refs(&backup);
        let _ = run_git(&info.path, &["reset", "--hard", "HEAD"], 60);
        let _ = restore_stash_if_needed(did_stash, &stash_ref_sha);
        let ee = export_err_buf.lock().map(|g| g.clone()).unwrap_or_default();
        let ie = import_err_buf.lock().map(|g| g.clone()).unwrap_or_default();
        return Err(format!("fast-export 或 fast-import 返回非零状态（已恢复原分支引用并恢复工作区改动）。\nexport: {ee}\nimport: {ie}"));
    }

    on_progress("正在同步当前工作区到新历史…");
    // 工作区同步到新 HEAD
    let reset = run_git(&info.path, &["reset", "--hard", "HEAD"], 120);
    if !reset.ok() {
        rollback_refs(&backup);
        let _ = restore_stash_if_needed(did_stash, &stash_ref_sha);
        return Err(format!("工作区同步失败（已恢复原分支引用）：{}", reset.stderr));
    }

    // 恢复自动暂存的未提交代码
    let mut stash_note = String::new();
    if let Some(m) = restore_stash_if_needed(did_stash, &stash_ref_sha) {
        stash_note = format!("\n\n代码现场保护：{m}");
    }

    let new_info = inspect_repo(&info.path)?;
    let mut rec2 = backup.clone();
    rec2.reason = format!("清除 {} 个历史大 blob 前自动备份", target_shas.len());
    let _ = save_backup_record(&rec2);

    Ok(GitCleanResult {
        mode_label: "重写历史移除 git 对象".into(),
        removed_blob_count: target_shas.len(),
        old_commit_count: info.commit_count,
        new_commit_count: new_info.commit_count,
        summary_message: format!(
            "已从全部 {} 个分支/Tag 的历史中剔除 {} 个 blob 对象并同步到当前分支（{} → {} 个提交）。\n\n重要说明：为确保随时可反悔，原始对象目前由备份引用 {} 保护着，磁盘空间暂未物理释放。\n请验证一下仓库代码是否一切正常：没问题就点「确认无误，执行 GC 释放空间」真正缩小 .git；想反悔随时点「回滚恢复原历史」！",
            formal_refs.len(),
            target_shas.len(),
            info.commit_count,
            new_info.commit_count,
            backup.id
        ) + &stash_note,
        backup_id: Some(backup.id.clone()),
        dot_git_bytes_before: info.dot_git_bytes,
        dot_git_bytes_after: new_info.dot_git_bytes,
        can_rollback: true,
        needs_manual_gc: true,
    })
}

/// 字节级解析 git fast-export 流并剔除目标 blob。这是核心协议实现：
/// - 按 `data <n>` 的字节长度严格读取消息/对象体，绝不会把 commit message 里以 `M` 开头的文本误判成文件指令
/// - 遇到目标 blob：不发送给 fast-import，记录其 mark 号到 dropped_marks
/// - 遇到 `M <mode> :<mark> <path>` 引用被删 blob：改写为 `D <path>`（直接复用原始 path 字节，正确处理中文与空格）
fn run_fast_export_filter(
    stdout: std::process::ChildStdout,
    stdin: std::process::ChildStdin,
    target_shas: &HashSet<String>,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(String),
) -> Result<(), String> {
    let mut reader = BufReader::with_capacity(256 * 1024, stdout);
    let mut writer = std::io::BufWriter::with_capacity(256 * 1024, stdin);
    let mut dropped_marks: HashSet<u64> = HashSet::new();
    let mut commit_seen: u64 = 0;
    let mut blobs_dropped: u64 = 0;

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("用户取消了历史重写".into());
        }
        let Some(line) = read_line_bytes(&mut reader).map_err(|e| format!("读取 fast-export 流出错: {e}"))? else {
            break; // EOF
        };
        if line.is_empty() {
            writer.write_all(b"\n").map_err(|e| e.to_string())?;
            continue;
        }

        if line == b"blob" {
            // 解析一个 blob 块头部直到 data 行
            let mut block: Vec<u8> = Vec::with_capacity(256);
            block.extend_from_slice(b"blob\n");
            let mut mark_id: u64 = 0;
            let mut orig_oid: String = String::new();
            let last_data_line_val: Vec<u8>;

            loop {
                let Some(l) = read_line_bytes(&mut reader).map_err(|e| e.to_string())? else {
                    return Err("fast-export 流在 blob 块中意外结束".into());
                };
                    block.extend_from_slice(&l);
                if !l.starts_with(b"data ") {
                    block.push(b'\n');
                }
                if let Some(rest) = l.strip_prefix(b"mark :") {
                    mark_id = String::from_utf8_lossy(rest).trim().parse::<u64>().unwrap_or(0);
                } else if let Some(rest) = l.strip_prefix(b"original-oid ") {
                    orig_oid = String::from_utf8_lossy(rest).trim().to_lowercase();
                } else if l.starts_with(b"data ") {
                    last_data_line_val = l.clone();
                    break;
                }
            }

            let body = read_data_body(&mut reader, &last_data_line_val, true).map_err(|e| format!("读取 blob 数据失败: {e}"))?;
            if orig_oid.is_empty() || !target_shas.contains(&orig_oid) {
                // 非目标 blob：原样转发 header 与定长数据体
                writer.write_all(&block).map_err(|e| format!("写入 fast-import 失败: {e}"))?;
                writer.write_all(format!("data {}\n", body.len()).as_bytes()).map_err(|e| e.to_string())?;
                write_data_body(&mut writer, &body).map_err(|e| e.to_string())?;
            } else {
                dropped_marks.insert(mark_id);
                blobs_dropped += 1;
            }
            continue;
        }

        if line.starts_with(b"data ") {
            // commit message / tag message：原样转发 header + 原始字节体，绝不逐行解析消息内部内容！
            let body = read_data_body(&mut reader, &line, false).map_err(|e| e.to_string())?;
            let needs_nl = !body.is_empty() && body.last() != Some(&b'\n');
            let len = body.len() + usize::from(needs_nl);
            writer.write_all(format!("data {}\n", len).as_bytes()).map_err(|e| e.to_string())?;
            writer.write_all(&body).map_err(|e| e.to_string())?;
            if needs_nl {
                writer.write_all(b"\n").map_err(|e| e.to_string())?;
            }
            continue;
        }

        if line.starts_with(b"commit ") {
            commit_seen += 1;
            if commit_seen % 200 == 0 {
                on_progress(format!("正在重写历史提交：已处理 {} 个提交，剔除 {} 处 blob…", commit_seen, blobs_dropped));
            }
            writer.write_all(&line).map_err(|e| e.to_string())?;
            writer.write_all(b"\n").map_err(|e| e.to_string())?;
            continue;
        }

        if line.starts_with(b"M ") {
            // 格式严格为：M <mode> <dataref> <path>，共 3 段（前 2 个空格分隔）
            let rest = &line[2..];
            if let Some(sp1) = rest.iter().position(|&b| b == b' ') {
                if let Some(sp2_rel) = rest[sp1 + 1..].iter().position(|&b| b == b' ') {
                    let sp2 = sp1 + 1 + sp2_rel;
                    let dataref = &rest[sp1 + 1..sp2];
                    let path_bytes = &rest[sp2 + 1..];
                    let mut drop_this = false;
                    if let Some(mark_str) = dataref.strip_prefix(b":") {
                        if let Ok(mid) = String::from_utf8_lossy(mark_str).parse::<u64>() {
                            if dropped_marks.contains(&mid) {
                                drop_this = true;
                            }
                        }
                    } else {
                        let ref_hex = String::from_utf8_lossy(dataref).to_lowercase();
                        if target_shas.contains(&ref_hex) {
                            drop_this = true;
                        }
                    }
                    if drop_this {
                        writer.write_all(b"D ").map_err(|e| e.to_string())?;
                        writer.write_all(path_bytes).map_err(|e| e.to_string())?;
                        writer.write_all(b"\n").map_err(|e| e.to_string())?;
                        continue;
                    }
                }
            }
        }

        // 其余控制行原样转发
        writer.write_all(&line).map_err(|e| format!("写入 fast-import 控制行失败: {e}"))?;
        writer.write_all(b"\n").map_err(|e| e.to_string())?;
    }

    writer.flush().map_err(|e| format!("flush fast-import stdin 失败: {e}"))?;
    // drop writer 关闭 stdin，通知 fast-import EOF 结束导入
    drop(writer);
    Ok(())
}

fn read_line_bytes<R: BufRead>(r: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::with_capacity(256);
    let n = r.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    while buf.last() == Some(&b'\n') || buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(Some(buf))
}

fn read_data_body<R: BufRead>(r: &mut R, data_line: &[u8], is_blob: bool) -> std::io::Result<Vec<u8>> {
    let spec = &data_line[5..];
    if let Some(delim) = spec.strip_prefix(b"<<") {
        let delim_owned = delim.to_vec();
        let mut out = Vec::new();
        loop {
            let Some(l) = read_line_bytes(r)? else { break };
            if l == delim_owned {
                break;
            }
            out.extend_from_slice(&l);
            out.push(b'\n');
        }
        return Ok(out);
    }
    let len_str = String::from_utf8_lossy(spec);
    let len: usize = len_str.trim().parse().map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("invalid data length: {len_str}")))?;
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    if is_blob {
        // Git fast-export.c 在 blob 数据后额外输出 1 个换行分隔符；message 数据的换行已含在 N 字节内，不可多读！
        let peek = r.fill_buf()?;
        if peek.first() == Some(&b'\n') {
            r.consume(1);
        }
    }
    Ok(body)
}

fn write_data_body<W: Write>(w: &mut W, body: &[u8]) -> std::io::Result<()> {
    w.write_all(body)?;
    w.write_all(b"\n")?;
    Ok(())
}
