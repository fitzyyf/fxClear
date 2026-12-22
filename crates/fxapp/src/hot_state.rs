use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::state::FxClearApp;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotRestoreState {
    pub page: usize,
    pub selected_app: Option<fxcore::models::AppTarget>,
    pub leftovers: Vec<fxcore::models::LeftoverItem>,
    pub checked: Vec<String>,
    pub scanning_done: bool,
    pub git_path_input: String,
}

fn state_file_path() -> PathBuf {
    std::env::temp_dir().join(format!("fxclear-hotstate-{}.json", std::process::id()))
}

impl FxClearApp {
    /// 将当前界面状态快照写入临时文件并启动新窗口进程（加载新字体后原地恢复所有扫描数据），随后退出旧进程
    pub fn hot_reload_interface_with_fonts(&mut self) {
        let snap = HotRestoreState {
            page: self.page,
            selected_app: self.selected_app.clone(),
            leftovers: self.leftovers.clone(),
            checked: self.checked.iter().cloned().collect(),
            scanning_done: !self.scanning,
            git_path_input: self.git_path_input.clone(),
        };
        let path = state_file_path();
        if let Ok(json) = serde_json::to_string(&snap) {
            let _ = fs::write(&path, json);
        }
        if let Ok(exe) = std::env::current_exe() {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--restore-state").arg(&path);
            // 脱离父进程会话独立运行，避免父进程退出时带走子进程
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            let _ = cmd.spawn();
        }
        self.quit_for_hot_reload = true;
    }

    pub fn apply_hot_restore(&mut self, path: &std::path::Path) {
        let Ok(text) = fs::read_to_string(path) else { return };
        let Ok(snap) = serde_json::from_str::<HotRestoreState>(&text) else { return };
        self.page = snap.page;
        self.selected_app = snap.selected_app;
        self.leftovers = snap.leftovers;
        self.checked = snap.checked.into_iter().collect::<HashSet<_>>();
        self.checked_initialized = true;
        self.scanning = !snap.scanning_done;
        if snap.scanning_done {
            self.scan_stage = format!("已恢复 {} 项扫描结果（字体已热切换）", self.leftovers.len());
        }
        self.git_path_input = snap.git_path_input;
        self._hot_restored = true;
        // 删除快照文件避免下次误读
        let _ = fs::remove_file(path);
    }
}
