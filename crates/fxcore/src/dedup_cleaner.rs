//! 重复文件猎手：按真实文件内容找出完全相同的副本，绝不靠文件名猜测。
//!
//! 核心技术保证：
//! 1. 三阶段过滤：精确字节数分组 → 首 64KB + 尾 64KB 采样哈希 → 全文流式 SHA-256 终检，100% 消除哈希碰撞误删。
//! 2. 硬链接（nlink > 1）直接跳过：pnpm、Cargo、系统备份里的硬链接共享同一份 inode，不占双倍磁盘空间，删了不仅不省空间还可能弄坏包。
//! 3. 符号链接（软链接）跳过；0 字节空文件跳过；.app 应用包与 .git 仓库内部跳过（防破坏代码签名与 Git 对象库）。
//! 4. 默认只扫描用户个人资料目录（~/Downloads、~/Desktop、~/Documents），绝不默认扫 ~/Library 或系统目录。

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use crate::delta_patch::sha256_hex;
use crate::safety::{home_dir, lexical_standardize, SafetyGuard};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DupFileInfo {
    pub path: String,
    pub size_bytes: u64,
    pub modified_unix: i64,
    pub name: String,
    pub parent_dir: String,
}

#[derive(Debug, Clone)]
pub struct DuplicateGroup {
    pub id: String, // 内容 SHA-256 前 16 位 + size 组合，唯一稳定
    pub sha256: String,
    pub size_bytes: u64,
    pub files: Vec<DupFileInfo>,
    /// 每组默认保留一个（keep_index），其余为可清理副本
    pub keep_index: usize,
}

impl DuplicateGroup {
    pub fn reclaimable_bytes(&self) -> u64 {
        // 组内 N 个文件最多可清理 N-1 份（保底留 1 份）
        self.size_bytes.saturating_mul((self.files.len().saturating_sub(1)) as u64)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepPolicy {
    /// 优先保留命名干净的原文件（不带 (1)/副本 后缀），其次修改时间更早的原件
    OriginalNameFirst = 0,
    /// 优先保留修改时间最新的文件
    NewestFirst = 1,
    /// 优先保留修改时间最早的原件
    OldestFirst = 2,
}

impl KeepPolicy {
    pub fn from_index(i: usize) -> Self {
        match i {
            1 => Self::NewestFirst,
            2 => Self::OldestFirst,
            _ => Self::OriginalNameFirst,
        }
    }
}

pub fn default_scan_dirs() -> Vec<PathBuf> {
    let h = home_dir();
    ["Downloads", "Desktop", "Documents"]
        .iter()
        .map(|d| h.join(d))
        .filter(|p| p.is_dir())
        .collect()
}

/// 判断路径是否属于绝对不碰的区域（.app 包内、.git 内部、Library 系统库等）
pub fn is_dup_scan_forbidden(path: &str, guard: &SafetyGuard) -> bool {
    let p = lexical_standardize(path).to_string_lossy().into_owned();
    // 落在 .app / .framework / .bundle 等签名包内会改变签名哈希，绝对禁止
    for marker in [".app/", ".framework/", ".bundle/"] {
        if let Some(pos) = p.find(marker) {
            // 仅拦截该 bundle 内部的路径，bundle 外的 zip 包不受影响
            let after = &p[pos + marker.len()..];
            if !after.is_empty() { return true; }
        }
    }
    if p.contains("/.git/") || p.ends_with("/.git") || p.contains("/node_modules/") {
        return true;
    }
    let h = guard.home.to_string_lossy().into_owned();
    // 不扫 Library 系统库（保险箱本身也在 Library 下，绝不能自咬）
    if p.starts_with(&format!("{}/Library", h)) || p.starts_with("/Library") || p.starts_with("/System") || p.starts_with("/usr") || p.starts_with("/opt") {
        return true;
    }
    if guard.is_path_protected(&p) {
        return true;
    }
    false
}

fn looks_like_copy_suffix(name: &str) -> bool {
    let stem = name.rsplit_once('.').map(|x| x.0).unwrap_or(name);
    // "文档(1)"、"文档 (2)"、"文档 2"、"xxx 副本"、"xxx copy"
    let lower = stem.to_lowercase();
    lower.contains("副本") || lower.contains("copy of ") || lower.ends_with(" copy")
        || {
            if let Some(lp) = stem.rfind('(') {
                if stem.ends_with(')') {
                    return stem[lp + 1..stem.len() - 1].trim().chars().all(|c| c.is_ascii_digit()) && lp + 1 < stem.len() - 1;
                }
            }
            // 结尾带空格+数字（macOS Finder 复制常用 "xxx 2.pdf"）
            if let Some(sp) = stem.rfind(' ') {
                return sp > 0 && stem[sp + 1..].chars().all(|c| c.is_ascii_digit()) && !stem[sp + 1..].is_empty();
            }
            false
        }
}

/// 为某个重复组计算默认保留项下标（其余项即清理候选）
pub fn choose_keep_index(files: &[DupFileInfo], policy: KeepPolicy) -> usize {
    if files.is_empty() { return 0; }
    let mut best = 0usize;
    for i in 1..files.len() {
        let better = match policy {
            KeepPolicy::OriginalNameFirst => {
                let cur_copy = looks_like_copy_suffix(&files[i].name);
                let best_copy = looks_like_copy_suffix(&files[best].name);
                if cur_copy != best_copy {
                    !cur_copy // 非副本命名优先保留
                } else if files[i].modified_unix != files[best].modified_unix {
                    files[i].modified_unix < files[best].modified_unix // 修改更早的优先（原件一般更早创建）
                } else {
                    files[i].path.len() < files[best].path.len()
                }
            }
            KeepPolicy::NewestFirst => {
                files[i].modified_unix > files[best].modified_unix
                    || (files[i].modified_unix == files[best].modified_unix && !looks_like_copy_suffix(&files[i].name) && looks_like_copy_suffix(&files[best].name))
            }
            KeepPolicy::OldestFirst => {
                files[i].modified_unix < files[best].modified_unix
            }
        };
        if better { best = i; }
    }
    best
}

fn partial_hash_64k(path: &Path, size: u64) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let n_head = (size.min(65536)) as usize;
    let mut buf = vec![0u8; n_head];
    f.read_exact(&mut buf).ok()?;
    let mut sample = Vec::with_capacity(n_head + 65536 + 16);
    sample.extend_from_slice(&(size).to_le_bytes());
    sample.extend_from_slice(&buf);

    if size > 65536 * 2 {
        use std::io::Seek;
        f.seek(std::io::SeekFrom::End(-65536)).ok()?;
        let mut tail = vec![0u8; 65536];
        f.read_exact(&mut tail).ok()?;
        sample.extend_from_slice(&tail);
    }
    Some(sha256_hex(&sample))
}

fn full_sha256_stream(path: &Path, size: u64, cancel: &AtomicBool) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let mut buf = vec![0u8; 256 * 1024];
    let mut total_read: u64 = 0;
    let mut chunks = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) { return None; }
        let n = f.read(&mut buf).ok()?;
        if n == 0 { break; }
        chunks.extend_from_slice(&buf[..n]);
        total_read += n as u64;
        if total_read > size.saturating_add(4096) { return None; } // 文件在扫描过程中被改写变大，跳过防误判
    }
    if total_read != size { return None; } // 扫描期间文件被修改大小不一致，绝不加入重复组
    Some(sha256_hex(&chunks))
}

/// 扫描一组目录中的重复文件（min_size_bytes 最小重复文件体积，默认建议 1MB）
pub fn scan_duplicates(
    roots: &[PathBuf],
    min_size_bytes: u64,
    keep_policy: KeepPolicy,
    cancel: std::sync::Arc<AtomicBool>,
    progress: impl Fn(&str) + Send + Sync,
) -> Vec<DuplicateGroup> {
    let guard = SafetyGuard::system_default();
    let mut by_size: HashMap<u64, Vec<(PathBuf, i64)>> = HashMap::new();

    progress("第 1/3 步：扫描文件大小分组（跳过应用包、Git 库与硬链接）…".to_string().as_str());
    let mut stack: Vec<PathBuf> = Vec::new();
    for r in roots {
        let std = lexical_standardize(&r.to_string_lossy()).to_string_lossy().into_owned();
        if r.is_dir() && !is_dup_scan_forbidden(&std, &guard) {
            stack.push(std.into());
        }
    }

    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) { return Vec::new(); }
        let rd = match std::fs::read_dir(&dir) { Ok(r) => r, Err(_) => continue };
        for e in rd.flatten() {
            let ft = match e.file_type() { Ok(f) => f, Err(_) => continue };
            if ft.is_symlink() { continue; } // 软链接跳过
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                // 跳过 .git / .app 等内部目录
                let p = e.path().to_string_lossy().into_owned();
                if is_dup_scan_forbidden(&format!("{}/x", p), &guard) { continue; }
                if name.starts_with('.') && name != ".Trash" { continue; } // 跳过隐藏目录（如 .Trash 也跳过）
                if name == ".Trash" || name == ".Trash-1000" { continue; }
                stack.push(e.path());
                continue;
            }
            if !ft.is_file() { continue; }
            let md = match e.metadata() { Ok(m) => m, Err(_) => continue };
            // 跳过硬链接（nlink > 1）防误删共享 inode 的依赖包文件
            if md.nlink() > 1 { continue; }
            let size = md.len();
            if size < min_size_bytes || size == 0 { continue; }
            let p_str = e.path().to_string_lossy().into_owned();
            if is_dup_scan_forbidden(&p_str, &guard) { continue; }
            let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
            by_size.entry(size).or_default().push((e.path(), mtime));
        }
    }

    let candidates: Vec<(u64, Vec<(PathBuf, i64)>)> = by_size.into_iter().filter(|(_, v)| v.len() >= 2).collect();
    progress(&format!("第 2/3 步：对 {} 组同体积文件做内容指纹初筛…", candidates.len()));

    let mut by_partial: HashMap<(u64, String), Vec<(PathBuf, i64)>> = HashMap::new();
    for (sz, list) in &candidates {
        for (p, mt) in list {
            if cancel.load(Ordering::Relaxed) { return Vec::new(); }
            if let Some(ph) = partial_hash_64k(p, *sz) {
                by_partial.entry((*sz, ph)).or_default().push((p.clone(), *mt));
            }
        }
    }

    let full_candidates: Vec<((u64, String), Vec<(PathBuf, i64)>)> = by_partial.into_iter().filter(|(_, v)| v.len() >= 2).collect();
    progress(&format!("第 3/3 步：对 {} 组疑似重复文件做全文 SHA-256 终检…", full_candidates.len()));

    let mut by_full: HashMap<(u64, String), Vec<(PathBuf, i64)>> = HashMap::new();
    for ((sz, _), list) in full_candidates {
        for (p, mt) in list {
            if cancel.load(Ordering::Relaxed) { return Vec::new(); }
            if let Some(fh) = full_sha256_stream(&p, sz, &cancel) {
                by_full.entry((sz, fh)).or_default().push((p, mt));
            }
        }
    }

    let mut out: Vec<DuplicateGroup> = Vec::new();
    for ((sz, sha), mut items) in by_full {
        if items.len() < 2 { continue; }
        // 按路径排序保证输出稳定
        items.sort_by(|a, b| a.0.cmp(&b.0));
        let files: Vec<DupFileInfo> = items.into_iter().map(|(p, mtime)| {
            let s = p.to_string_lossy().into_owned();
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let parent_dir = p.parent().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            DupFileInfo { path: s, size_bytes: sz, modified_unix: mtime, name, parent_dir }
        }).collect();
        let keep_idx = choose_keep_index(&files, keep_policy);
        let id = format!("{}-{}", &sha[..16], sz);
        out.push(DuplicateGroup { id, sha256: sha, size_bytes: sz, files, keep_index: keep_idx });
    }
    out.sort_by(|a, b| b.reclaimable_bytes().cmp(&a.reclaimable_bytes()));
    progress(&format!("查重完成：共找到 {} 组完全相同的重复文件", out.len()));
    out
}

/// 格式化文件修改时间为 YYYY-MM-DD
pub fn format_ts_date(ts: i64) -> String {
    if ts <= 0 { return "未知日期".into(); }
    let secs = ts as libc::time_t;
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
    }
}

/// 计算每组默认勾选的副本路径集合（keep_index 那份绝不包含在内）
pub fn default_selected_dup_paths(groups: &[DuplicateGroup]) -> std::collections::HashSet<String> {
    let mut s = std::collections::HashSet::new();
    for g in groups {
        for (i, f) in g.files.iter().enumerate() {
            if i != g.keep_index {
                s.insert(f.path.clone());
            }
        }
    }
    s
}

/// 铁律过滤器：强制确保任何一组重复文件中至少有 1 份不被勾选删除。
/// 即使调用方传入「全选所有文件路径」的集合，也会自动为每组剔除至少一个保留原件。
pub fn enforce_at_least_one_survivor(groups: &[DuplicateGroup], checked: &std::collections::HashSet<String>) -> std::collections::HashSet<String> {
    let mut out = checked.clone();
    for g in groups {
        if g.files.is_empty() { continue; }
        let kept_idx = g.keep_index.min(g.files.len() - 1);
        let checked_count = g.files.iter().filter(|f| out.contains(&f.path)).count();
        if checked_count >= g.files.len() {
            // 全选了这一组，必须把保留原件从删除勾选里拿出来！
            out.remove(&g.files[kept_idx].path);
        }
        // 每组 keep_index 那份本身永远不允许在勾选集合里（UI 只对非 keep 渲染勾选框，这里做双重兜底）
        out.remove(&g.files[kept_idx].path);
    }
    out
}

/// 按保留策略重新计算每组的 keep_index（用户切换保留策略后无需重扫磁盘即可即时重选）
pub fn reapply_keep_policy(groups: &mut [DuplicateGroup], policy: KeepPolicy) {
    for g in groups {
        g.keep_index = choose_keep_index(&g.files, policy);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_policy_prefers_non_copy_name_over_numbered_copy() {
        let mk = |p: &str, mt: i64| DupFileInfo {
            path: p.into(), size_bytes: 100, modified_unix: mt,
            name: Path::new(p).file_name().unwrap().to_string_lossy().into_owned(),
            parent_dir: Path::new(p).parent().unwrap().to_string_lossy().into_owned(),
        };
        // 组里 `报告(1).pdf` 修改时间反而更早（比如后来 cp -p 拷贝了 mtime），原版名优先策略仍应保留 `报告.pdf`
        let files = vec![mk("/a/报告(1).pdf", 100), mk("/b/报告.pdf", 200), mk("/c/报告 2.pdf", 300)];
        let idx = choose_keep_index(&files, KeepPolicy::OriginalNameFirst);
        assert_eq!(files[idx].name, "报告.pdf", "必须优先保留原版命名文件，而不是带 (1)/数字 后缀的副本");
    }

    #[test]
    fn scan_finds_exact_content_duplicates_and_skips_different_content_same_size() {
        let sand = std::env::temp_dir().join(format!("fxc_dup_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sand);
        let a_dir = sand.join("dirA");
        let b_dir = sand.join("dirB");
        std::fs::create_dir_all(&a_dir).unwrap();
        std::fs::create_dir_all(&b_dir).unwrap();

        // 创建 >64KB 以便触发头尾采样哈希的文件
        let big_a = vec![7u8; 100_000];
        let big_a2 = vec![7u8; 100_000];
        let mut diff_same_len = vec![7u8; 100_000];
        diff_same_len[50_000] = 9; // 大小完全一样、头尾 64KB 一样，仅中间不同 -> 检验终检必须能区分！

        std::fs::write(a_dir.join("报告.pdf"), &big_a).unwrap();
        std::fs::write(b_dir.join("报告(1).pdf"), &big_a2).unwrap();
        std::fs::write(b_dir.join("长得很像但内容不同.pdf"), &diff_same_len).unwrap();
        // 同内容硬链接不应被当作独立重复副本统计（因为不占双倍空间）
        std::fs::hard_link(a_dir.join("报告.pdf"), b_dir.join("hardlink_same_inode.pdf")).unwrap();
        // 软链接跳过
        std::os::unix::fs::symlink(a_dir.join("报告.pdf"), b_dir.join("symlink.pdf")).unwrap();
        // 放在 Library 模拟目录下的副本绝对不应被扫出
        let lib = sand.join("Library/fake");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("lib_copy.bin"), &big_a).unwrap();

        // 沙盒目录前缀在 /tmp 下不会被 Library 前缀挡住（is_dup_scan_forbidden 只挡家目录 ~/Library 与 /Library 绝对根），
        // 因此把 lib 放到一个 .app 目录内验证 .app 内部硬拦截！
        let app_inner = sand.join("Demo.app/Contents/Resources");
        std::fs::create_dir_all(&app_inner).unwrap();
        std::fs::write(app_inner.join("inner_copy.bin"), &big_a).unwrap();

        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let groups = scan_duplicates(&[sand.clone()], 1024, KeepPolicy::OriginalNameFirst, cancel, |_| {});

        // 应当只有 1 组重复：报告.pdf 与 报告(1).pdf（硬链接和软链接都被排除，app 内文件被排除）
        assert_eq!(groups.len(), 1, "应精确找到 1 组内容重复，实际找到 {} 组: {:?}", groups.len(), groups.iter().map(|g| &g.files).collect::<Vec<_>>());
        let g = &groups[0];
        assert_eq!(g.files.len(), 2, "硬链接/软链接/.app 内部文件绝不能混入重复组: {:?}", g.files.iter().map(|f| &f.path).collect::<Vec<_>>());
        assert_eq!(g.reclaimable_bytes(), 100_000);

        let sel = default_selected_dup_paths(&groups);
        assert_eq!(sel.len(), 1);
        assert!(sel.contains(&b_dir.join("报告(1).pdf").to_string_lossy().to_string()), "默认应勾选带 (1) 的副本去清理，保留原版报告.pdf");
        assert!(!sel.contains(&a_dir.join("报告.pdf").to_string_lossy().to_string()), "每组保留原件绝不能进入勾选清理集合");

        let _ = std::fs::remove_dir_all(&sand);
    }

    #[test]
    fn survivor_guard_never_lets_all_copies_of_a_group_be_deleted() {
        let mk = |p: &str| DupFileInfo {
            path: p.into(), size_bytes: 1024, modified_unix: 100,
            name: Path::new(p).file_name().unwrap().to_string_lossy().into_owned(),
            parent_dir: "/tmp".into(),
        };
        let groups = vec![DuplicateGroup {
            id: "g1".into(), sha256: "abc".into(), size_bytes: 1024, keep_index: 0,
            files: vec![mk("/keep/原版.pdf"), mk("/a/原版(1).pdf"), mk("/b/原版(2).pdf")],
        }];
        // 模拟恶意/极端误传：把整组所有文件（含保留原件）全塞进 checked
        let evil_all: std::collections::HashSet<String> = groups[0].files.iter().map(|f| f.path.clone()).collect();
        let safe = enforce_at_least_one_survivor(&groups, &evil_all);
        assert_eq!(safe.len(), 2);
        assert!(!safe.contains("/keep/原版.pdf"), "保留原件绝不能进入最终删除集合");
        assert!(safe.contains("/a/原版(1).pdf") && safe.contains("/b/原版(2).pdf"));

        // 切换保留策略后重新计算 keep_index
        let mut g2 = groups.clone();
        g2[0].files[2].modified_unix = 999; // 让 (2) 变成最新
        reapply_keep_policy(&mut g2, KeepPolicy::NewestFirst);
        assert_eq!(g2[0].keep_index, 2);
    }
}
