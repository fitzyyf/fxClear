use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::fsutil;

/// 从系统字体目录延迟枚举可用的字体族名称（用于字体下拉列表，按需调用、不占启动时间）。
/// 过滤掉以 "." 开头的 macOS 内部私有字体（如 .Apple SD Gothic NeoI）避免 CoreText 解析不到。
pub fn list_system_font_families() -> Vec<String> {
    let mut set: BTreeSet<String> = BTreeSet::new();

    // 优先使用 fontconfig 的 fc-list（若有，能拿到真实 OpenType family 名，包括中文字体英文名与中文名）
    if let Some(fc) = fsutil::find_executable("fc-list") {
        let res = fsutil::run_process(&fc, &[":", "family"], 10);
        if res.ok() {
            for line in res.stdout.lines() {
                for part in line.split(',') {
                    let p = part.trim();
                    if is_valid_family_name(p) {
                        set.insert(p.to_string());
                    }
                }
            }
        }
    }

    // 兜底与补充：扫描系统与用户字体目录文件，清洗文件名作为字体族候选
    let home = std::env::home_dir().unwrap_or_default();
    let dirs = [
        std::path::PathBuf::from("/System/Library/Fonts"),
        std::path::PathBuf::from("/System/Library/Fonts/Supplemental"),
        std::path::PathBuf::from("/Library/Fonts"),
        home.join("Library/Fonts"),
    ];
    for d in dirs {
        scan_font_dir_names(&d, &mut set);
    }

    // 将常见中文字体的中文别名也补充进去（macOS 字体 .ttc 文件名常为英文）
    let mut out: Vec<String> = set.into_iter().collect();
    out.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    out
}

fn scan_font_dir_names(dir: &Path, set: &mut BTreeSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            continue;
        }
        let ext = p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc") {
            continue;
        }
        let Some(stem) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        if stem.starts_with('.') {
            continue;
        }
        // 去掉文件名末尾常见字重后缀推导家族名，如 "PingFangSC-Regular" -> "PingFangSC"
        for suffix in ["-Regular", "-Medium", "-Semibold", "-Bold", "-Light", "-Thin", "-Ultralight", "-Heavy", "-Black", " Regular", " Medium", " Bold"] {
            if let Some(base) = stem.strip_suffix(suffix) {
                if base.len() >= 2 {
                    set.insert(base.to_string());
                }
            }
        }
        if !stem.contains('-') {
            set.insert(stem);
        }
    }
}

fn is_valid_family_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 64 || s.starts_with('.') {
        return false;
    }
    // 排除字体样式关键词单独成名的噪声项
    matches!(s, "Regular" | "Bold" | "Italic" | "Light" | "Medium" | "Bold Italic") == false
}
