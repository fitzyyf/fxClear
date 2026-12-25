//! 开发依赖仓库「精细瘦身」：只清长期闲置的依赖包，绝不动正在开发项目的依赖。
//!
//! 普通清理只有「全删 m2 仓库 / 全删 Cargo 缓存」的粗暴二选一——一删下次编译重下半小时。
//! 本模块按每个具体依赖包目录内所有文件的 `max(atime, mtime)` 判断最后活跃时间：
//! - Maven (`~/.m2/repository`)：按 `<group 路径>/<artifactId>` 粒度判断——若该 artifact 下**所有版本**都已超过阈值天数未活跃，
//!   列出其下的具体旧版本目录（或整个 artifact 目录，若全闲置）；若某 artifact 部分版本活跃部分闲置，**只挑旧的闲置版本目录**，活跃版本一个不动！
//! - Cargo (`~/.cargo/registry/src/<index>/<crate>-<ver>`)：按单个 `<crate>-<ver>` 目录的最后活跃时间判断。

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepRepoKind {
    Maven,
    Cargo,
}

impl DepRepoKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Maven => "Maven 本地依赖 (~/.m2)",
            Self::Cargo => "Cargo 解压依赖缓存",
        }
    }
}

#[derive(Debug, Clone)]
pub struct IdleDepDir {
    pub path: String,          // 具体可删目录绝对路径（artifact 版本目录 或 crate 目录）
    pub group_label: String,   // 所属库名，如 org.apache.commons:commons-lang3 或 serde
    pub size_bytes: u64,
    pub last_active_ts: i64,   // 目录内最大 max(atime, mtime) 秒级时间戳
    pub idle_days: u64,
}

fn file_last_active_secs(meta: &std::fs::Metadata) -> i64 {
    let a = meta.accessed().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
    let m = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
    a.max(m)
}

/// 计算单个目录内（递归最多深度 5、最多检查 400 个文件）的最大活跃时间；并累加文件大小
fn dir_activity_and_size(dir: &Path, now_secs: i64) -> (i64, u64) {
    let mut max_ts = std::fs::metadata(dir).ok().map(|m| file_last_active_secs(&m)).unwrap_or(0).min(now_secs);
    let mut size: u64 = 0;
    let mut stack: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    let mut visited = 0usize;
    while let Some((d, depth)) = stack.pop() {
        if visited >= 400 || depth > 5 { continue; }
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                visited += 1;
                let ft = match e.file_type() { Ok(f) => f, Err(_) => continue };
                if ft.is_symlink() { continue; }
                if let Ok(md) = e.metadata() {
                    let ts = file_last_active_secs(&md).min(now_secs);
                    if ts > max_ts { max_ts = ts; }
                    if ft.is_file() { size = size.saturating_add(md.len()); }
                    else if ft.is_dir() { stack.push((e.path(), depth + 1)); }
                }
            }
        }
    }
    (max_ts, size)
}

fn collect_group_dirs_with_jar(repo_root: &Path) -> Vec<(String, PathBuf)> {
    // 找出 repository 下包含 .jar 的 <artifactId> 目录：其所有祖先到 repo_root 之间的相对路径即 group path
    let mut found = Vec::new();
    let mut stack: Vec<PathBuf> = vec![repo_root.to_path_buf()];
    let mut visited_dirs = 0usize;
    while let Some(d) = stack.pop() {
        visited_dirs += 1;
        if visited_dirs > 30000 { break; }
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut has_jar_here = false;
        let mut subdirs = Vec::new();
        for e in rd.flatten() {
            let ft = match e.file_type() { Ok(f) => f, Err(_) => continue };
            if ft.is_symlink() { continue; }
            if ft.is_file() {
                if e.file_name().to_string_lossy().ends_with(".jar") { has_jar_here = true; }
            } else if ft.is_dir() {
                subdirs.push(e.path());
            }
        }
        if has_jar_here {
            // d 通常是版本目录（如 .../commons-lang3/3.12.0），其父目录为 artifact 目录
            if let Some(art_dir) = d.parent() {
                let rel = art_dir.strip_prefix(repo_root).unwrap_or(art_dir);
                let gname = rel.to_string_lossy().replace('/', ":");
                found.push((gname, d)); // 直接以具体版本目录为原子清理单位最精准！
            }
            // 版本目录内不再向下递归（jar 内部没有别的版本）
            continue;
        }
        stack.extend(subdirs);
    }
    found
}

/// 扫描指定 Maven 仓库根目录，找出超过 min_idle_days 天未活跃的具体依赖版本目录
pub fn scan_idle_maven_repo(repo_root: &Path, min_idle_days: u64, now_secs: i64) -> Vec<IdleDepDir> {
    if !repo_root.is_dir() { return Vec::new(); }
    let cutoff = min_idle_days * 86400;
    let mut out = Vec::new();
    for (gname, ver_dir) in collect_group_dirs_with_jar(repo_root) {
        let (ts, size) = dir_activity_and_size(&ver_dir, now_secs);
        if size == 0 { continue; }
        let idle_secs = now_secs.saturating_sub(ts).max(0) as u64;
        if idle_secs >= cutoff {
            let rel_name = ver_dir.strip_prefix(repo_root).map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
            out.push(IdleDepDir {
                path: ver_dir.to_string_lossy().into_owned(),
                group_label: format!("{} ({})", gname, rel_name.rsplit('/').next().unwrap_or("")),
                size_bytes: size,
                last_active_ts: ts,
                idle_days: idle_secs / 86400,
            });
        }
    }
    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    out
}

/// 扫描 Cargo registry/src/<index>/ 下超过 min_idle_days 天未活跃的 `<crate>-<version>` 目录
pub fn scan_idle_cargo_src(src_root: &Path, min_idle_days: u64, now_secs: i64) -> Vec<IdleDepDir> {
    if !src_root.is_dir() { return Vec::new(); }
    let cutoff = min_idle_days * 86400;
    let mut out = Vec::new();
    let mut index_roots = Vec::new();
    // 若 src_root 本身直接含 crate 目录则用它，否则遍历其下的 index.crates.io-* 子目录
    if let Ok(rd) = std::fs::read_dir(src_root) {
        let entries: Vec<_> = rd.flatten().collect();
        for e in &entries {
            if e.path().is_dir() && e.file_name().to_string_lossy().starts_with("index.") {
                index_roots.push(e.path());
            }
        }
        if index_roots.is_empty() {
            index_roots.push(src_root.to_path_buf());
        }
    }

    for idx_root in index_roots {
        if let Ok(rd) = std::fs::read_dir(&idx_root) {
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_dir() { continue; }
                let (ts, size) = dir_activity_and_size(&p, now_secs);
                if size == 0 { continue; }
                let idle_secs = now_secs.saturating_sub(ts).max(0) as u64;
                if idle_secs >= cutoff {
                    out.push(IdleDepDir {
                        path: p.to_string_lossy().into_owned(),
                        group_label: e.file_name().to_string_lossy().to_string(),
                        size_bytes: size,
                        last_active_ts: ts,
                        idle_days: idle_secs / 86400,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_age(path: &Path, days_ago: i64, now_secs: i64) {
        let target_ts = now_secs - days_ago * 86400;
        let cs = std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap();
        let times = [
            libc::timespec { tv_sec: target_ts as libc::time_t, tv_nsec: 0 },
            libc::timespec { tv_sec: target_ts as libc::time_t, tv_nsec: 0 },
        ];
        unsafe { libc::utimensat(libc::AT_FDCWD, cs.as_ptr(), times.as_ptr(), 0); }
    }

    #[test]
    fn idle_maven_slim_keeps_recent_versions_and_only_flags_stale_ones() {
        let sand = std::env::temp_dir().join(format!("fxc_m2_slim_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sand);
        let repo = sand.join("repository");
        let old_v = repo.join("org/apache/commons/commons-lang3/3.8");
        let new_v = repo.join("org/apache/commons/commons-lang3/3.14.0");
        std::fs::create_dir_all(&old_v).unwrap();
        std::fs::create_dir_all(&new_v).unwrap();
        std::fs::write(old_v.join("commons-lang3-3.8.jar"), vec![1u8; 4096]).unwrap();
        std::fs::write(new_v.join("commons-lang3-3.14.0.jar"), vec![2u8; 4096]).unwrap();

        let now: i64 = 1_800_000_000;
        // 把 old_v 里文件拨到 200 天前；new_v 文件刚写（但访问它时 atime 可能为现在，为了测试确定性把 new_v 拨到 2 天前）
        set_age(&old_v.join("commons-lang3-3.8.jar"), 200, now);
        set_age(&old_v, 200, now);
        set_age(&new_v.join("commons-lang3-3.14.0.jar"), 2, now);
        set_age(&new_v, 2, now);

        let items = scan_idle_maven_repo(&repo, 90, now);
        assert_eq!(items.len(), 1, "同一库新版本活跃时绝不能把老版本和活跃版本一起清掉，实际: {:?}", items.iter().map(|i| &i.group_label).collect::<Vec<_>>());
        assert!(items[0].path.ends_with("commons-lang3/3.8"));
        assert_eq!(items[0].idle_days, 200);

        let _ = std::fs::remove_dir_all(&sand);
    }

    #[test]
    fn idle_cargo_slim_picks_only_old_crates() {
        let sand = std::env::temp_dir().join(format!("fxc_cargo_slim_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sand);
        let idx = sand.join("index.crates.io-abc123");
        let old_c = idx.join("tokio-1.0.0");
        let new_c = idx.join("serde-1.0.200");
        std::fs::create_dir_all(&old_c).unwrap();
        std::fs::create_dir_all(&new_c).unwrap();
        std::fs::write(old_c.join("lib.rs"), "old").unwrap();
        std::fs::write(new_c.join("lib.rs"), "new").unwrap();

        let now: i64 = 1_800_000_000;
        set_age(&old_c.join("lib.rs"), 150, now);
        set_age(&old_c, 150, now);
        set_age(&new_c.join("lib.rs"), 5, now);
        set_age(&new_c, 5, now);

        let items = scan_idle_cargo_src(&sand, 90, now);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].group_label, "tokio-1.0.0");

        let _ = std::fs::remove_dir_all(&sand);
    }
}
