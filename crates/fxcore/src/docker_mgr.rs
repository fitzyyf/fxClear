use std::collections::HashSet;

use crate::fsutil;
use crate::safety::home_dir;

#[derive(Debug, Clone)]
pub struct DockerStatus {
    pub available: bool,
    pub docker_bin: String,
    pub context_name: String,
    pub local_socket: bool,
    pub engine_running: bool,
    pub df_summary: String,
    pub note: String,
}

#[derive(Debug, Clone)]
pub struct DockerImage {
    pub id: String,
    pub short_id: String,
    pub repository: String,
    pub tag: String,
    pub size_text: String,
    pub size_bytes_est: u64,
    pub in_use: bool,
}

pub fn find_docker() -> Option<String> {
    if let Some(p) = fsutil::find_executable("docker") {
        return Some(p);
    }
    let orb = home_dir().join(".orbstack/bin/docker");
    if orb.is_file() {
        return Some(orb.to_string_lossy().into_owned());
    }
    None
}

/// 安全契约（借鉴 Mole）：仅操作本机 unix socket 引擎，不自动启动停止的引擎
pub fn docker_status() -> DockerStatus {
    let Some(bin) = find_docker() else {
        return DockerStatus {
            available: false,
            docker_bin: String::new(),
            context_name: String::new(),
            local_socket: false,
            engine_running: false,
            df_summary: String::new(),
            note: "未检测到 docker 命令（未安装或未在 PATH/OrbStack 目录中）".into(),
        };
    };

    let ctx_show = fsutil::run_process(&bin, &["context", "show"], 8);
    let context_name = ctx_show.stdout.trim().to_string();
    let ctx_inspect = fsutil::run_process(&bin, &["context", "inspect"], 8);
    let local_socket = ctx_inspect.ok() && ctx_inspect.stdout.contains("\"unix://");

    let info = fsutil::run_process(&bin, &["info"], 6);
    let engine_running = info.ok();

    let mut df_summary = String::new();
    let note = if !local_socket {
        "当前 Docker context 端点不是本机 unix socket（可能指向远程主机），为保护远端环境不执行清理。".to_string()
    } else if !engine_running {
        "Docker 引擎当前未运行：本工具不会擅自启动 Docker Desktop / OrbStack，请先手动启动引擎后再清理。".to_string()
    } else {
        let df = fsutil::run_process(&bin, &["system", "df"], 15);
        df_summary = df.stdout.trim().to_string();
        "已连接本机 Docker 引擎。只有明确勾选的项目才会执行，数据卷默认永不勾选。".to_string()
    };

    DockerStatus {
        available: true,
        docker_bin: bin,
        context_name,
        local_socket,
        engine_running,
        df_summary,
        note,
    }
}

fn parse_docker_size(s: &str) -> u64 {
    // 解析形如 "1.24GB" "512.3MB" "12.4kB" "45.6GB" 的估算字节数（docker 用十进制单位）
    let t = s.trim();
    let num_end = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let val: f64 = t[..num_end].parse().unwrap_or(0.0);
    let unit = t[num_end..].trim().to_uppercase();
    let mult = if unit.starts_with('G') {
        1_000_000_000.0
    } else if unit.starts_with('M') {
        1_000_000.0
    } else if unit.starts_with('K') {
        1_000.0
    } else {
        1.0
    };
    (val * mult) as u64
}

pub fn list_docker_images(bin: &str) -> Vec<DockerImage> {
    let res = fsutil::run_process(bin, &["image", "ls", "--no-trunc", "--format", "{{.ID}}\t{{.Repository}}\t{{.Tag}}\t{{.Size}}"], 15);
    if !res.ok() {
        return Vec::new();
    }

    // 已被容器引用的镜像 ID 集合（来自 inspect .Image 的 sha256）与引用名集合（docker ps -a 的 Image 列）
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut used_refs: HashSet<String> = HashSet::new();

    let ps_q = fsutil::run_process(bin, &["ps", "-aq"], 10);
    let cids: Vec<&str> = ps_q.stdout.split_whitespace().collect();
    if !cids.is_empty() {
        let mut args: Vec<String> = vec!["inspect".into(), "--format".into(), "{{.Image}}".into()];
        for c in &cids {
            args.push((*c).to_string());
        }
        let ins = fsutil::run_process(bin, &args, 15);
        for line in ins.stdout.lines() {
            let l = line.trim().to_string();
            if !l.is_empty() {
                let norm = l.trim_start_matches("sha256:").to_string();
                used_ids.insert(norm);
            }
        }
    }
    let ps_img = fsutil::run_process(bin, &["ps", "-a", "--format", "{{.Image}}"], 10);
    for line in ps_img.stdout.lines() {
        let l = line.trim();
        if !l.is_empty() {
            used_refs.insert(l.to_string());
        }
    }

    let mut out = Vec::new();
    for line in res.stdout.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            continue;
        }
        let full_id = cols[0].to_string();
        let norm_id = full_id.trim_start_matches("sha256:").to_string();
        let short_id = if norm_id.len() >= 12 { norm_id[..12].to_string() } else { norm_id.clone() };
        let repo = cols[1].to_string();
        let tag = cols[2].to_string();
        let size_text = cols[3].to_string();
        let repo_tag = format!("{repo}:{tag}");
        let in_use = used_ids.contains(&norm_id)
            || used_refs.contains(&repo_tag)
            || (tag == "<none>" && used_refs.contains(&repo));

        out.push(DockerImage {
            id: full_id,
            short_id,
            repository: repo,
            tag,
            size_text: size_text.clone(),
            size_bytes_est: parse_docker_size(&size_text),
            in_use,
        });
    }
    // 未使用镜像排前面，方便一眼看到可清理目标；组内按大小降序
    out.sort_by(|a, b| a.in_use.cmp(&b.in_use).then(b.size_bytes_est.cmp(&a.size_bytes_est)));
    out
}

pub fn docker_cmd(bin: &str, rest: &[&str]) -> Vec<String> {
    let mut v = vec![bin.to_string()];
    for r in rest {
        v.push((*r).to_string());
    }
    v
}

pub fn builder_prune_cmd(bin: &str, until_hours: u32) -> Vec<String> {
    let filter = format!("until={until_hours}h");
    docker_cmd(bin, &["builder", "prune", "-af", "--filter", &filter])
}

pub fn rmi_cmd(bin: &str, image_id: &str) -> Vec<String> {
    // 不加 -f！Docker 自身会拒绝强删被容器引用的镜像，天然多一层保护
    docker_cmd(bin, &["rmi", image_id])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docker_size_strings() {
        assert_eq!(parse_docker_size("1GB"), 1_000_000_000);
        assert_eq!(parse_docker_size("512MB"), 512_000_000);
        assert_eq!(parse_docker_size("10.5kB"), 10_500);
    }

    #[test]
    fn rmi_never_forces_removal() {
        let c = rmi_cmd("docker", "sha256:abc");
        assert!(!c.contains(&"-f".to_string()));
        assert_eq!(c, vec!["docker", "rmi", "sha256:abc"]);
    }
}

// ==================== 多容器引擎与 Docker Context 支持（兼容 Kiri / OrbStack / Docker Desktop / Podman 等） ====================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineContext {
    pub name: String,
    pub description: String,
    pub endpoint: String,
    pub is_current: bool,
    pub engine_kind: String,       // "Kiri" / "OrbStack" / "Docker Desktop" / "Podman" / "本机 Docker" / "其他"
    pub app_path: String,          // 关联引擎 App 路径（若有）
    pub app_installed: bool,       // 关联引擎 App 是否存在
    pub socket_path: String,       // unix:// 后的路径
    pub socket_exists: bool,       // socket 文件当前是否存在
    pub is_stale: bool,            // 是否为失效/孤儿 context（引擎 App 已删除 或 指向不存在的路径）
    pub note: String,              // 给用户看的中文状态解释
}

fn unix_socket_path_from_endpoint(ep: &str) -> String {
    if let Some(rest) = ep.strip_prefix("unix://") {
        rest.to_string()
    } else {
        String::new()
    }
}

fn detect_engine_brand(name: &str, endpoint: &str, description: &str) -> (String, String) {
    let n = name.to_lowercase();
    let e = endpoint.to_lowercase();
    let d = description.to_lowercase();
    if n == "kiri" || n.starts_with("kiri-") || e.contains(".kiri") || d.contains("kiri") {
        return ("Kiri".into(), "/Applications/Kiri.app".into());
    }
    if n == "orbstack" || n.starts_with("orbstack-") || e.contains(".orbstack") || d.contains("orbstack") {
        return ("OrbStack".into(), "/Applications/OrbStack.app".into());
    }
    if n == "desktop-linux" || n == "desktop-containerd" || e.contains(".docker/run") || d.contains("docker desktop") {
        return ("Docker Desktop".into(), "/Applications/Docker.app".into());
    }
    if n.contains("podman") || e.contains("podman") {
        return ("Podman".into(), String::new());
    }
    if n == "colima" || n.starts_with("colima") || e.contains("colima") {
        return ("Colima".into(), String::new());
    }
    ("本机/自定义引擎".into(), String::new())
}

pub fn list_engine_contexts() -> Vec<EngineContext> {
    let Some(bin) = find_docker() else { return Vec::new() };
    let out = fsutil::run_process(&bin, &["context", "ls", "--format", "{{.Name}}\t{{.Current}}\t{{.DockerEndpoint}}\t{{.Description}}"], 10);
    let mut list = Vec::new();
    for line in out.stdout.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 { continue; }
        let name = cols[0].trim().to_string();
        if name.is_empty() { continue; }
        let is_current = cols[1].trim() == "true";
        let endpoint = cols[2].trim().to_string();
        let desc = cols.get(3).map(|s| s.trim()).unwrap_or("").to_string();
        let (engine_kind, app_path) = detect_engine_brand(&name, &endpoint, &desc);

        let app_installed = if app_path.is_empty() {
            true
        } else {
            std::path::Path::new(&app_path).exists()
        };
        let sock = unix_socket_path_from_endpoint(&endpoint);
        let sock_exists = !sock.is_empty() && std::path::Path::new(&sock).exists();

        // 判定失效残留 context：引擎品牌 App 明确已卸载（Kiri.app / OrbStack.app 不在），或者 socket 不存在且非当前默认运行中
        let brand_known_missing = !app_path.is_empty() && !app_installed;
        let is_stale = brand_known_missing || (sock.is_empty() && !is_current);

        let note = if brand_known_missing {
            format!("{engine_kind} 应用已卸载（{app_path} 不存在），此 context 为卸载遗留的失效配置")
        } else if !endpoint.starts_with("unix://") {
            "端点非本机 unix socket（远程连接或其他方式），清理工具不会触碰".to_string()
        } else if !sock_exists {
            if is_current { "当前选中 context，但 socket 尚未就绪（引擎未启动）".to_string() } else { "引擎当前未运行（socket 不存在）".to_string() }
        } else if is_current {
            "当前默认引擎（切换 Docker 页目标引擎不会修改系统默认 context）".to_string()
        } else {
            "已安装引擎的其他 context（可指定查看与清理）".to_string()
        };

        list.push(EngineContext {
            name,
            description: desc,
            endpoint,
            is_current,
            engine_kind,
            app_path,
            app_installed,
            socket_path: sock,
            socket_exists: sock_exists,
            is_stale,
            note,
        });
    }

    // 如果 Kiri 已安装（比如无头 brew 版 Kiri 没有创建 docker context，但 ~/.kiri/bin/kiri 存在且可执行），补一个虚拟 context 提示
    if !list.iter().any(|c| c.name == "kiri") {
        let kbin = home_dir().join(".kiri/bin/kiri");
        let ksock = home_dir().join(".kiri/run/docker.sock");
        if std::fs::symlink_metadata(&kbin).map(|m| m.file_type().is_symlink() || m.is_file()).unwrap_or(false) {
            let app_ok = std::path::Path::new("/Applications/Kiri.app").exists() || fsutil::find_executable("kiri").is_some();
            list.push(EngineContext {
                name: "kiri（独立守护进程）".into(),
                description: "检测到 ~/.kiri 但未注册 docker context".into(),
                endpoint: format!("unix://{}", ksock.display()),
                is_current: false,
                engine_kind: "Kiri".into(),
                app_path: "/Applications/Kiri.app".into(),
                app_installed: app_ok,
                socket_path: ksock.to_string_lossy().into_owned(),
                socket_exists: ksock.exists(),
                is_stale: !app_ok,
                note: if app_ok { "检测到 Kiri 目录但未在 docker context 列表中，可通过 DOCKER_HOST 指定连接" } else { "Kiri 已卸载残留目录（~/.kiri）" }.into(),
            });
        }
    }

    list.sort_by(|a, b| b.is_current.cmp(&a.is_current).then(a.is_stale.cmp(&b.is_stale)).then(a.name.cmp(&b.name)));
    list
}

/// 校验 context 名称是否安全（允许指定内置 name 或合法字符）
pub fn is_safe_context_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 80 || name == "default" {
        return false;
    }
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// 删除一个 Docker context（用官方 `docker context rm`，绝不手删 meta 文件夹）
pub fn remove_docker_context(name: &str) -> Result<String, String> {
    if !is_safe_context_name(name) {
        return Err(format!("不允许移除 context 名称 {name}（默认 context 不可删或名称含非法字符）"));
    }
    // 绝不删除当前正在使用的 context（先确认它非当前）
    let contexts = list_engine_contexts();
    if let Some(c) = contexts.iter().find(|c| c.name == name) {
        if c.is_current {
            return Err(format!("context '{name}' 是当前默认使用的引擎，请先在终端 `docker context use` 切换到其他引擎后再删除"));
        }
    }
    let bin = find_docker().ok_or("找不到 docker 命令")?;
    let r = fsutil::run_process(&bin, &["context", "rm", name], 15);
    if r.ok() {
        Ok(format!("已通过官方 docker context rm 移除残留 context「{name}」"))
    } else {
        let s = format!("{} {}", r.stderr, r.stdout);
        if s.to_lowercase().contains("not found") || s.to_lowercase().contains("no such context") {
            Ok(format!("context「{name}」已不存在，无需重复删除"))
        } else {
            Err(format!("docker context rm 失败：{}", s.trim().chars().take(200).collect::<String>()))
        }
    }
}

fn ctx_prefix(ctx: Option<&str>) -> Vec<String> {
    match ctx {
        Some(c) if !c.is_empty() && c != "default-auto" => vec!["--context".into(), c.to_string()],
        _ => Vec::new(),
    }
}

/// 指定 context 的 Docker 状态检查（绝不修改用户默认 context）
pub fn docker_status_for(context_name: Option<&str>) -> DockerStatus {
    let Some(bin) = find_docker() else {
        return DockerStatus {
            available: false, docker_bin: String::new(), context_name: context_name.unwrap_or("").into(),
            local_socket: false, engine_running: false, df_summary: String::new(),
            note: "未检测到 docker 命令".into(),
        };
    };
    let pre = ctx_prefix(context_name);
    let ep_info = if let Some(c) = context_name.filter(|c| !c.is_empty()) {
        fsutil::run_process(&bin, &["context", "inspect", c], 8)
    } else {
        fsutil::run_process(&bin, &["context", "inspect"], 8)
    };
    let local_socket = ep_info.ok() && ep_info.stdout.contains("\"unix://");
    let shown_name = context_name.unwrap_or("default").to_string();

    let mut info_args = pre.clone();
    info_args.push("info".into());
    let info_refs: Vec<&str> = info_args.iter().map(|s| s.as_str()).collect();
    let info = fsutil::run_process(&bin, &info_refs, 6);
    let engine_running = info.ok();

    let mut df_summary = String::new();
    let note = if !local_socket {
        format!("context「{shown_name}」端点不是本机 unix socket，为保护远程环境不执行任何清理。")
    } else if !engine_running {
        format!("context「{shown_name}」的 Docker 引擎当前未运行（或守护进程未响应）。本工具绝不自动启动引擎，请手动打开对应软件启动引擎后再执行在线清理；若该引擎已卸载，可使用「清理此 context 残留」。")
    } else {
        let mut df_args = pre.clone();
        df_args.extend(["system".into(), "df".into()]);
        let df_refs: Vec<&str> = df_args.iter().map(|s| s.as_str()).collect();
        let df = fsutil::run_process(&bin, &df_refs, 15);
        df_summary = df.stdout.trim().to_string();
        format!("已连接到 context「{shown_name}」的本机引擎（仅针对该 context 清理，不影响默认 context）。数据卷默认永不勾选。")
    };

    DockerStatus {
        available: true, docker_bin: bin, context_name: shown_name,
        local_socket, engine_running, df_summary, note,
    }
}

pub fn list_docker_images_for(bin: &str, context_name: Option<&str>) -> Vec<DockerImage> {
    let pre = ctx_prefix(context_name);
    let run_ctx = |args: &[&str], t: u64| -> fsutil::ProcessResult {
        let mut all: Vec<String> = pre.clone();
        all.extend(args.iter().map(|s| s.to_string()));
        let refs: Vec<&str> = all.iter().map(|s| s.as_str()).collect();
        fsutil::run_process(bin, &refs, t)
    };

    let res = run_ctx(&["image", "ls", "--no-trunc", "--format", "{{.ID}}\t{{.Repository}}\t{{.Tag}}\t{{.Size}}"], 15);
    if !res.ok() { return Vec::new(); }

    let mut used_ids: HashSet<String> = HashSet::new();
    let ps_q = run_ctx(&["ps", "-aq"], 10);
    let cids: Vec<&str> = ps_q.stdout.split_whitespace().collect();
    if !cids.is_empty() {
        let mut args: Vec<String> = vec!["inspect".into(), "--format".into(), "{{.Image}}".into()];
        for c in &cids { args.push((*c).to_string()); }
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let ins = fsutil::run_process(bin, &refs, 15);
        for line in ins.stdout.lines() {
            let l = line.trim().trim_start_matches("sha256:").to_string();
            if !l.is_empty() { used_ids.insert(l); }
        }
    }

    let mut out = Vec::new();
    for line in res.stdout.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 { continue; }
        let id = cols[0].trim().to_string();
        let norm_id = id.trim_start_matches("sha256:").to_string();
        let in_use = used_ids.contains(&norm_id) || used_ids.iter().any(|u| norm_id.starts_with(u) || u.starts_with(&norm_id[..norm_id.len().min(12)]));
        out.push(DockerImage {
            short_id: norm_id.chars().take(12).collect(),
            id,
            repository: cols[1].to_string(),
            tag: cols[2].to_string(),
            size_text: cols[3].to_string(),
            size_bytes_est: parse_docker_size(cols[3]),
            in_use,
        });
    }
    out.sort_by(|a, b| b.size_bytes_est.cmp(&a.size_bytes_est));
    out
}

/// 给 docker 命令注入 --context 参数（不修改用户默认 context，只作用于当前这一条命令）
pub fn wrap_docker_command_for(context_name: Option<&str>, mut cmd: Vec<String>) -> Vec<String> {
    let pre = ctx_prefix(context_name);
    if pre.is_empty() || cmd.is_empty() { return cmd; }
    let exe = cmd.remove(0);
    let mut out = vec![exe];
    out.extend(pre);
    out.extend(cmd);
    out
}
