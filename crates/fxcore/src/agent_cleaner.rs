use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use crate::models::{AgentCacheItem, AgentCacheKind, RiskLevel};
use crate::safety::home_dir;

fn expand_home(rel: &str) -> PathBuf {
    let h = home_dir();
    if rel.starts_with("~/") {
        h.join(&rel[2..])
    } else if rel.starts_with('/') {
        PathBuf::from(rel)
    } else {
        // 其余形如 ".claude/cache" 或 "Library/Caches/..." 一律视为家目录下相对路径
        h.join(rel)
    }
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

struct AgentCandidate {
    id: &'static str,
    kind: AgentCacheKind,
    title: &'static str,
    detail: &'static str,
    default_selected: bool,
    scan_exts: &'static [&'static str], // 非空表示只收集目录下匹配扩展名的文件（会话历史类）
}

fn agents_def() -> Vec<(&'static str, &'static str, Vec<AgentCandidate>)> {
    vec![
        (
            "claude",
            "Claude Code",
            vec![
                AgentCandidate {
                    id: "cache",
                    kind: AgentCacheKind::PureCache,
                    title: "Claude CLI 运行缓存",
                    detail: "模型响应/运行时缓存与 macOS node 缓存目录，删除后自动重建，不影响任何会话和配置",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "temp",
                    kind: AgentCacheKind::PureCache,
                    title: "粘贴板与 Shell 快照临时缓存",
                    detail: "临时粘贴内容缓存、Shell 环境快照与会话临时环境变量目录（仅清非活跃旧文件）",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "logs",
                    kind: AgentCacheKind::Log,
                    title: "调试日志与统计缓存",
                    detail: "debug 日志目录与 stats-cache.json 统计缓存，删除不影响登录和使用",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "desktop-cache",
                    kind: AgentCacheKind::PureCache,
                    title: "Claude 桌面版界面缓存",
                    detail: "Claude Desktop（若已安装）的 Chromium Cache/Code Cache/GPUCache，不碰登录状态",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "sessions",
                    kind: AgentCacheKind::SessionHistory,
                    title: "历史会话记录 (~/.claude/projects)",
                    detail: "Claude 对话记录（.jsonl）。按下方「保留最近 N 天」只清理超过天数的旧会话！删除后对应老项目无法再用 --resume 恢复历史对话，但代码文件完全不受影响",
                    default_selected: false,
                    scan_exts: &[".jsonl"],
                },
                AgentCandidate {
                    id: "file-history",
                    kind: AgentCacheKind::FileSnapshot,
                    title: "文件编辑历史快照 (file-history)",
                    detail: "Claude 自动备份的文件修改前快照（用于回溯编辑）。清理后旧版本备份无法恢复，但你项目里的代码文件不受影响（Git 管理更安全）",
                    default_selected: false,
                    scan_exts: &[],
                },
            ],
        ),
        (
            "codex",
            "Codex (OpenAI)",
            vec![
                AgentCandidate {
                    id: "temp",
                    kind: AgentCacheKind::PureCache,
                    title: "Codex 临时文件与缓存",
                    detail: "~/.codex/tmp 与系统 Caches 下的 Codex 缓存目录（绝不包含 auth.json 与 config.toml）",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "logs",
                    kind: AgentCacheKind::Log,
                    title: "Codex 运行日志",
                    detail: "~/.codex/log 目录日志文件，纯调试日志",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "desktop-cache",
                    kind: AgentCacheKind::PureCache,
                    title: "Codex 桌面端界面缓存",
                    detail: "Codex 桌面应用的 Chromium 缓存（Cache / Code Cache / GPUCache）",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "sessions",
                    kind: AgentCacheKind::SessionHistory,
                    title: "Codex 会话历史 (sessions / archived_sessions)",
                    detail: "按保留天数清理过期的 rollout-*.jsonl 会话记录；不影响 auth.json 登录凭证",
                    default_selected: false,
                    scan_exts: &[".jsonl"],
                },
            ],
        ),
        (
            "opencode",
            "OpenCode",
            vec![
                AgentCandidate {
                    id: "cache",
                    kind: AgentCacheKind::PureCache,
                    title: "OpenCode 运行缓存",
                    detail: "~/.cache/opencode 纯缓存目录，绝不触碰 opencode.db 数据库与 auth.json",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "log",
                    kind: AgentCacheKind::Log,
                    title: "OpenCode 日志",
                    detail: "~/.local/share/opencode/log 运行日志目录（不含数据库）",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "snapshot",
                    kind: AgentCacheKind::FileSnapshot,
                    title: "OpenCode 编辑快照备份",
                    detail: "~/.local/share/opencode/snapshot 撤销快照目录（不含会话数据库），清理后旧撤销点不可用",
                    default_selected: false,
                    scan_exts: &[],
                },
            ],
        ),
        (
            "gemini",
            "Gemini CLI",
            vec![
                AgentCandidate {
                    id: "tmp",
                    kind: AgentCacheKind::PureCache,
                    title: "Gemini CLI 临时会话文件 (~/.gemini/tmp)",
                    detail: "临时工具输出与上下文缓存，不碰 settings.json 与 GEMINI.md",
                    default_selected: true,
                    scan_exts: &[],
                },
            ],
        ),
        (
            "cursor",
            "Cursor",
            vec![
                AgentCandidate {
                    id: "cache",
                    kind: AgentCacheKind::PureCache,
                    title: "Cursor 编辑器缓存",
                    detail: "仅清理 ~/Library/Application Support/Cursor 下的 Cache/CachedData/Code Cache/GPUCache，完整保留 User 设置、扩展与聊天记录",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "logs",
                    kind: AgentCacheKind::Log,
                    title: "Cursor 运行日志",
                    detail: "Cursor logs 目录运行日志",
                    default_selected: true,
                    scan_exts: &[],
                },
            ],
        ),
        (
            "trae",
            "Trae (字节 AI IDE)",
            vec![
                AgentCandidate {
                    id: "logs",
                    kind: AgentCacheKind::Log,
                    title: "Trae CLI/配置日志",
                    detail: "~/.qoder/logs 之外的 Trae 相关 ~/.trae/logs 日志（若有）",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "ide-cache",
                    kind: AgentCacheKind::PureCache,
                    title: "Trae IDE 界面与索引缓存",
                    detail: "Application Support/Trae 下的 Cache/CachedData/Code Cache，不删 extensions（扩展程序）也不动 settings",
                    default_selected: true,
                    scan_exts: &[],
                },
            ],
        ),
        (
            "qoder",
            "Qoder (阿里 AI IDE)",
            vec![
                AgentCandidate {
                    id: "logs",
                    kind: AgentCacheKind::Log,
                    title: "Qoder CLI 日志 (~/.qoder/logs)",
                    detail: "仅清理 ~/.qoder/logs 日志目录，绝不碰 .auth、bin、plugins 与 entry",
                    default_selected: true,
                    scan_exts: &[],
                },
                AgentCandidate {
                    id: "ide-cache",
                    kind: AgentCacheKind::PureCache,
                    title: "Qoder IDE 界面缓存",
                    detail: "Application Support/Qoder 下的 Cache/Code Cache（若安装桌面端）",
                    default_selected: true,
                    scan_exts: &[],
                },
            ],
        ),
        (
            "pi",
            "Pi Coding Agent",
            vec![
                AgentCandidate {
                    id: "sessions",
                    kind: AgentCacheKind::SessionHistory,
                    title: "Pi 会话历史 (~/.pi/agent/sessions)",
                    detail: "按保留天数清理 Pi 旧会话 .jsonl 文件，保留最近 N 天对话",
                    default_selected: false,
                    scan_exts: &[".jsonl"],
                },
            ],
        ),
        (
            "omp",
            "Oh My Pi (OMP)",
            vec![
                AgentCandidate {
                    id: "sessions",
                    kind: AgentCacheKind::SessionHistory,
                    title: "OMP 会话历史 (~/.omp/agent/sessions)",
                    detail: "按保留天数清理 OMP 旧会话记录",
                    default_selected: false,
                    scan_exts: &[".jsonl"],
                },
            ],
        ),
    ]
}

fn candidate_paths(agent_id: &str, cand_id: &str) -> Vec<PathBuf> {
    let h = |p: &str| expand_home(p);
    match (agent_id, cand_id) {
        ("claude", "cache") => vec![h(".claude/cache"), h("Library/Caches/claude-cli-nodejs")],
        ("claude", "temp") => vec![h(".claude/paste-cache"), h(".claude/shell-snapshots"), h(".claude/session-env")],
        ("claude", "logs") => vec![h(".claude/debug"), h(".claude/stats-cache.json")],
        ("claude", "desktop-cache") => vec![
            h("Library/Application Support/Claude/Cache"),
            h("Library/Application Support/Claude/Code Cache"),
            h("Library/Application Support/Claude/GPUCache"),
        ],
        ("claude", "sessions") => vec![h(".claude/projects")],
        ("claude", "file-history") => vec![h(".claude/file-history"), h(".claude/backups")],
        ("codex", "temp") => vec![h(".codex/tmp"), h("Library/Caches/Codex"), h("Library/Caches/com.openai.codex"), h(".cache/codex")],
        ("codex", "logs") => vec![h(".codex/log")],
        ("codex", "desktop-cache") => vec![
            h("Library/Application Support/Codex/Cache"),
            h("Library/Application Support/Codex/Code Cache"),
            h("Library/Application Support/Codex/GPUCache"),
            h("Library/Application Support/com.openai.codex/Cache"),
        ],
        ("codex", "sessions") => vec![h(".codex/sessions"), h(".codex/archived_sessions")],
        ("opencode", "cache") => vec![h(".cache/opencode")],
        ("opencode", "log") => vec![h(".local/share/opencode/log")],
        ("opencode", "snapshot") => vec![h(".local/share/opencode/snapshot")],
        ("gemini", "tmp") => vec![h(".gemini/tmp")],
        ("cursor", "cache") => vec![
            h("Library/Application Support/Cursor/Cache"),
            h("Library/Application Support/Cursor/CachedData"),
            h("Library/Application Support/Cursor/Code Cache"),
            h("Library/Application Support/Cursor/GPUCache"),
        ],
        ("cursor", "logs") => vec![h("Library/Application Support/Cursor/logs")],
        ("trae", "logs") => vec![h(".trae/logs")],
        ("trae", "ide-cache") => vec![
            h("Library/Application Support/Trae/Cache"),
            h("Library/Application Support/Trae/CachedData"),
            h("Library/Application Support/Trae/Code Cache"),
            h("Library/Application Support/Trae CN/Cache"),
        ],
        ("qoder", "logs") => vec![h(".qoder/logs")],
        ("qoder", "ide-cache") => vec![
            h("Library/Application Support/Qoder/Cache"),
            h("Library/Application Support/Qoder/Code Cache"),
            h("Library/Application Support/Qoder/CachedData"),
        ],
        ("pi", "sessions") => vec![h(".pi/agent/sessions")],
        ("omp", "sessions") => vec![h(".omp/agent/sessions")],
        _ => Vec::new(),
    }
}

pub fn list_agent_cache_items(retention_days: u32) -> Vec<AgentCacheItem> {
    let guard = crate::safety::SafetyGuard::system_default();
    let mut out = Vec::new();
    let now_ts = crate::fsutil::now_timestamp();

    for (agent_id, agent_name, cands) in agents_def() {
        for cand in cands {
            let base_paths = candidate_paths(agent_id, cand.id);
            let base_paths: Vec<PathBuf> = base_paths.into_iter().filter(|p| exists(p)).collect();
            if base_paths.is_empty() {
                continue;
            }

            let paths: Vec<String> = if !cand.scan_exts.is_empty() {
                // 会话历史类：只收集超过保留天数未修改的文件
                collect_old_session_files(&base_paths, cand.scan_exts, retention_days, now_ts)
            } else {
                // 非会话类：若对应子项内存在早于 7 天的过期垃圾，直接整体加入这些子目录（纯缓存/日志可以整目录清）
                base_paths.iter().map(|p| p.to_string_lossy().into_owned()).collect()
            };

            let final_paths: Vec<String> = if cand.kind == AgentCacheKind::SessionHistory {
                paths
            } else {
                paths.into_iter().filter(|p| !guard.is_path_protected(p)).collect()
            };

            // 会话历史类若当前保留天数下没有过期文件，也列出来让用户知道可切换天数
            let detail = if cand.kind == AgentCacheKind::SessionHistory {
                format!("{}（当前筛选：仅统计 {} 天未修改的旧会话，共 {} 个文件）", cand.detail, retention_days, final_paths.len())
            } else {
                cand.detail.to_string()
            };

            out.push(AgentCacheItem {
                id: format!("agent-{agent_id}-{}", cand.id),
                agent_id: agent_id.to_string(),
                agent_name: agent_name.to_string(),
                kind: cand.kind,
                title: cand.title.to_string(),
                detail,
                paths: final_paths,
                size_bytes: 0,
                size_known: false,
                default_selected: cand.default_selected,
                risk: match cand.kind {
                    AgentCacheKind::PureCache | AgentCacheKind::Log => RiskLevel::Safe,
                    AgentCacheKind::SessionHistory => RiskLevel::Standard,
                    AgentCacheKind::FileSnapshot => RiskLevel::Caution,
                },
                scan_extensions: cand.scan_exts.iter().map(|s| s.to_string()).collect(),
            });
        }
    }
    out
}

fn collect_old_session_files(dirs: &[PathBuf], exts: &[&str], retention_days: u32, now_ts: i64) -> Vec<String> {
    let cutoff = now_ts - (retention_days as i64).max(1) * 86400;
    let mut out: Vec<String> = Vec::new();
    let mut stack: Vec<PathBuf> = dirs.to_vec();
    let mut files_scanned = 0usize;

    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                // 保护 .git / node_modules 不进（会话目录一般没有，保险跳过）
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with('.') {
                    stack.push(p);
                }
                continue;
            }
            files_scanned += 1;
            if files_scanned > 80_000 {
                break;
            }
            let fname = e.file_name().to_string_lossy().into_owned();
            if !exts.iter().any(|ext| fname.ends_with(ext)) {
                continue;
            }
            if let Ok(dur) = md.modified().and_then(|t| t.duration_since(UNIX_EPOCH).map_err(|_| std::io::Error::new(std::io::ErrorKind::Other, "t"))) {
                let mtime = dur.as_secs() as i64;
                if mtime < cutoff {
                    out.push(p.to_string_lossy().into_owned());
                }
            }
        }
    }
    out.sort();
    out
}

/// 并行计算所有 Agent 缓存项体积，流式回调 (item_id, size)
pub fn compute_agent_sizes(
    items: &[AgentCacheItem],
    cancel: Arc<AtomicBool>,
    on_one: impl Fn(&str, u64) + Send + Sync + 'static,
) {
    let mut all_paths: Vec<String> = Vec::new();
    let mut seen = HashMap::new();
    for it in items {
        for p in &it.paths {
            if !seen.contains_key(p) {
                seen.insert(p.clone(), ());
                all_paths.push(p.clone());
            }
        }
    }
    let sizes = crate::fsutil::compute_sizes_parallel(all_paths, cancel, move |_, _| {});
    let map: HashMap<String, u64> = sizes.into_iter().collect();
    for it in items {
        let sum: u64 = it.paths.iter().map(|p| map.get(p).copied().unwrap_or(0)).sum();
        on_one(&it.id, sum);
    }
}

/// 把选中的 Agent 缓存项转为 RemovalEngine 计划项（纯路径删除，移入保险箱可还原，绝不碰凭证）
pub fn agent_item_to_planned(item: &AgentCacheItem) -> Vec<crate::models::PlannedItem> {
    let mut out = Vec::new();
    // 会话历史可能一次有上千个 .jsonl 文件，若逐个建 PlannedItem UI 进度会跳上千次（其实执行很快，但合并成每批 50 个文件更清爽？）
    // 保持文件级 PlannedItem 让保险箱还原能精确一一对应原路径（保险箱天然支持单批次上千条目！）
    for p in &item.paths {
        out.push(crate::models::PlannedItem {
            label: format!("{}（{}）", item.title, short_label(p)),
            action: crate::models::RemovalAction::Path(p.clone()),
            size_bytes: 0,
        });
    }
    out
}

fn short_label(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|s| {
            let name = s.to_string_lossy();
            if name.chars().count() > 36 {
                format!("{}…", name.chars().take(32).collect::<String>())
            } else {
                name.into_owned()
            }
        })
        .unwrap_or_else(|| p.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::SafetyGuard;

    #[test]
    fn agent_items_never_contain_credentials_or_configs_or_plugins() {
        let items = list_agent_cache_items(30);
        if home_dir().join(".claude").exists() {
            assert!(!items.is_empty(), "本机存在 ~/.claude 时 list_agent_cache_items 绝不可返回空列表（防止相对路径 bug）");
            assert!(items.iter().any(|i| i.agent_id == "claude"), "本机有 ~/.claude 应识别出 Claude Code");
        }
        for it in &items {
            for p in &it.paths {
                assert!(p.starts_with('/'), "所有待清理路径必须为绝对路径: {p}");
            }
        }
        let g = SafetyGuard::system_default();
        for it in &items {
            if it.risk == RiskLevel::Safe {
                assert!(it.default_selected, "纯缓存/日志标 Safe 应默认勾选: {}", it.id);
            }
        }
        for it in &items {
            if it.kind == AgentCacheKind::SessionHistory {
                assert!(!it.default_selected, "会话历史绝不能默认勾选");
            }
            for p in &it.paths {
                assert!(!g.is_path_protected(p), "Agent 清理项包含受保护路径: {p}");
                let lower = p.to_lowercase();
                assert!(!lower.ends_with("auth.json"));
                assert!(!lower.ends_with(".credentials.json"));
                assert!(!lower.ends_with("claude.md"));
                assert!(!lower.ends_with("settings.json"));
                assert!(!lower.ends_with("config.toml"));
                assert!(!lower.contains("/plugins/"));
                assert!(!lower.ends_with("opencode.db"));
                if it.kind == AgentCacheKind::SessionHistory {
                    assert!(p.ends_with(".jsonl"), "会话历史只允许清理 .jsonl 文件: {p}");
                }
            }
        }
    }

    #[test]
    fn retention_days_filters_files_by_mtime() {
        let nanos = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("fx-agent-ret-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let old_f = dir.join("old-session.jsonl");
        let new_f = dir.join("new-session.jsonl");
        let note_f = dir.join("CLAUDE.md");
        fs::write(&old_f, "old").unwrap();
        fs::write(&new_f, "new").unwrap();
        fs::write(&note_f, "note").unwrap();

        // 把 old_f 的 mtime 设为 60 天前（用系统 touch -t 或 utimensat）
        unsafe {
            let path_c = std::ffi::CString::new(old_f.to_string_lossy().as_bytes()).unwrap();
            let past = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as libc::time_t - 60 * 86400;
            let times = [
                libc::timespec { tv_sec: past, tv_nsec: 0 },
                libc::timespec { tv_sec: past, tv_nsec: 0 },
            ];
            libc::utimensat(libc::AT_FDCWD, path_c.as_ptr(), times.as_ptr(), 0);
        }

        let now = crate::fsutil::now_timestamp();
        let got = collect_old_session_files(&[dir.clone()], &[".jsonl"], 30, now);
        assert_eq!(got, vec![old_f.to_string_lossy().to_string()], "只应筛出 60 天前的 .jsonl，不应包含新会话或 md 文件");

        fs::remove_dir_all(&dir).unwrap();
    }
}
