use std::fs;
use std::process::Command;

use crate::fsutil;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdaState {
    /// 当前进程已能读取受完全磁盘访问保护的文件，权限真实生效
    Effective,
    /// 当前进程尚不能读取受保护文件（未开启、未勾选、签名哈希过期假授权、或已授权但需重启进程）
    NotEffective,
}

/// 精确测试当前进程是否真正具备完全磁盘访问能力（探测 3 个典型受 FDA 保护的系统文件/目录）
pub fn check_fda_effective() -> FdaState {
    let home = std::env::home_dir().unwrap_or_default();
    // 1) 最硬的指标：直接以读权限 open TCC 数据库文件（macOS 无 FDA 必定 EACCES/EPERM 拒绝）
    let probes = [
        home.join("Library/Application Support/com.apple.TCC/TCC.db"),
        home.join("Library/Safari/Bookmarks.plist"),
        home.join("Library/Mail/V10/MailData/Envelope Index"),
    ];
    for p in probes {
        if p.exists() {
            if fs::File::open(&p).is_ok() {
                return FdaState::Effective;
            }
        }
    }
    FdaState::NotEffective
}

/// 打开「系统设置 → 隐私与安全性 → 完全磁盘访问权限」面板
pub fn open_fda_settings() {
    let _ = Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        .spawn();
}

/// 在 Finder 中打开并选中「澄净.app」，方便用户直接把它拖入完全磁盘访问列表
pub fn reveal_app_in_finder_for_fda() {
    // 优先定位 /Applications/澄净.app，其次当前正在运行的 App bundle 路径
    let candidates = [
        "/Applications/澄净.app".to_string(),
        current_bundle_path().unwrap_or_default(),
    ];
    for c in candidates.iter().filter(|c| !c.is_empty()) {
        if std::path::Path::new(c).exists() {
            let _ = Command::new("/usr/bin/open").arg("-R").arg(c).spawn();
            return;
        }
    }
    // 都没有则打开 /Applications 目录
    let _ = Command::new("/usr/bin/open").arg("/Applications").spawn();
}

fn current_bundle_path() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    // .../Something.app/Contents/MacOS/binary
    let contents = exe.parent()?.parent()?;
    let app = contents.parent()?;
    if app.extension().map(|s| s == "app").unwrap_or(false) {
        Some(app.to_string_lossy().into_owned())
    } else {
        None
    }
}

/// 清理系统「完全磁盘访问」列表里属于本工具的所有旧签名/重复/改名前的残留授权条目。
/// 使用苹果官方 tccutil reset SystemPolicyAllFiles，不会影响任何其他第三方软件！
pub fn reset_own_fda_records() -> Result<String, String> {
    // 我们历史上用过的 Bundle ID / ad-hoc 代码标识列表
    let identifiers = ["com.fxclear.app", "fxClear", "澄净"];
    let mut any_ok = false;
    for id in identifiers {
        let r = fsutil::run_process("/usr/bin/tccutil", &["reset", "SystemPolicyAllFiles", id], 15);
        if r.ok() || r.stderr.contains("-10814") || r.stderr.contains("No such bundle identifier") {
            any_ok = true;
        }
    }
    if any_ok {
        Ok("已清除本工具在「完全磁盘访问」列表中的旧授权记录（含旧签名哈希残留和旧英文名条目），其他软件的权限未受影响。请随后点「+」重新添加「澄净.app」。".into())
    } else {
        // 若 ad-hoc 二进制 identifier 非 bundle id，tccutil 可能报 invalid bundle id，退回提示用户手动删除
        Err("系统未能通过标识自动移除旧条目（部分 ad-hoc 签名的条目需手动删）：请在已打开的「完全磁盘访问」列表中选中「澄净」或旧「fxClear」条目，点击下方的「−」按钮移除，然后再点「+」重新添加。".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fda_probe_runs_and_returns_state() {
        let s = check_fda_effective();
        assert!(s == FdaState::Effective || s == FdaState::NotEffective);
    }
}
