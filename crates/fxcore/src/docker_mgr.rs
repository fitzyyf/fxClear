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
