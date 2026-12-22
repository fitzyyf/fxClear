use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use fxcore::git_cleaner::{
    execute_head_removal, execute_history_rewrite, finalize_git_gc, inspect_repo,
    rollback_git_backup, scan_large_blobs,
};

fn run_git(repo: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("/usr/bin/git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("git 命令启动失败");
    assert!(out.status.success(), "git {:?} 失败:\n{}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_random_blob_seed(path: &Path, size: usize, mut state: u64) {
    let mut data = vec![0u8; size];
    for b in &mut data {
        // LCG 伪随机保证压缩率接近 1（真实大文件不可压缩体积特征）
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *b = (state >> 32) as u8;
    }
    fs::write(path, data).unwrap();
}

fn write_random_blob(path: &Path, size: usize) {
    write_random_blob_seed(path, size, 0x9E3779B97F4A7C15);
}

fn make_test_repo(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let base = std::env::temp_dir().join(format!("fx-git-test-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&base).unwrap();
    run_git(&base, &["init", "-q", "-b", "main"]);
    run_git(&base, &["config", "user.email", "fxtest@example.com"]);
    run_git(&base, &["config", "user.name", "Fx Tester"]);

    // commit 1：一个小文件 + 11MB 不可压缩中文名大文件
    fs::write(base.join("README.md"), "# demo repo\n").unwrap();
    write_random_blob(&base.join("视频 素材大文件.mp4"), 11 * 1024 * 1024);
    run_git(&base, &["add", "."]);
    run_git(&base, &["commit", "-qm", "feat: 初始提交含大文件"]);

    // 分支 feature/other，同样继承大文件
    run_git(&base, &["branch", "feature/test"]);
    run_git(&base, &["tag", "v1.0"]);

    // commit 2：commit message 里故意包含伪造的 M 指令与空行，测试协议解析器不吃 message 内部的假指令
    fs::write(base.join("src.txt"), "hello world\n").unwrap();
    run_git(&base, &["add", "src.txt"]);
    run_git(&base, &["commit", "-qm", "fix: 修改文件\n\nM 100644 :999 fake-path-inside-commit-message\nD src.txt"]);

    // commit 3：把大文件从当前工作区删掉并提交（模拟用户已 rm 但历史里还有）
    run_git(&base, &["rm", "-q", "视频 素材大文件.mp4"]);
    run_git(&base, &["commit", "-qm", "chore: 尝试删除大文件（但 git 对象还在）"]);

    base
}

#[test]
fn scan_finds_historical_blob_even_after_worktree_rm() {
    let repo = make_test_repo("scan");
    let info = inspect_repo(&repo.to_string_lossy()).expect("inspect ok");
    assert_eq!(info.branch, "main");
    assert!(!info.is_dirty, "干净提交后 is_dirty 必须为 false");
    assert_eq!(info.commit_count, 3);

    let cancel = Arc::new(AtomicBool::new(false));
    let (_, blobs) = scan_large_blobs(&repo.to_string_lossy(), 10 * 1024 * 1024, cancel, |_| {}).expect("scan ok");
    assert_eq!(blobs.len(), 1, "应恰好找到 1 个 >=10MB 的 blob 对象: {:?}", blobs.iter().map(|b| (&b.sha, b.size_bytes, &b.paths)).collect::<Vec<_>>());
    let b = &blobs[0];
    assert_eq!(b.size_bytes, 11 * 1024 * 1024);
    assert!(b.paths.iter().any(|p| p == "视频 素材大文件.mp4"), "中文路径应原样识别不被转义: {:?}", b.paths);
    assert!(!b.in_head, "commit 3 已经把它 rm 了，所以 in_head 应为 false");

    fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn history_rewrite_removes_blob_from_objects_and_supports_rollback_and_gc() {
    let repo = make_test_repo("rewrite");
    let repo_str = repo.to_string_lossy().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let (_, blobs) = scan_large_blobs(&repo_str, 10 * 1024 * 1024, Arc::clone(&cancel), |_| {}).unwrap();
    assert_eq!(blobs.len(), 1);
    let target_sha = blobs[0].sha.clone();

    // 1) 验证工作区脏时安全拒绝历史改写！
    fs::write(repo.join("uncommitted.txt"), "dirty work").unwrap();
    let dirty_err = execute_history_rewrite(&repo_str, std::slice::from_ref(&target_sha), Arc::clone(&cancel), |_| {}).unwrap_err();
    assert!(dirty_err.contains("未提交") || dirty_err.contains("工作区"), "脏工作区必须拒绝改写: {dirty_err}");
    let _ = fs::remove_file(repo.join("uncommitted.txt"));

    let main_before = run_git(&repo, &["rev-parse", "refs/heads/main"]);
    let feat_before = run_git(&repo, &["rev-parse", "refs/heads/feature/test"]);

    // 2) 执行历史重写
    let res = execute_history_rewrite(&repo_str, std::slice::from_ref(&target_sha), Arc::clone(&cancel), |_| {}).unwrap();
    assert!(res.can_rollback && res.needs_manual_gc);
    assert!(res.backup_id.is_some());

    // 检查 commit message 里的伪 M 指令完整保留，分支结构未丢
    let log_main = run_git(&repo, &["log", "--format=%B%x00", "main"]);
    assert!(log_main.contains("M 100644 :999 fake-path-inside-commit-message"), "commit message 正文必须原样保留不被解析为指令！");
    assert!(log_main.contains("尝试删除大文件"));
    assert_ne!(run_git(&repo, &["rev-parse", "refs/heads/main"]), main_before, "main 分支已被重写");
    assert_ne!(run_git(&repo, &["rev-parse", "refs/heads/feature/test"]), feat_before, "feature 分支也应被重写");

    // 正式 refs（--branches --tags）可达对象里不再包含目标 blob
    // 只取正式分支与正式 tag（排除 refs/tags/fxclear-backup-* 备份标签）核对可达性
    let refs_str = run_git(&repo, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/tags"]);
    let formal: Vec<&str> = refs_str.lines().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.starts_with("refs/tags/fxclear-backup")).collect();
    let mut cmd_args = vec!["rev-list", "--objects"];
    cmd_args.extend(formal.iter().copied());
    let reachable = run_git(&repo, &cmd_args);
    assert!(!reachable.contains(&target_sha), "正式分支/tag 历史中仍能找到目标 blob sha！（备份引用单独持有旧对象是预期行为）");

    // 3) 回滚：必须能精确恢复 main 与 feature 分支到原 sha
    let backup_id = res.backup_id.unwrap();
    let rb = rollback_git_backup(&backup_id).expect("rollback ok");
    assert!(rb.summary_message.contains("还原"));
    assert_eq!(run_git(&repo, &["rev-parse", "refs/heads/main"]), main_before, "回滚后 main sha 必须完全复原");
    assert_eq!(run_git(&repo, &["rev-parse", "refs/heads/feature/test"]), feat_before, "回滚后 feature sha 必须完全复原");
    assert_eq!(run_git(&repo, &["rev-parse", "v1.0"]), run_git(&repo, &["rev-parse", "v1.0^{commit}"]), "tag 依然有效");

    // 4) 再重写一次并做最终 GC 真正物理释放空间
    let res2 = execute_history_rewrite(&repo_str, std::slice::from_ref(&target_sha), Arc::clone(&cancel), |_| {}).unwrap();
    let bid2 = res2.backup_id.unwrap();
    let size_before = fxcore::fsutil::total_size(&repo.join(".git").to_string_lossy(), &AtomicBool::new(false));
    let (rep_old, size_after) = finalize_git_gc(&bid2).expect("finalize gc ok");
    assert!(size_after + 5 * 1024 * 1024 < size_before || size_after + 5 * 1024 * 1024 < rep_old,
        "GC 后 .git 目录应至少缩小 5MB：before={} after={} record_old={}", size_before, size_after, rep_old);

    // 已 GC 后 blob 对象必须从对象库彻底消失！
    let cat_e = std::process::Command::new("/usr/bin/git")
        .arg("-C").arg(&repo).arg("cat-file").arg("-e").arg(&target_sha)
        .output().unwrap();
    assert!(!cat_e.status.success(), "GC 之后 blob 对象竟然还能 cat-file 读到，说明未物理清除！");

    // GC 后 git fsck 完整性校验必须无错误
    let fsck = std::process::Command::new("/usr/bin/git").arg("-C").arg(&repo).arg("fsck").output().unwrap();
    assert!(fsck.status.success(), "git fsck 校验失败: {}", String::from_utf8_lossy(&fsck.stderr));

    // 已 GC 记录不允许回滚
    assert!(rollback_git_backup(&bid2).is_err(), "已 GC 批次不应允许回滚");

    fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn head_removal_commits_only_target_paths() {
    let repo = make_test_repo("head");
    let repo_str = repo.to_string_lossy().to_string();
    // 再造一个大文件放在 HEAD 中
    write_random_blob_seed(&repo.join("keep-but-untrack.zip"), 11 * 1024 * 1024, 123456789);
    run_git(&repo, &["add", "keep-but-untrack.zip"]);
    run_git(&repo, &["commit", "-qm", "add zip"]);

    // 加一个其他未暂存修改，验证不会被带进 commit
    fs::write(repo.join("README.md"), "user's unstaged edit\n").unwrap();

    let cancel = Arc::new(AtomicBool::new(false));
    let (_, blobs) = scan_large_blobs(&repo_str, 10 * 1024 * 1024, Arc::clone(&cancel), |_| {}).unwrap();
    let target: Vec<_> = blobs.into_iter().filter(|b| b.in_head && b.head_path == "keep-but-untrack.zip").collect();
    assert_eq!(target.len(), 1);

    let res = execute_head_removal(&repo_str, &target, false, true, Arc::clone(&cancel)).expect("head removal ok");
    assert_eq!(res.removed_blob_count, 1);
    assert!(repo.join("keep-but-untrack.zip").exists(), "also_delete_from_disk=false 时磁盘文件应保留");
    assert!(!run_git(&repo, &["ls-files", "keep-but-untrack.zip"]).contains("keep-but-untrack.zip"), "git 索引中不应再跟踪它");

    let show = run_git(&repo, &["show", "--name-only", "--format=", "HEAD"]);
    assert!(show.contains("keep-but-untrack.zip"));
    assert!(!show.contains("README.md"), "partial commit 绝不能把用户 README 的未暂存修改带进来！");
    assert!(fs::read_to_string(repo.join("README.md")).unwrap().contains("user's unstaged edit"));

    fs::remove_dir_all(&repo).unwrap();
}
