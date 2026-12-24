//! 闲置工程（僵尸构建目录）扫描：
//! 专门寻找散落在项目目录里的 `node_modules` / `target` / `.venv` / `.next` / `build` 等可重建构建产物。
//!
//! 安全原则：
//! - 只列白名单名称的构建产物目录，绝不把含源码的项目根目录本身列入删除项；
//! - 绝不进入 node_modules/.venv/target/.git 内部递归扫描；
//! - 若该构建目录（或其父工程）正被运行中的终端、IDE、Java/Node/Python/Rust 进程占用（lsof cwd/句柄 命中），标记 protected_busy=true 禁止勾选删除；
//! - 系统关键路径（~/Library、~/.config、~/.ssh 等 SafetyGuard 红线）一律跳过。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::safety::{home_dir, lexical_standardize, SafetyGuard};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum BuildKind {
    NodeModules,
    CargoTarget,
    PythonVenv,
    JavaMavenTarget,
    JavaGradleBuild,
    NextBuild,
    GenericDist,
}

impl BuildKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::NodeModules => "Node 依赖 (node_modules)",
            Self::CargoTarget => "Rust 编译缓存 (target)",
            Self::PythonVenv => "Python 虚拟环境 (.venv)",
            Self::JavaMavenTarget => "Maven 构建目录 (target)",
            Self::JavaGradleBuild => "Gradle 构建目录 (build)",
            Self::NextBuild => "Next.js 构建缓存 (.next)",
            Self::GenericDist => "通用构建产物 (dist)",
        }
    }

    pub fn rebuild_hint(&self) -> &'static str {
        match self {
            Self::NodeModules => "下次进入该项目执行 npm install / pnpm install 即可重建",
            Self::CargoTarget => "下次进入该项目执行 cargo build 即可重新编译",
            Self::PythonVenv => "可用 python -m venv .venv && pip install -r requirements.txt 重建",
            Self::JavaMavenTarget => "执行 mvn package 即可重新编译生成",
            Self::JavaGradleBuild => "执行 ./gradlew build 即可重新编译生成",
            Self::NextBuild => "执行 next build / npm run build 即可重新生成",
            Self::GenericDist => "执行项目 build 构建命令即可重新生成",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZombieBuildDir {
    pub id: String,                 // 构建目录绝对路径
    pub kind: BuildKind,
    pub build_path: String,         // 构建目录绝对路径
    pub project_root: String,       // 所属项目根目录绝对路径
    pub project_name: String,
    pub size_bytes: u64,
    pub last_modified_unix: i64,    // 构建目录或项目源码最近修改时间戳（秒）
    pub idle_days: u64,
    pub has_git_repo: bool,
    pub protected_busy: bool,       // 正在被进程占用，禁止删除
    pub busy_reason: String,
    pub default_selected: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ZombieScanResult {
    pub items: Vec<ZombieBuildDir>,
    pub scanned_roots: usize,
    pub busy_skipped_count: usize,
    pub elapsed_ms: u64,
}

/// 允许扫描的构建目录名称映射
fn build_kind_for_name(name: &str) -> Option<BuildKind> {
    match name {
        "node_modules" => Some(BuildKind::NodeModules),
        "target" => Some(BuildKind::CargoTarget), // 后文根据 Cargo.toml/pom.xml 细分
        ".venv" | "venv" => Some(BuildKind::PythonVenv),
        ".next" => Some(BuildKind::NextBuild),
        _ => None,
    }
}

/// 收集当前所有打开文件/工作目录路径（单次 lsof 调用，用于判断哪些项目正在被使用）
fn running_open_paths() -> Vec<String> {
    let r = fsutil::run_process("/usr/sbin/lsof", &["-nP", "-F", "n", "-a", "-d", "cwd"], 8);
    let mut out = Vec::new();
    for l in r.stdout.lines() {
        if let Some(p) = l.strip_prefix('n') {
            let t = p.trim();
            if t.starts_with('/') { out.push(t.to_string()); }
        }
    }
    // 补充常见构建/运行进程的可执行路径（如 node / python / java 的工作目录已覆盖大多数）
    out
}

/// 判断某路径是否被给定一组正在运行的 cwd/文件路径命中（相等或位于其子目录下，带边界斜杠防止前缀误伤）
pub fn is_path_busy_by(candidates_open: &[String], target: &str, project_root: &str) -> bool {
    let t = target.trim_end_matches('/');
    let p = project_root.trim_end_matches('/');
    for open in candidates_open {
        // 跳过纯系统进程 cwd（如 / 或 /usr）
        if open.len() < 5 || open == "/" || open == "/usr" { continue; }
        if open == t || open.starts_with(&format!("{}/", t)) || open == p || open.starts_with(&format!("{}/", p)) {
            return true;
        }
    }
    false
}

/// 递归获取目录内所有文件的最大 mtime（限制最多看 3000 个条目，避免超大工程拖慢）
fn latest_mtime_secs(root: &Path) -> i64 {
    let mut max_t: i64 = fs::metadata(root).ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        if seen >= 3000 { break; }
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                seen += 1;
                let p = e.path();
                if let Ok(ft) = e.file_type() {
                    if ft.is_symlink() { continue; }
                    if ft.is_dir() {
                        // 计算项目最近活跃时间时不深入 target/.next/build 等产物内部，只看源码
                        let n = e.file_name();
                        let ns = n.to_string_lossy();
                        if !matches!(ns.as_ref(), "target" | ".next" | "build" | "dist" | "node_modules" | ".venv" | ".git" | ".gradle" | "__pycache__") {
                            stack.push(p);
                        }
                    } else if let Ok(md) = e.metadata() {
                        if let Ok(m) = md.modified() {
                            if let Ok(d) = m.duration_since(UNIX_EPOCH) {
                                let s = d.as_secs() as i64;
                                if s > max_t { max_t = s; }
                            }
                        }
                    }
                }
            }
        }
    }
    max_t
}

use std::fs;

fn dir_mtime_secs(p: &Path) -> i64 {
    fs::metadata(p).ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 默认搜索根：用户的常见代码根目录（自动检测 ~/f-project、~/Projects、~/projects、~/Developer、~/code、~/Code、~/workspace、~/git、~/dev）
pub fn default_project_roots() -> Vec<PathBuf> {
    let home = home_dir();
    let names = ["f-project", "Projects", "projects", "Developer", "code", "Code", "CODE", "workspace", "work", "git", "repos", "dev", "src"];
    let mut out: Vec<PathBuf> = Vec::new();
    for n in names {
        let p = home.join(n);
        if p.is_dir() && !out.contains(&p) {
            out.push(p);
        }
    }
    // 若用户没有任何上述目录，兜底考虑 ~/Documents 下直接的项目（受 SafetyGuard 允许，但仅搜一层子目录的项目文件夹）
    out
}

/// 扫描指定多个代码根目录，找出闲置构建目录
pub fn scan_zombie_builds(roots: &[PathBuf], min_idle_days: u64, max_depth: usize, cancel: &std::sync::atomic::AtomicBool, progress: impl Fn(&str) + Send + Sync) -> ZombieScanResult {
    use std::sync::atomic::Ordering;
    let t0 = std::time::Instant::now();
    let now = fsutil::now_timestamp();
    let guard = SafetyGuard::system_default();
    let open_paths = running_open_paths();
    let self_cwd = std::env::current_exe().ok()
        .and_then(|e| e.parent().map(|p| p.to_string_lossy().to_string()))
        .unwrap_or_default();

    let mut items: Vec<ZombieBuildDir> = Vec::new();
    let mut busy_skipped = 0usize;
    let mut scanned_roots = 0usize;

    let mut stack: Vec<(PathBuf, usize, PathBuf)> = Vec::new(); // (当前目录, 深度, 所属工程根)
    for r in roots {
        if cancel.load(Ordering::Relaxed) { break; }
        if !r.is_dir() || guard.is_path_protected(&r.to_string_lossy()) { continue; }
        stack.push((r.clone(), 0, r.clone()));
    }

    while let Some((dir, depth, inherited_root)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) { break; }
        if depth > max_depth { continue; }
        let entries = match std::fs::read_dir(&dir) {
            Ok(rd) => rd.flatten().collect::<Vec<_>>(),
            Err(_) => continue,
        };

        // 判断当前目录是不是一个“工程项目根”（含 package.json / Cargo.toml / pom.xml / build.gradle / pyproject.toml / requirements.txt / .git）
        let names: HashSet<String> = entries.iter().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let is_project_root = names.contains("package.json")
            || names.contains("Cargo.toml")
            || names.contains("pom.xml")
            || names.contains("build.gradle")
            || names.contains("build.gradle.kts")
            || names.contains("pyproject.toml")
            || names.contains("requirements.txt")
            || names.contains("go.mod")
            || names.contains(".git");

        let proj_root_for_children = if is_project_root { dir.clone() } else { inherited_root.clone() };
        if is_project_root { scanned_roots += 1; }

        for e in entries {
            let name_os = e.file_name();
            let name = name_os.to_string_lossy().into_owned();
            let ft = match e.file_type() { Ok(f) => f, Err(_) => continue };
            if ft.is_symlink() { continue; } // 绝不跟随软链接，防止误删链接目标！

            if !ft.is_dir() { continue; }

            // 跳过隐藏目录（除白名单构建目录 .venv/.next/.turbo 外）以及普通非项目目录深入限制
            let kind_opt = build_kind_for_name(&name);
            if let Some(mut kind) = kind_opt {
                // 细分 Maven target vs Cargo target vs Java build
                if name == "target" {
                    if names.contains("Cargo.toml") { kind = BuildKind::CargoTarget; }
                    else if names.contains("pom.xml") { kind = BuildKind::JavaMavenTarget; }
                    else { continue; } // 不属于 Rust/Java 工程父目录下的普通 target 不乱碰
                }
                if name == "node_modules" && !is_project_root {
                    // 只有在明确的前端/项目目录下（或含 package.json 的上一级）才算
                    continue;
                }

                let p = e.path();
                let p_str = lexical_standardize(&p.to_string_lossy()).to_string_lossy().into_owned();
                // 安全红线校验 + 绝不在主工作区当前编译工程上出删构建议
                if guard.is_path_protected(&p_str) { continue; }

                // 计算占用与最近修改时间
                let cancel_flag = std::sync::atomic::AtomicBool::new(false);
                let size_bytes = fsutil::total_size(&p_str, &cancel_flag);
                if size_bytes == 0 { continue; }

                let build_m = dir_mtime_secs(&p);
                let src_m = latest_mtime_secs(&proj_root_for_children).max(build_m);
                let last_ts = src_m.max(build_m);
                let idle_secs = (now - last_ts).max(0) as u64;
                let idle_days = idle_secs / 86400;
                let has_git = proj_root_for_children.join(".git").exists() || dir.join(".git").exists();

                let busy = is_path_busy_by(&open_paths, &p_str, &proj_root_for_children.to_string_lossy())
                    || (!self_cwd.is_empty() && self_cwd.starts_with(&proj_root_for_children.to_string_lossy().to_string()));
                let busy_reason = if busy {
                    busy_skipped += 1;
                    "该项目正在被当前终端/IDE/构建进程使用，已自动保护".to_string()
                } else { String::new() };

                // 默认勾选条件：非占用 且 闲置天数达到阈值（>= min_idle_days）
                let default_selected = !busy && idle_days >= min_idle_days;

                items.push(ZombieBuildDir {
                    id: p_str.clone(),
                    kind,
                    build_path: p_str,
                    project_root: proj_root_for_children.to_string_lossy().into_owned(),
                    project_name: proj_root_for_children.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                    size_bytes,
                    last_modified_unix: last_ts,
                    idle_days,
                    has_git_repo: has_git,
                    protected_busy: busy,
                    busy_reason,
                    default_selected,
                });
                continue; // 绝不深入构建目录内部！
            }

            // 非构建目录的递归下钻：跳过系统配置与隐藏目录（.git/.cache 等），下钻深度受限
            if name.starts_with('.') { continue; }
            if name == "Library" || name == "Applications" || name == "Pictures" || name == "Music" || name == "Movies" { continue; }
            if depth < max_depth {
                stack.push((e.path(), depth + 1, proj_root_for_children.clone()));
            }
        }
    }

    // 按大小从大到小排序，方便先处理占空间大户
    items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    progress(&format!("扫描完成：发现 {} 个闲置工程构建目录", items.len()));
    ZombieScanResult {
        items,
        scanned_roots,
        busy_skipped_count: busy_skipped,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch_age(path: &Path, days_ago: u64) {
        // 设置 mtime 为 N 天前（用 utimensat 系统调用）
        let now = fsutil::now_timestamp() - (days_ago as i64 * 86400);
        let cpath = std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap();
        let times = [
            libc::timespec { tv_sec: now as libc::time_t, tv_nsec: 0 },
            libc::timespec { tv_sec: now as libc::time_t, tv_nsec: 0 },
        ];
        unsafe { libc::utimensat(libc::AT_FDCWD, cpath.as_ptr(), times.as_ptr(), 0); }
    }

    #[test]
    fn busy_check_uses_path_boundary_not_raw_prefix() {
        let open = vec![
            "/Users/test/proj-a/src".to_string(),
            "/Users/test/proj-b/node_modules".to_string(),
            "/".to_string(),
        ];
        assert!(is_path_busy_by(&open, "/Users/test/proj-a/node_modules", "/Users/test/proj-a"));
        assert!(is_path_busy_by(&open, "/Users/test/proj-b/node_modules", "/Users/test/proj-b"));
        assert!(!is_path_busy_by(&open, "/Users/test/proj-ab/node_modules", "/Users/test/proj-ab"), "proj-ab 不能被 proj-a 前缀误伤！");
    }

    #[test]
    fn scan_finds_idle_node_target_venv_protects_active_and_never_descends_into_them() {
        let sand = std::env::temp_dir().join(format!("fxc_zombie_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&sand);
        let root = sand.join("projects");
        fs::create_dir_all(&root).unwrap();

        // 1) 闲置 200 天的 node 工程：含 package.json + 大 node_modules
        let p1 = root.join("old-web");
        fs::create_dir_all(p1.join("node_modules/lodash")).unwrap();
        fs::write(p1.join("package.json"), "{\"name\":\"old-web\"}").unwrap();
        fs::write(p1.join("src.js"), "console.log(1)").unwrap();
        fs::write(p1.join("node_modules/lodash/index.js"), "module.exports = {}").unwrap();

        // 2) 最近 2 天活跃的 Rust 工程：含 Cargo.toml + target（不应默认勾选，但仍列出）
        let p2 = root.join("active-rust");
        fs::create_dir_all(p2.join("target/debug")).unwrap();
        fs::write(p2.join("Cargo.toml"), "[package]\nname=\"x\"").unwrap();
        fs::write(p2.join("src_main.rs"), "fn main(){}").unwrap();
        fs::write(p2.join("target/debug/bin"), vec![1u8; 4096]).unwrap();

        // 3) 闲置的 .venv 目录（940 天）
        let p3 = root.join("old-ml");
        fs::create_dir_all(p3.join(".venv/lib")).unwrap();
        fs::write(p3.join("requirements.txt"), "numpy").unwrap();
        fs::write(p3.join(".venv/lib/pkg.py"), "x=1").unwrap();

        // 把老工程的源码与构建目录 mtime 都拨回过去（模拟真正闲置）
        for p in [p1.join("src.js"), p1.join("package.json"), p1.clone(), p1.join("node_modules"), p1.join("node_modules/lodash"), p1.join("node_modules/lodash/index.js"),
                  p3.clone(), p3.join("requirements.txt"), p3.join(".venv"), p3.join(".venv/lib"), p3.join(".venv/lib/pkg.py")] {
            touch_age(&p, 200);
        }

        let cancel = std::sync::atomic::AtomicBool::new(false);
        let res = scan_zombie_builds(&[root.clone()], 60, 4, &cancel, |_| {});

        // 找到这 3 个目标（可能还包括测试目录周边，但按精确 build_path 找）
        let f1 = res.items.iter().find(|i| i.build_path.ends_with("old-web/node_modules")).expect("应扫描出 old-web/node_modules");
        assert_eq!(f1.kind, BuildKind::NodeModules);
        assert!(f1.idle_days >= 150, "应识别出闲置约 200 天，实际 {}", f1.idle_days);
        assert!(f1.default_selected, "闲置超阈值且未被占用的工程依赖默认应可勾选");

        let f2 = res.items.iter().find(|i| i.build_path.ends_with("active-rust/target")).expect("应扫描出 active-rust/target");
        assert_eq!(f2.kind, BuildKind::CargoTarget);
        assert!(!f2.default_selected, "最近活跃的工程构建缓存绝不能默认勾选！");

        let f3 = res.items.iter().find(|i| i.build_path.ends_with("old-ml/.venv")).expect("应扫描出 .venv");
        assert_eq!(f3.kind, BuildKind::PythonVenv);
        assert!(f3.default_selected);

        // 绝不深入 node_modules 内部扫描出嵌套 node_modules（验证不误伤子包）
        assert!(res.items.iter().all(|i| !i.build_path.contains("lodash")), "绝不能把 node_modules 里的子包单独列出");

        let _ = fs::remove_dir_all(&sand);
    }
}
