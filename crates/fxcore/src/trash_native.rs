use std::sync::mpsc;
use std::time::Duration;

/// 用 macOS 原生 NSFileManager.trashItemAtURL 把文件移入系统废纸篓，不经过 osascript / Finder 通信。
/// 带硬超时：若系统弹出 TCC/App 管理权限弹窗阻塞调用，超时后立即向调用方返回错误并继续后续清理任务。
pub fn move_to_trash_with_timeout(path: &str, timeout_secs: u64) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let p = path.to_string();
    std::thread::spawn(move || {
        let res = do_trash_sync(&p);
        let _ = tx.send(res);
    });

    match rx.recv_timeout(Duration::from_secs(timeout_secs)) {
        Ok(r) => r,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(format!(
            "超过 {} 秒未完成（macOS 可能在后台弹了「App 管理」隐私授权框等你点允许，或该目录受隐私保护）。已跳过此项，未强制删除",
            timeout_secs
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("废纸篓操作线程异常中断，未删除".into()),
    }
}

fn do_trash_sync(path: &str) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    let ns_path = NSString::from_str(path);
    let url = NSURL::fileURLWithPath(&ns_path);
    let fm = NSFileManager::defaultManager();
    match fm.trashItemAtURL_resultingItemURL_error(&url, None) {
        Ok(()) => Ok(()),
        Err(err) => {
            let desc = err.localizedDescription().to_string();
            let code = err.code();
            Err(format!("系统拒绝移入废纸篓（错误码 {code}）：{desc}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn native_trash_moves_temp_file_and_purges_test_item() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let name = format!("fxclear-trash-native-test-{}-{nanos}.txt", std::process::id());
        let p = std::env::temp_dir().join(&name);
        fs::write(&p, b"native trash ok").unwrap();
        let ps = p.to_string_lossy().to_string();

        let res = move_to_trash_with_timeout(&ps, 8);
        assert!(res.is_ok(), "native trash should succeed: {:?}", res);
        assert!(!p.exists(), "原路径应该已经移入废纸篓");

        // 清理测试垃圾：通过 NSFileManager 找到 ~/.Trash 下刚移进去的文件直接删除，避免留测试文件在废纸篓
        if let Some(home) = std::env::home_dir() {
            let trash_dir = home.join(".Trash");
            if let Ok(rd) = fs::read_dir(trash_dir) {
                for e in rd.flatten() {
                    let fname = e.file_name().to_string_lossy().into_owned();
                    if fname.starts_with("fxclear-trash-native-test-") {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
    }
}
