//! 统一扫描清理聚合层：把分散在各专页的「安全可清」扫描源汇成统一结果模型。
//!
//! 设计原则：
//! - 不发明新的删除逻辑，所有条目最终都复用各模块现成的转换函数生成 `PlannedItem`，走统一 `execute_removal`；
//! - 严格保护用户数据：聊天数据库、聊天图片缓存、接收文件、Agent 会话历史/文件快照不进入本聚合层；
//! - 默认勾选只包含纯缓存与运行日志；云端可重下媒体、卸载残留、闲置构建、旧依赖版本均默认不勾，由用户一键勾选。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::agent_cleaner::list_agent_cache_items;
use crate::dev_cleaner::{dev_item_to_planned, list_dev_items};
use crate::fsutil;
use crate::idle_dep_slim::{scan_idle_cargo_src, scan_idle_maven_repo};
use crate::models::{path_exists, DevCleanItem, PlannedItem, RemovalAction, RiskLevel};
use crate::orphan_scanner::scan_all_orphan_items;
use crate::removal::planned_from_orphan;
use crate::social_cleaner::{plan_non_db_items, scan_social_items, SocialTier};
use crate::zombie_projects::{default_project_roots, scan_zombie_builds};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanCategory {
    AgentCache,
    SocialCache,
    OrphanLeftover,
    DevCache,
    ZombieBuild,
    IdleDep,
}

impl ScanCategory {
    /// 扫描执行顺序：先快后慢，每完成一类立即流式上屏。
    pub fn all() -> [Self; 6] {
        [
            Self::AgentCache,
            Self::SocialCache,
            Self::DevCache,
            Self::OrphanLeftover,
            Self::ZombieBuild,
            Self::IdleDep,
        ]
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::AgentCache => "AI 助手缓存",
            Self::SocialCache => "浏览器与日常缓存",
            Self::DevCache => "开发缓存",
            Self::OrphanLeftover => "卸载残留与失效项",
            Self::ZombieBuild => "闲置工程构建",
            Self::IdleDep => "闲置依赖版本",
        }
    }

    pub fn short_desc(self) -> &'static str {
        match self {
            Self::AgentCache => "Claude / Cursor 等工具的纯缓存与日志",
            Self::SocialCache => "浏览器与桌面应用纯缓存，以及社交软件纯缓存（不含聊天数据）",
            Self::DevCache => "npm / pip / cargo 等包管理器与工具链缓存",
            Self::OrphanLeftover => "已卸载软件的残留文件、死账本与 Dock 问号图标",
            Self::ZombieBuild => "30 天未动且未被占用的 target / node_modules 等",
            Self::IdleDep => "90 天以上未使用的 Maven / Cargo 旧版本依赖",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::AgentCache => 0,
            Self::SocialCache => 1,
            Self::DevCache => 2,
            Self::OrphanLeftover => 3,
            Self::ZombieBuild => 4,
            Self::IdleDep => 5,
        }
    }

    pub fn id_prefix(self) -> &'static str {
        match self {
            Self::AgentCache => "agent",
            Self::SocialCache => "social",
            Self::DevCache => "dev",
            Self::OrphanLeftover => "orphan",
            Self::ZombieBuild => "zombie",
            Self::IdleDep => "dep",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ScanHubOptions {
    pub agent_retention_days: u32,
    pub zombie_idle_days: u64,
    pub dep_idle_days: u64,
}

impl Default for ScanHubOptions {
    fn default() -> Self {
        Self {
            agent_retention_days: 30,
            zombie_idle_days: 30,
            dep_idle_days: 90,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanEntry {
    pub id: String,
    pub category: ScanCategory,
    pub title: String,
    pub detail: String,
    pub path_hint: String,
    pub size_bytes: u64,
    pub default_selected: bool,
    pub risk: RiskLevel,
    pub tag: String,
    /// 0=绿 1=蓝 2=橙 3=红（与视图层 badge 色调约定一致）
    pub tag_tone: u8,
    pub needs_admin: bool,
    pub planned: Vec<PlannedItem>,
}

impl ScanEntry {
    /// 检查该条目对应的磁盘文件是否仍然存在（用于其他页面清理后自动同步剔除已消失项）。
    /// 对纯命令/账本/Dock 等非路径动作返回 true（不会因无路径而被误判为已删除）。
    pub fn still_on_disk(&self) -> bool {
        let mut has_path = false;
        for p in &self.planned {
            if let RemovalAction::Path(path) = &p.action {
                if !path.is_empty() {
                    has_path = true;
                    if path_exists(path) {
                        return true;
                    }
                }
            }
        }
        !has_path
    }
}

fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

fn size_map_for(paths: Vec<String>, cancel: &Arc<AtomicBool>) -> HashMap<String, u64> {
    let mut uniq: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for p in paths {
        if !p.is_empty() && seen.insert(p.clone()) {
            uniq.push(p);
        }
    }
    if uniq.is_empty() {
        return HashMap::new();
    }
    fsutil::compute_sizes_parallel(uniq, Arc::clone(cancel), |_, _| {})
        .into_iter()
        .collect()
}


/// 通用浏览器缓存、日常桌面软件纯缓存与陈旧安装镜像：全部并入现有 SocialCache 槽位，
/// 不新增 ScanCategory、不新增 Tab，统一走 PlannedItem → execute_removal（纯缓存自动直删释放）。
fn scan_general_cache_entries(cancel: &Arc<AtomicBool>) -> Vec<ScanEntry> {
    use crate::models::{path_exists, PlannedItem, RemovalAction};
    if is_cancelled(cancel) {
        return Vec::new();
    }
    // (id, 标题, 说明, 相对 HOME 路径)
    let specs: [(&str, &str, &str, &str); 8] = [
        ("cache-chrome", "Chrome 浏览器缓存", "Google Chrome 网页与资源纯缓存（不含密码与 Cookie），重开网页会自动重建", "~/Library/Caches/com.google.Chrome"),
        ("cache-arc", "Arc 浏览器缓存", "Arc 浏览器页面缓存，清理后下次访问自动重新拉取", "~/Library/Caches/company.thebrowser.Browser"),
        ("cache-edge", "Edge 浏览器缓存", "Microsoft Edge 网页缓存纯目录，不含收藏夹与登录状态", "~/Library/Caches/com.microsoft.edgemac"),
        ("cache-brave", "Brave 浏览器缓存", "Brave 浏览器纯缓存，不影响书签与历史", "~/Library/Caches/com.brave.Browser"),
        ("cache-firefox", "Firefox 浏览器缓存", "Firefox 离线网页缓存，清理后自动重新缓存", "~/Library/Caches/Firefox"),
        ("cache-spotify", "Spotify 流媒体缓存", "Spotify 已缓存的歌曲分片（非下载到曲库的文件），下次播放按需重下", "~/Library/Caches/com.spotify.client"),
        ("cache-notion", "Notion 桌面端缓存", "Notion 桌面应用本地页面渲染缓存，不含云端笔记正文", "~/Library/Caches/notion.id"),
        ("cache-dingtalk", "钉钉应用缓存", "钉钉界面与静态资源缓存（不含接收文件与聊天库）", "~/Library/Caches/com.alibaba.DingTalkMac"),
    ];
    let home = crate::safety::home_dir().to_string_lossy().into_owned();
    let mut candidates: Vec<(String, String, String, String)> = Vec::new();
    for (id, title, desc, rel) in specs {
        let p = crate::safety::lexical_standardize(&home_dir_join(&home, rel)).to_string_lossy().into_owned();
        if path_exists(&p) {
            candidates.push((id.into(), title.into(), desc.into(), p));
        }
    }
    // 下载目录里已安装完的 .dmg 安装镜像（Snapshotable：在保险箱模式下进保险箱可还原）
    let dl_dir = std::path::PathBuf::from(&home).join("Downloads");
    let mut dmgs: Vec<(String, String, String, String)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dl_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("dmg")) != Some(true) {
                continue;
            }
            let fname = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "安装镜像.dmg".into());
            let sp = p.to_string_lossy().into_owned();
            dmgs.push((format!("dmg-{}", fname), format!("安装镜像 {fname}"), "下载目录里的 .dmg 安装盘镜像。若软件已经安装好，通常可以清理；保险箱模式下会先暂存可还原。".into(), sp));
        }
    }
    dmgs.sort_by(|a, b| a.0.cmp(&b.0));
    dmgs.truncate(20);
    candidates.extend(dmgs.into_iter().map(|(id, t, d, p)| (id, t, d, p)));

    if candidates.is_empty() {
        return Vec::new();
    }
    let map = size_map_for(candidates.iter().map(|(_, _, _, p)| p.clone()).collect(), cancel);
    let mut out = Vec::new();
    for (id, title, desc, p) in candidates {
        if is_cancelled(cancel) {
            break;
        }
        let size = map.get(&p).copied().unwrap_or(0);
        if size == 0 {
            continue;
        }
        let is_dmg = id.starts_with("dmg-");
        let planned = vec![PlannedItem {
            label: title.clone(), action: RemovalAction::Path(p.clone()), size_bytes: size,
        }];
        out.push(ScanEntry {
            id: format!("social:{id}"),
            category: ScanCategory::SocialCache,
            title,
            detail: desc,
            path_hint: p,
            size_bytes: size,
            default_selected: false, // 日常缓存与安装镜像默认不自动勾选，由用户按需勾选
            risk: if is_dmg { RiskLevel::Standard } else { RiskLevel::Safe },
            tag: if is_dmg { "安装镜像".into() } else { "纯缓存".into() },
            tag_tone: if is_dmg { 2 } else { 0 },
            needs_admin: false,
            planned,
        });
    }
    out
}

fn home_dir_join(home: &str, rel: &str) -> String {
    let sub = rel.strip_prefix("~/").unwrap_or(rel);
    format!("{}/{sub}", home.trim_end_matches('/'))
}

fn sort_entries(entries: &mut [ScanEntry]) {
    entries.sort_by(|a, b| {
        b.default_selected
            .cmp(&a.default_selected)
            .then(b.size_bytes.cmp(&a.size_bytes))
            .then(a.title.cmp(&b.title))
    });
}

/// 扫描单个类别并转换为统一 `ScanEntry` 列表（同步函数，请在后台线程调用）。
pub fn scan_one_category(
    cat: ScanCategory,
    opts: &ScanHubOptions,
    cancel: &Arc<AtomicBool>,
    progress: &(dyn Fn(&str) + Sync),
) -> Vec<ScanEntry> {
    if is_cancelled(cancel) {
        return Vec::new();
    }
    let mut out = match cat {
        ScanCategory::AgentCache => scan_agent_entries(opts, cancel, progress),
        ScanCategory::SocialCache => {
            let mut v = scan_social_entries(cancel, progress);
            v.extend(scan_general_cache_entries(cancel));
            v
        },
        ScanCategory::DevCache => scan_dev_entries(cancel, progress),
        ScanCategory::OrphanLeftover => scan_orphan_entries(cancel, progress),
        ScanCategory::ZombieBuild => scan_zombie_entries(opts, cancel, progress),
        ScanCategory::IdleDep => scan_idle_dep_entries(opts, cancel, progress),
    };
    let mut seen_ids = HashSet::new();
    out.retain(|e| seen_ids.insert(e.id.clone()));
    sort_entries(&mut out);
    out
}

fn scan_agent_entries(opts: &ScanHubOptions, cancel: &Arc<AtomicBool>, progress: &(dyn Fn(&str) + Sync)) -> Vec<ScanEntry> {
    use crate::models::AgentCacheKind;
    progress("正在扫描 Claude Code、Cursor 等 AI 工具的纯缓存与运行日志…");
    let items: Vec<_> = list_agent_cache_items(opts.agent_retention_days)
        .into_iter()
        .filter(|i| matches!(i.kind, AgentCacheKind::PureCache | AgentCacheKind::Log) && !i.paths.is_empty())
        .collect();
    if is_cancelled(cancel) || items.is_empty() {
        return Vec::new();
    }
    progress("正在统计 AI 助手缓存体积…");
    let map = size_map_for(items.iter().flat_map(|i| i.paths.clone()).collect(), cancel);
    let mut out = Vec::new();
    for it in items {
        if is_cancelled(cancel) {
            break;
        }
        let size: u64 = it.paths.iter().map(|p| map.get(p).copied().unwrap_or(0)).sum();
        if size == 0 {
            continue;
        }
        let planned = crate::agent_cleaner::agent_item_to_planned(&it);
        if planned.is_empty() {
            continue;
        }
        out.push(ScanEntry {
            id: format!("agent:{}", it.id),
            category: ScanCategory::AgentCache,
            title: format!("{} · {}", it.agent_name, it.title),
            detail: if it.detail.is_empty() { it.kind.label().to_string() } else { it.detail.clone() },
            path_hint: it.paths.first().cloned().unwrap_or_default(),
            size_bytes: size,
            default_selected: true,
            risk: RiskLevel::Safe,
            tag: it.kind.label().to_string(),
            tag_tone: 0,
            needs_admin: false,
            planned,
        });
    }
    out
}

fn scan_social_entries(cancel: &Arc<AtomicBool>, progress: &(dyn Fn(&str) + Sync)) -> Vec<ScanEntry> {
    progress("正在扫描社交软件纯缓存（绝不触碰聊天数据库、聊天图片与接收文件）…");
    let (leftover_in_social, mut items): (Vec<_>, Vec<_>) = scan_social_items()
        .into_iter()
        .filter(|i| matches!(i.tier, SocialTier::PureCache | SocialTier::CloudRestorableMedia))
        .partition(|i| i.title.contains("卸载遗留") || i.title.contains("软件已删除"));
    if is_cancelled(cancel) {
        return Vec::new();
    }
    progress("正在统计社交缓存体积…");
    let all_paths: Vec<String> = items
        .iter()
        .flat_map(|i| std::iter::once(i.path.clone()).chain(i.group_siblings.iter().cloned()))
        .collect();
    let map = size_map_for(all_paths, cancel);
    for it in &mut items {
        let mut sum = map.get(&it.path).copied().unwrap_or(0);
        for sib in &it.group_siblings {
            if sib != &it.path {
                sum += map.get(sib).copied().unwrap_or(0);
            }
        }
        it.size_bytes = sum;
        it.size_known = true;
    }

    // 同名消歧：同一 App 下多个同名缓存（多账号/多容器）附带短父目录标识，避免列表里全是同名行
    let mut name_counts: HashMap<String, usize> = HashMap::new();
    for it in &items {
        *name_counts.entry(format!("{}|{}", it.app_name, it.title)).or_insert(0) += 1;
    }
    let short_parent = |path: &str| -> String {
        let p = Path::new(path);
        let parent = p.parent().and_then(|x| x.file_name()).map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
        if parent.chars().count() > 12 {
            let head: String = parent.chars().take(5).collect();
            let tail: String = parent.chars().skip(parent.chars().count().saturating_sub(4)).collect();
            format!("{head}…{tail}")
        } else if parent.is_empty() {
            "子目录".to_string()
        } else {
            parent
        }
    };

    let mut out = Vec::new();
    for it in items {
        if it.size_bytes == 0 {
            continue;
        }
        let planned = plan_non_db_items(std::slice::from_ref(&it));
        if planned.is_empty() {
            continue;
        }
        let is_pure = it.tier == SocialTier::PureCache;
        let dup = name_counts.get(&format!("{}|{}", it.app_name, it.title)).copied().unwrap_or(0) > 1;
        let title = if dup {
            format!("{} · {}（{}）", it.app_name, it.title, short_parent(&it.path))
        } else {
            format!("{} · {}", it.app_name, it.title)
        };
        out.push(ScanEntry {
            id: format!("social:{}", it.id),
            category: ScanCategory::SocialCache,
            title,
            detail: it.detail.clone(),
            path_hint: it.path.clone(),
            size_bytes: it.size_bytes,
            default_selected: is_pure,
            risk: if is_pure { RiskLevel::Safe } else { RiskLevel::Standard },
            tag: it.tier.label().to_string(),
            tag_tone: if is_pure { 0 } else { 1 },
            needs_admin: false,
            planned,
        });
    }

    // 软件已卸载的遗留目录归入「卸载残留」类别，遵守残留默认不勾的契约，绝不混入默认勾选的纯缓存
    if !leftover_in_social.is_empty() {
        let lp = leftover_in_social.iter().map(|i| i.path.clone()).collect::<Vec<_>>();
        let lmap = size_map_for(lp, cancel);
        for it in leftover_in_social {
            let size = lmap.get(&it.path).copied().unwrap_or(0);
            if size == 0 || is_cancelled(cancel) {
                continue;
            }
            let planned = plan_non_db_items(std::slice::from_ref(&it));
            if planned.is_empty() {
                continue;
            }
            out.push(ScanEntry {
                id: format!("orphan:{}", it.id),
                category: ScanCategory::OrphanLeftover,
                title: format!("{} · {}", it.app_name, it.title),
                detail: it.detail.clone(),
                path_hint: it.path.clone(),
                size_bytes: size,
                default_selected: false,
                risk: RiskLevel::Standard,
                tag: "卸载遗留".to_string(),
                tag_tone: 1,
                needs_admin: false,
                planned,
            });
        }
        sort_entries(&mut out);
    }
    out
}

fn scan_dev_entries(cancel: &Arc<AtomicBool>, progress: &(dyn Fn(&str) + Sync)) -> Vec<ScanEntry> {
    progress("正在扫描包管理器、语言运行时与 IDE 缓存…");
    let mut items: Vec<DevCleanItem> = list_dev_items()
        .into_iter()
        .filter(|i| i.enabled && i.is_applicable())
        .collect();
    if is_cancelled(cancel) || items.is_empty() {
        return Vec::new();
    }
    progress("正在统计开发缓存体积…");
    let map = size_map_for(items.iter().flat_map(|i| i.paths.clone()).collect(), cancel);
    for it in &mut items {
        it.size_bytes = it.paths.iter().map(|p| map.get(p).copied().unwrap_or(0)).sum();
        it.size_known = true;
    }

    let mut out = Vec::new();
    for it in items {
        if it.size_bytes == 0 && it.command.is_none() {
            continue;
        }
        let planned = dev_item_to_planned(&it);
        if planned.is_empty() {
            continue;
        }
        let is_cmd = matches!(planned.first().map(|p| &p.action), Some(RemovalAction::Command(_)));
        let default_selected = it.default_selected && it.risk == RiskLevel::Safe;
        let tag = if is_cmd { "官方命令".to_string() } else { it.risk.label().to_string() };
        let tag_tone = if is_cmd { 1 } else { it.risk.order() };
        out.push(ScanEntry {
            id: format!("dev:{}", it.id),
            category: ScanCategory::DevCache,
            title: it.title.clone(),
            detail: it.detail.clone(),
            path_hint: it.paths.first().cloned().unwrap_or_else(|| "官方清理命令".to_string()),
            size_bytes: it.size_bytes,
            default_selected,
            risk: it.risk,
            tag,
            tag_tone,
            needs_admin: it.paths.iter().any(|p| !fsutil::can_remove_without_admin(p)),
            planned,
        });
    }
    out
}

fn scan_orphan_entries(cancel: &Arc<AtomicBool>, progress: &(dyn Fn(&str) + Sync)) -> Vec<ScanEntry> {
    let orphans = scan_all_orphan_items(Arc::clone(cancel), |stage, count| {
        progress(&format!("{stage}（已找到 {count} 项）"));
    });
    if is_cancelled(cancel) {
        return Vec::new();
    }
    // 只保留 verdict 0（铁证）与 1（核对后可删）；verdict 2（拿不准）留给「孤儿残留」专页人工研判
    let mut items: Vec<_> = orphans.into_iter().filter(|i| i.verdict <= 1).collect();
    let to_measure: Vec<String> = items
        .iter()
        .filter(|i| !i.size_known && !i.path.is_empty())
        .map(|i| i.path.clone())
        .collect();
    if !to_measure.is_empty() && !is_cancelled(cancel) {
        progress("正在统计卸载残留体积…");
        let map = size_map_for(to_measure, cancel);
        for it in &mut items {
            if !it.size_known {
                it.size_bytes = map.get(&it.path).copied().unwrap_or(0);
                it.size_known = true;
            }
        }
    }

    let mut out = Vec::new();
    for it in items {
        let planned = vec![planned_from_orphan(&it)];
        let (tag, tag_tone) = match &it.action {
            RemovalAction::PkgutilForget(_) => ("安装账本".to_string(), 1),
            RemovalAction::DockRemove(_) => ("Dock 图标".to_string(), 1),
            _ => {
                if it.verdict == 0 {
                    ("铁证残留".to_string(), 0)
                } else {
                    ("核对后清".to_string(), 2)
                }
            }
        };
        let detail = if it.plain_what.is_empty() { it.reason.clone() } else { it.plain_what.clone() };
        let path_hint = if !it.path.is_empty() {
            it.path.clone()
        } else if !it.inferred_identifier.is_empty() {
            it.inferred_identifier.clone()
        } else {
            it.name.clone()
        };
        out.push(ScanEntry {
            id: format!("orphan:{}", it.id),
            category: ScanCategory::OrphanLeftover,
            title: if it.plain_source.is_empty() || it.name.contains(&it.plain_source) {
                it.name.clone()
            } else {
                format!("{} · {}", it.plain_source, it.name)
            },
            detail,
            path_hint,
            size_bytes: it.size_bytes,
            default_selected: false, // 遵守孤儿残留安全契约：默认不勾
            risk: if it.verdict == 0 { RiskLevel::Standard } else { RiskLevel::Caution },
            tag,
            tag_tone,
            needs_admin: it.needs_admin,
            planned,
        });
    }
    out
}

fn scan_zombie_entries(opts: &ScanHubOptions, cancel: &Arc<AtomicBool>, progress: &(dyn Fn(&str) + Sync)) -> Vec<ScanEntry> {
    let roots = default_project_roots();
    progress("正在扫描闲置工程的构建目录（自动避开正在运行的工程）…");
    let res = scan_zombie_builds(&roots, opts.zombie_idle_days, 5, cancel, |s| progress(s));
    let mut out = Vec::new();
    for it in res.items {
        if is_cancelled(cancel) {
            break;
        }
        // 被进程占用的构建目录绝不放进统一一键清理
        if it.protected_busy || it.size_bytes == 0 {
            continue;
        }
        let dir_name = Path::new(&it.build_path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "build".to_string());
        out.push(ScanEntry {
            id: format!("zombie:{}", it.id),
            category: ScanCategory::ZombieBuild,
            title: format!("{} · {}", it.project_name, dir_name),
            detail: format!("{}（源码完整保留）", it.kind.rebuild_hint()),
            path_hint: it.build_path.clone(),
            size_bytes: it.size_bytes,
            default_selected: false,
            risk: RiskLevel::Standard,
            tag: format!("闲置 {} 天", it.idle_days),
            tag_tone: 1,
            needs_admin: false,
            planned: vec![PlannedItem {
                label: format!("{} / {}", it.project_name, dir_name),
                action: RemovalAction::Path(it.build_path),
                size_bytes: it.size_bytes,
            }],
        });
    }
    out
}

fn scan_idle_dep_entries(opts: &ScanHubOptions, cancel: &Arc<AtomicBool>, progress: &(dyn Fn(&str) + Sync)) -> Vec<ScanEntry> {
    let home = crate::safety::home_dir();
    let now = fsutil::now_timestamp();
    progress("正在分析 Maven / Cargo 本地仓库中长期未使用的依赖版本…");
    let mut items = Vec::new();
    items.extend(scan_idle_maven_repo(&home.join(".m2/repository"), opts.dep_idle_days, now));
    if is_cancelled(cancel) {
        return Vec::new();
    }
    items.extend(scan_idle_cargo_src(&home.join(".cargo/registry/src"), opts.dep_idle_days, now));
    items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));

    let mut out = Vec::new();
    for d in items {
        if is_cancelled(cancel) {
            break;
        }
        if d.size_bytes == 0 {
            continue;
        }
        out.push(ScanEntry {
            id: format!("dep:{}", d.path),
            category: ScanCategory::IdleDep,
            title: format!("{}（闲置 {} 天）", d.group_label, d.idle_days),
            detail: format!("超过 {} 天未被编译使用；以后如需旧版本，执行一次构建命令会自动下载", opts.dep_idle_days),
            path_hint: d.path.clone(),
            size_bytes: d.size_bytes,
            default_selected: false,
            risk: RiskLevel::Standard,
            tag: "闲置依赖".to_string(),
            tag_tone: 2,
            needs_admin: false,
            planned: vec![PlannedItem {
                label: d.group_label.clone(),
                action: RemovalAction::Path(d.path),
                size_bytes: d.size_bytes,
            }],
        });
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct ScanCleanPlan {
    pub items: Vec<PlannedItem>,
    pub est_bytes: u64,
    pub admin_count: usize,
    pub has_command: bool,
    pub has_non_vault_items: bool,
}

/// 把用户勾选的统一条目汇总成一次 `execute_removal` 可直接执行的去重计划。
pub fn build_clean_plan<'a>(selected: impl Iterator<Item = &'a ScanEntry>) -> ScanCleanPlan {
    let mut plan = ScanCleanPlan::default();
    let mut seen_actions: HashSet<String> = HashSet::new();

    for e in selected {
        let mut fresh_size = 0u64;
        let mut any_new = false;
        for p in &e.planned {
            let k = p.action.key();
            if !seen_actions.contains(&k) {
                any_new = true;
                if p.size_bytes > 0 {
                    fresh_size = fresh_size.saturating_add(p.size_bytes);
                }
            }
        }
        // 纯路径项的大小按条目计（避免 dev_item_to_planned 把多路径项拆成 0 后漏算预估体积）；
        // 若该条目所有动作都已在前面条目计过，则不重复累加体积与提权计数。
        if any_new {
            plan.est_bytes = plan.est_bytes.saturating_add(e.size_bytes.max(fresh_size));
            if e.needs_admin {
                plan.admin_count += 1;
            }
        }
        for p in &e.planned {
            let k = p.action.key();
            if seen_actions.insert(k) {
                if matches!(p.action, RemovalAction::Command(_)) {
                    plan.has_command = true;
                }
                if matches!(p.action, RemovalAction::PkgutilForget(_) | RemovalAction::DockRemove(_)) {
                    plan.has_non_vault_items = true;
                }
                plan.items.push(p.clone());
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::io::AsRawFd;

    struct HomeLock(std::fs::File);
    impl HomeLock {
        fn acquire() -> Self {
            let f = std::fs::OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open("/tmp/fxc-test-exclusive-home.lock")
                .expect("打开 HOME 排他锁");
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
            Self(f)
        }
    }
    impl Drop for HomeLock {
        fn drop(&mut self) {
            unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
        }
    }

    fn with_temp_home<F: FnOnce(&Path)>(f: F) {
        let _lock = HomeLock::acquire();
        let orig = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let dir = std::env::temp_dir().join(format!(
            "fxc-scan-hub-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        unsafe { std::env::set_var("HOME", &dir) };
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&dir)));
        unsafe { std::env::set_var("HOME", orig) };
        let _ = std::fs::remove_dir_all(&dir);
        if let Err(e) = res {
            std::panic::resume_unwind(e);
        }
    }

    fn dummy_entry(id: &str, size: u64, action: RemovalAction) -> ScanEntry {
        ScanEntry {
            id: id.into(),
            category: ScanCategory::DevCache,
            title: id.into(),
            detail: String::new(),
            path_hint: String::new(),
            size_bytes: size,
            default_selected: true,
            risk: RiskLevel::Safe,
            tag: String::new(),
            tag_tone: 0,
            needs_admin: false,
            planned: vec![PlannedItem { label: id.into(), action, size_bytes: 0 }],
        }
    }

    #[test]
    fn categories_metadata_and_ids_are_stable() {
        let all = ScanCategory::all();
        assert_eq!(all.len(), 6);
        let mut prefixes = HashSet::new();
        for c in all {
            assert!(prefixes.insert(c.id_prefix()), "类别前缀必须唯一");
            assert!(!c.title().is_empty());
            assert!(!c.short_desc().is_empty());
        }
    }

    #[test]
    fn clean_plan_deduplicates_actions_and_preserves_est_bytes() {
        let a1 = dummy_entry("a", 100, RemovalAction::Path("/tmp/fxc-x".into()));
        let mut a2 = dummy_entry("b", 200, RemovalAction::Path("/tmp/fxc-y".into()));
        a2.needs_admin = true;
        let mut a3_dup = dummy_entry("c", 999, RemovalAction::Path("/tmp/fxc-x".into()));
        a3_dup.needs_admin = true;
        let cmd = dummy_entry("d", 50, RemovalAction::Command(vec!["/bin/echo".into(), "ok".into()]));
        let pkg = dummy_entry("e", 0, RemovalAction::PkgutilForget("com.test.pkg".into()));
        let plan = build_clean_plan([&a1, &a2, &a3_dup, &cmd, &pkg].into_iter());
        assert_eq!(plan.items.len(), 4, "相同 Path 动作应去重，剩 X/Y/echo/pkg 共 4 条");
        assert_eq!(plan.est_bytes, 350, "去重后的条目预估体积为 100 + 200 + 50，重复的 a3 不重复计");
        assert_eq!(plan.admin_count, 1, "被去重跳过的 a3 不应重复计入提权项数");
        assert!(plan.has_command);
        assert!(plan.has_non_vault_items);
    }

    #[test]
    fn still_on_disk_tracks_real_files_and_ignores_non_path_actions() {
        with_temp_home(|home| {
            let f = home.join("cache_a.bin");
            std::fs::write(&f, b"hello").unwrap();
            let p = f.to_string_lossy().to_string();
            let e = dummy_entry("x", 5, RemovalAction::Path(p));
            assert!(e.still_on_disk());
            std::fs::remove_file(&f).unwrap();
            assert!(!e.still_on_disk(), "文件删除后 still_on_disk 必须为 false");

            let cmd = dummy_entry("cmd", 0, RemovalAction::Command(vec!["/bin/true".into()]));
            assert!(cmd.still_on_disk(), "纯命令项不应被 still_on_disk 自动剔除");
        });
    }

    #[test]
    fn safe_scanners_run_in_empty_sandbox_home_without_panicking() {
        with_temp_home(|home| {
            let cancel = Arc::new(AtomicBool::new(false));
            let opts = ScanHubOptions::default();
            let noop = |_: &str| {};
            for cat in [ScanCategory::AgentCache, ScanCategory::SocialCache, ScanCategory::IdleDep] {
                let entries = scan_one_category(cat, &opts, &cancel, &noop);
                assert!(entries.iter().all(|e| e.id.starts_with(cat.id_prefix())));
                let uniq: HashSet<&str> = entries.iter().map(|e| e.id.as_str()).collect();
                assert_eq!(uniq.len(), entries.len(), "同类返回的 ScanEntry.id 必须唯一");
            }
            // 预置一个真实可清的 npm 缓存目录，验证 DevCache 能发现并默认勾选
            let npm_cache = home.join(".npm/_cacache");
            std::fs::create_dir_all(&npm_cache).unwrap();
            std::fs::write(npm_cache.join("blob"), vec![0u8; 4096]).unwrap();
            let dev_entries = scan_one_category(ScanCategory::DevCache, &opts, &cancel, &noop);
            assert!(dev_entries.iter().all(|e| !e.planned.is_empty()));
            // 取消标志应立即短路返回空
            let cancel_now = Arc::new(AtomicBool::new(true));
            assert!(scan_one_category(ScanCategory::DevCache, &opts, &cancel_now, &noop).is_empty());
        });
    }
}
