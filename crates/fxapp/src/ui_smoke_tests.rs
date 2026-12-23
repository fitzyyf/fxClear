use std::time::{Duration, Instant};

use cpui::{Context, Offscreen, Theme};

use crate::state::FxClearApp;

/// 无头内存界面测试驱动器：使用 Offscreen + Context 在纯内存里绘制真实 FxClearApp 界面，
/// 通过 Accessibility 树按控件文字精确定位屏幕坐标，注入真实鼠标 press/release 事件点击。
/// 全程不弹任何系统窗口、不抢用户鼠标！
struct HeadlessUi {
    ctx: Context,
    target: Offscreen,
    time: Instant,
}

impl HeadlessUi {
    fn new() -> Self {
        let fonts = crate::theme::build_fontset(&fxcore::config::AppConfig::default());
        let target = Offscreen::with_fonts(1440.0, 960.0, 1.0, &fonts).expect("创建离屏渲染目标（含思源黑体内嵌字体）");
        let mut ctx = Context::new(Theme::dark());
        ctx.set_system_dark(true);
        Self { ctx, target, time: Instant::now() }
    }

    fn step(&mut self, app: &mut FxClearApp, n: usize) {
        for _ in 0..n {
            self.time += Duration::from_millis(16);
            self.ctx.input.time = Some(self.time);
            self.ctx.frame(&mut self.target, app);
            self.clear_input_edges();
        }
    }

    fn clear_input_edges(&mut self) {
        self.ctx.input.pressed = false;
        self.ctx.input.released = false;
        self.ctx.input.down = false;
        self.ctx.input.secondary = false;
        self.ctx.input.middle_down = false;
        self.ctx.input.keys.clear();
        self.ctx.input.text.clear();
        self.ctx.input.scroll = 0.0;
        self.ctx.input.scroll_x = 0.0;
    }

    fn click_xy(&mut self, app: &mut FxClearApp, x: f32, y: f32) {
        self.step(app, 1);
        self.ctx.input.pointer = Some((x, y));
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.ctx.input.time = Some(self.time + Duration::from_millis(20));
        self.time += Duration::from_millis(20);
        self.ctx.frame(&mut self.target, app);
        self.clear_input_edges();

        self.ctx.input.released = true;
        self.ctx.input.down = false;
        self.time += Duration::from_millis(20);
        self.ctx.input.time = Some(self.time);
        self.ctx.frame(&mut self.target, app);
        self.clear_input_edges();
        self.step(app, 2);
    }

    /// 在当前可见的辅助功能树里查找 label 包含指定文字、且未禁用的控件矩形中心坐标
    fn find_control(&self, label_part: &str, roles: &[cpui::accesskit::Role]) -> Option<((f32, f32), bool)> {
        let tree = self.ctx.accessibility();
        for (_id, node) in &tree.nodes {
            let r = match node.role() {
                cpui::accesskit::Role::Button | cpui::accesskit::Role::Link | cpui::accesskit::Role::Tab | cpui::accesskit::Role::RadioButton
                | cpui::accesskit::Role::CheckBox | cpui::accesskit::Role::Switch | cpui::accesskit::Role::MenuItem => node.role(),
                other => other,
            };
            let _ = r;
            if !roles.contains(&node.role()) {
                continue;
            }
            if let Some(lbl) = node.label() {
                if lbl.contains(label_part) {
                    if let Some(b) = node.bounds() {
                        let cx = ((b.x0 + b.x1) * 0.5) as f32;
                        let cy = ((b.y0 + b.y1) * 0.5) as f32;
                        // 排除被滚动容器裁剪在视口之外的坐标（屏幕外/负坐标）
                        if cx >= 0.0 && cy >= 0.0 && cx <= 1440.0 && cy <= 960.0 {
                            return Some(((cx, cy), node.is_disabled()));
                        }
                    }
                }
            }
        }
        None
    }

    fn click_label(&mut self, app: &mut FxClearApp, label_part: &str) -> bool {
        let roles = [
            cpui::accesskit::Role::Button, cpui::accesskit::Role::Link, cpui::accesskit::Role::Tab,
            cpui::accesskit::Role::RadioButton, cpui::accesskit::Role::CheckBox, cpui::accesskit::Role::Switch,
        ];
        if let Some(((cx, cy), disabled)) = self.find_control(label_part, &roles) {
            if !disabled {
                self.click_xy(app, cx, cy);
                return true;
            }
        }
        false
    }

    fn has_label(&self, label_part: &str) -> bool {
        let tree = self.ctx.accessibility();
        tree.nodes.iter().any(|(_, n)| n.label().map(|l| l.contains(label_part)).unwrap_or(false))
    }
}

/// 跨进程/跨线程文件锁（flock）：防止同一测试二进制多线程并行跑时同时修改全局 HOME 变量导致串台
struct GlobalHomeLock {
    file: std::fs::File,
}

impl GlobalHomeLock {
    fn acquire() -> Self {
        use std::os::unix::io::AsRawFd;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open("/tmp/fxc-test-exclusive-home.lock")
            .expect("打开测试 HOME 排他锁文件");
        unsafe {
            libc::flock(f.as_raw_fd(), libc::LOCK_EX);
        }
        Self { file: f }
    }
}

impl Drop for GlobalHomeLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn with_sandbox_home<F: FnOnce()>(f: F) {
    let _lock = GlobalHomeLock::acquire();
    let orig = std::env::var("HOME").unwrap_or_else(|_| "/Users".into());
    let tmp = std::env::temp_dir().join(format!("fxc-ui-headless-home-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let _ = std::fs::create_dir_all(tmp.join("Library/Application Support/fxClear"));
    unsafe { std::env::set_var("HOME", &tmp) };
    // 用 catch_unwind 保证即使测试 panic，HOME 也一定恢复成用户真实 HOME，绝不把污染留给后续测试！
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    unsafe { std::env::set_var("HOME", &orig) };
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err(e) = res {
        std::panic::resume_unwind(e);
    }
}

#[test]
fn all_pages_render_and_safe_buttons_click_without_panic() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(0, None);
        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);

        // 1. 遍历侧栏所有菜单项，真实点击切换页面并渲染（覆盖全部 14 个侧栏路由）
        let nav_items = [
            ("应用卸载", 0usize), ("应用更新", 1), ("开发包清理", 2), ("Agent 缓存", 10),
            ("Git 大文件", 9), ("Docker 清理", 3), ("进程查看", 4), ("端口查看", 8),
            ("启动项管理", 11), ("权限与开关", 12), ("孤儿残留", 5), ("社交聊天缓存", 13),
            ("清理记录", 6), ("设置", 7),
        ];
        for (label, expected_page) in nav_items {
            let ok = h.click_label(&mut app, label);
            assert!(ok, "在侧栏里应能找到并可点击菜单「{label}」");
            assert_eq!(app.page, expected_page, "点击侧栏「{label}」应切换到页面 {expected_page}，实际 {}", app.page);
            h.step(&mut app, 3);
        }

        // 2. 端口页安全交互：切换「只看外部访问」开关按钮，状态必须翻转
        app.page = 8;
        app.ports_loading = true; // 锁住后台网络请求线程不启动，测试纯 UI 交互
        h.step(&mut app, 2);
        let before_ext = app.port_only_external;
        let clicked = h.click_label(&mut app, "只看外部访问") || h.click_label(&mut app, "仅看外部访问");
        assert!(clicked, "端口页应有点击到「只看外部访问」按钮");
        assert_ne!(app.port_only_external, before_ext, "点击后外部访问过滤状态应翻转");
        app.ports_loading = false;

        // 2b. Agent 页重扫保留手动勾选测试：用户取消了某项勾选，收到后台扫描完成消息时不应被重新勾上
        app.page = 10;
        app.agent_items = vec![fxcore::models::AgentCacheItem {
            id: "chk-1".into(), agent_id: "fake".into(), agent_name: "F".into(),
            kind: fxcore::models::AgentCacheKind::PureCache, title: "T1".into(), detail: "".into(),
            paths: vec!["/tmp/nonexistent-1".into()], size_bytes: 10, size_known: true,
            default_selected: true, risk: fxcore::models::RiskLevel::Safe, scan_extensions: vec![],
        }];
        app.agent_checked.clear(); // 用户手动全部取消勾选！
        let scan_finished_list = app.agent_items.clone();
        app.handle_msg(crate::worker::WorkerMsg::AgentItemsLoaded(scan_finished_list));
        assert!(app.agent_checked.is_empty(), "用户手动取消勾选后，后台重扫完成不应强行替用户重新勾选！");

        // 3. 设置页主题预设切换 Tab：点「浅岩灰」「石墨黑」实时切换配置值
        app.page = 7;
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "浅岩灰"), "设置页应能找到「浅岩灰」主题按钮");
        assert_eq!(app.config.theme_preset, "tundra_light", "点击「浅岩灰」应把 theme_preset 改为 tundra_light");
        assert!(h.click_label(&mut app, "石墨黑"));
        assert_eq!(app.config.theme_preset, "concrete");

        // 4. 应用卸载页：注入假的 AppTarget + LeftoverItem，测「全不选」与「卸载并清理…→确认弹窗→取消」闭环！
        app.page = 0;
        let fake_target = fxcore::models::AppTarget {
            id: "/tmp/fake-test.app".into(),
            name: "FakeTestApp".into(),
            bundle_id: "com.fxclear.fakeui".into(),
            version: "1.0".into(),
            path: "/tmp/fake-test.app".into(),
            size_bytes: 1024,
            size_known: true,
            source: fxcore::models::AppSource::UserApp,
            is_system: false,
            is_running: false,
            team_id: None,
            extra_tokens: vec![],
            brew_token: None,
        };
        app.selected_app = Some(fake_target.clone());
        app.leftovers = vec![fxcore::models::LeftoverItem::new(
            "/tmp/fake-test-leftover-cache", fxcore::models::LeftoverCategory::Caches,
            fxcore::models::RiskLevel::Safe, true, "测试缓存项", 1.0,
        )];
        app.checked = app.leftovers.iter().map(|i| i.id.clone()).collect();
        app.scanning = false;
        h.step(&mut app, 2);

        assert!(h.click_label(&mut app, "全不选"), "卸载详情区应有点击到「全不选」按钮");
        assert!(app.checked.is_empty(), "点击「全不选」后 checked 集合应为空");
        assert!(h.click_label(&mut app, "全选"));
        assert!(!app.checked.is_empty(), "点击「全选」后应重新勾选项");

        // 点击「卸载并清理…」打开确认弹窗
        assert!(h.click_label(&mut app, "卸载并清理…"), "应能点击到「卸载并清理…」按钮");
        assert!(app.pending_exec.is_some(), "点击「卸载并清理…」后 pending_exec 必须非空（已生成执行计划）");
        h.step(&mut app, 3);
        assert!(h.has_label("确认卸载并清理"), "屏幕上应真实渲染出「确认卸载并清理」对话框！");
        // 点「取消」关闭确认弹窗，验证不会执行删除！
        assert!(h.click_label(&mut app, "取消"), "确认弹窗中的「取消」按钮必须存在且可点击！");
        assert!(app.pending_exec.is_none(), "点击「取消」后 pending_exec 应清空，绝不执行删除");
        assert!(!app.exec_running, "点击「取消」绝不能触发后台删除线程");

        // 5. 社交页：验证刚修好的「聊天库整组入保险箱确认弹窗第一次点击就能弹出！」
        app.page = 13;
        app.social_loading = false;
        app.social_started = true;
        app.social_filter.clear();
        app.social_items = vec![fxcore::social_cleaner::SocialItem {
            id: "fake-l5-db".into(), app_id: "wecom".into(), app_name: "企业微信".into(),
            tier: fxcore::social_cleaner::SocialTier::ChatTextDatabase,
            title: "测试专用聊天数据库".into(), detail: "测试详情".into(),
            path: "/tmp/nonexistent-test-ChatDB".into(), size_bytes: 1024, size_known: true,
            default_selected: false, group_siblings: vec![],
        }];
        app.social_reset_target = None;
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "整组打包入保险箱"), "应能点击到「整组打包入保险箱」按钮");
        assert!(app.social_reset_target.is_some(), "点击后 social_reset_target 应被设置");
        h.step(&mut app, 3);
        assert!(h.has_label("确认整组重置"), "第一次点击后「确认整组重置」对话框必须立即在屏幕上渲染出来！（验证修复了弹窗顺序 bug）");
        assert!(h.click_label(&mut app, "取消"), "弹窗「取消」按钮必须存在并可点");
        assert!(app.social_reset_target.is_none(), "点击取消后 social_reset_target 必须清空");

        // 6. Git 页：注入假的大文件列表，测「执行大文件清理…」弹确认窗 → 取消不执行
        app.page = 9;
        app.git_blobs = vec![fxcore::git_cleaner::GitLargeBlob {
            sha: "a".repeat(40), size_bytes: 12 * 1024 * 1024,
            paths: vec!["big.bin".into()], primary_path: "big.bin".into(),
            in_head: false, head_path: String::new(), last_touch_date: "2026-01-01".into(),
            commit_refs: 3, in_remote_tracking_only: false,
        }];
        app.git_checked = app.git_blobs.iter().map(|b| b.sha.clone()).collect();
        app.git_repo = None; // 不绑定真实仓库，取消路径绝不触发任何 git 命令
        app.git_show_confirm = false;
        app.git_last_summary.clear();
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "执行大文件清理…"), "应能点击「执行大文件清理…」按钮");
        assert!(app.git_show_confirm, "点击后 git_show_confirm 应为 true");
        h.step(&mut app, 2);
        assert!(h.has_label("确认重写 Git 历史清除大对象"), "Git 确认弹窗应真实渲染在屏幕上");
        assert!(h.click_label(&mut app, "取消"), "应能点击「取消」");
        assert!(!app.git_show_confirm, "取消后 git_show_confirm 必须变为 false");
        assert!(!app.git_cleaning, "取消绝不能触发 git_cleaning 任务");

        // 7. 清理记录页：点「清空历史日志」打开弹窗并取消
        app.page = 6;
        app.confirm_clear_history = false;
        app.history = vec![fxcore::models::HistoryRecord {
            id: "hist-ui-test-1".into(), timestamp: 1, date_text: "2026-12-23".into(), title: "UI测试假记录".into(),
            mode: "保险箱暂存".into(), requested_count: 1, trashed_count: 0, deleted_count: 1,
            failed_count: 0, freed_bytes: 10, trashed_bytes: 0, failures: vec![],
        }];
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "清空历史日志"), "应能点击「清空历史日志」按钮");
        assert!(app.confirm_clear_history, "confirm_clear_history 应为 true");
        h.step(&mut app, 2);
        assert!(h.has_label("清空全部历史操作日志"), "确认弹窗应真实显示");
        assert!(h.click_label(&mut app, "取消"));
        assert!(!app.confirm_clear_history, "取消后状态复原");

        // 8. 权限与开关页：切换两个 Tab（过期权限/隐藏系统开关）都能无 panic 渲染
        app.page = 12;
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "隐藏系统开关"), "权限页应能点击「隐藏系统开关」tab");
        h.step(&mut app, 3);
        assert_eq!(app.priv_tab, 1, "点击后 priv_tab 应为 1");
        assert!(h.click_label(&mut app, "过期权限与通知残留"));
        assert_eq!(app.priv_tab, 0);

        println!("ALL HEADLESS UI TESTS PASSED (14 pages + modals + checkboxes + switches verified)");
    });
}

#[test]
fn execute_pending_main_pipeline_end_to_end_with_vault_restore() {
    with_sandbox_home(|| {
        let home = std::env::home_dir().unwrap();
        // 在沙盒内造一个模拟要清理的缓存目录与文件
        let cache_dir = home.join("Library/Caches/com.fxclear.fake-target");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("a.bin"), b"fake-cache-payload-123").unwrap();

        let mut app = FxClearApp::new_with_args(10, None);
        let mut h = HeadlessUi::new();

        // 用 Agent 缓存清理入口生成计划（走应用真实 PendingExec 结构）
        app.agent_started = true; // 阻止进入页面自动触发后台重扫覆盖测试数据
        app.agent_items = vec![fxcore::models::AgentCacheItem {
            id: "fake-agent-cache".into(), agent_id: "fake".into(), agent_name: "FakeAgent".into(),
            kind: fxcore::models::AgentCacheKind::PureCache, title: "测试 Agent 纯缓存".into(),
            detail: "测试用".into(), paths: vec![cache_dir.to_string_lossy().into_owned()],
            size_bytes: 21, size_known: true, default_selected: true, risk: fxcore::models::RiskLevel::Safe,
            scan_extensions: vec![],
        }];
        app.agent_checked.insert("fake-agent-cache".into());
        app.agent_mode_idx = 0; // 保险箱模式
        h.step(&mut app, 2);

        // 1. 真实点击底部「清理选中的 Agent 数据」按钮
        assert!(h.click_label(&mut app, "清理选中的 Agent 数据"), "底部执行按钮应可点击");
        assert!(app.pending_exec.is_some(), "点击后应进入待执行计划");
        h.step(&mut app, 2);
        assert!(h.has_label("确认清理选中的"), "应弹出确认执行对话框");

        // 2. 真实点击弹窗里的「确认执行」按钮
        assert!(h.click_label(&mut app, "确认执行"), "确认执行按钮必须真实存在且可点击！");
        assert!(app.pending_exec.is_none(), "确认后 pending_exec 应立即被消费（若仍为 Some 说明点击根本没触发执行！）");

        // 3. 驱动无头帧循环直到后台线程完成（收消息并 handle_msg，最多等 10 秒）
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.exec_running && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1); // ui() 内部会 try_iter 收 WorkerMsg::ExecDone 并 handle_msg
        }
        assert!(!app.exec_running, "后台清理任务必须在 10 秒内完成！如果卡在这里说明后台线程死锁了");
        assert!(!cache_dir.exists(), "执行完成后原缓存目录必须已移入保险箱！");
        assert_eq!(app.history.len(), 1, "完成后历史记录列表应立即包含新产生的清理记录");
        assert_eq!(app.history[0].title, "AI Agent 缓存清理（1 个文件项）", "历史记录标题应与发起页一致");

        // 4. 验证保险箱中出现了可还原批次
        assert_eq!(app.vault_batches.len(), 1, "保险箱列表应新增 1 个可还原批次");


        // 5. 通过 UI 进入清理记录页，点击「一键全部放回原处」按钮真实还原！
        app.page = 6;
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "一键全部放回原处"), "清理记录页的「一键全部放回原处」按钮必须可点击！");
        // 驱动循环直到保险箱任务完成
        let deadline2 = Instant::now() + Duration::from_secs(10);
        while app.vault_task_running && Instant::now() < deadline2 {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1);
        }
        assert!(!app.vault_task_running, "保险箱还原任务必须在限定时间内完成！");
        let restored_f = cache_dir.join("a.bin");
        assert_eq!(std::fs::read_to_string(&restored_f).unwrap(), "fake-cache-payload-123", "从界面点击「一键全部放回原处」后文件内容必须完整还原！");
        println!("✓ 主血管全链路实测通过：按钮点击 → 确认弹窗 → 后台清理入保险箱 → 历史记录生成 → 界面点击还原 → 文件原样复原！");
    });
}

#[test]
fn uninstall_pipeline_and_port_kill_double_confirm_verified() {
    with_sandbox_home(|| {
        let home = std::env::home_dir().unwrap();
        // 造一个假 App bundle 结构
        let app_dir = home.join("Applications/FakeDeleteMe.app");
        std::fs::create_dir_all(app_dir.join("Contents/MacOS")).unwrap();
        std::fs::write(app_dir.join("Contents/Info.plist"), b"<plist/>").unwrap();
        std::fs::write(app_dir.join("Contents/MacOS/FakeDeleteMe"), b"fake-binary").unwrap();

        let mut app = FxClearApp::new_with_args(0, None);
        app.apps_gen = 1; // 阻止第一帧自动重新扫描真实应用列表
        app.apps_loading = false;
        let mut h = HeadlessUi::new();

        let target = fxcore::models::AppTarget {
            id: app_dir.to_string_lossy().into_owned(),
            name: "FakeDeleteMe".into(), bundle_id: "com.fxclear.fakedeleteme".into(),
            version: "1.0".into(), path: app_dir.to_string_lossy().into_owned(),
            size_bytes: 100, size_known: true, source: fxcore::models::AppSource::UserApp,
            is_system: false, is_running: false, team_id: None, extra_tokens: vec![], brew_token: None,
        };
        let item = fxcore::models::LeftoverItem::new(
            &app_dir.to_string_lossy(), fxcore::models::LeftoverCategory::AppBundle,
            fxcore::models::RiskLevel::Standard, true, "应用本体", 1.0,
        );
        app.selected_app = Some(target.clone());
        app.leftovers = vec![item.clone()];
        app.checked = [item.id.clone()].into_iter().collect();
        app.scanning = false;
        app.app_mode_idx = 0; // 保险箱暂存
        h.step(&mut app, 2);

        // 点击「卸载并清理…」→「确认执行」
        assert!(h.click_label(&mut app, "卸载并清理…"), "卸载按钮应可点");
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "确认执行"), "确认执行按钮应可点");

        let deadline = Instant::now() + Duration::from_secs(10);
        while app.exec_running && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1);
        }
        assert!(!app.exec_running);
        assert!(!app_dir.exists(), "卸载执行后假 App 目录应移入保险箱");
        // 检查选中状态被正确清空（ExecDone 对 UninstallApp 的清场逻辑）
        assert!(app.selected_app.is_none(), "卸载成功后右侧选中 App 应清空（不再残留已删除 App 的详情）");

        // 去保险箱一键还原它
        app.page = 6;
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "一键全部放回原处"));
        let deadline2 = Instant::now() + Duration::from_secs(10);
        while app.vault_task_running && Instant::now() < deadline2 {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1);
        }
        assert!(app_dir.join("Contents/MacOS/FakeDeleteMe").exists(), "卸载进保险箱的 App 必须能一键完整还原回来！");
        println!("✓ 应用卸载完整计划生成→执行入箱→状态清场→一键还原全链路实测通过！");

        // ===== 端口页「强制结束」二次确认测试：用真实 sleep 子进程验证 =====
        let mut child = std::process::Command::new("/bin/sleep").arg("60").spawn().expect("启动测试用 sleep 子进程");
        let pid = child.id() as i32;

        app.page = 8;
        app.ports_loading = false;
        app.port_search.clear();
        app.port_map_selected = format!("TCP:{}:LISTEN", 39999);
        app.ports = vec![fxcore::port_mgr::PortBinding {
            id: format!("TCP:{}:LISTEN", 39999), proto: "TCP".into(), port: 39999, addr: "127.0.0.1".into(),
            state: "LISTEN".into(), exposed_lan: false,
            processes: vec![fxcore::port_mgr::PortProcess {
                pid, name: "sleep".into(), command: "sleep 60".into(),
                exe_path: "/bin/sleep".into(), cwd: home.to_string_lossy().into_owned(), rss_bytes: 1024,
                rx_bps: 0.0, tx_bps: 0.0, user: "test".into(), protected: false, protect_reason: "".into(), app_bundle: None,
            }],
            peers: vec![], has_external_access: false, external_lan_count: 0, external_public_count: 0,
            rx_bps: 0.0, tx_bps: 0.0,
        }];
        // 禁用自动刷新端口避免覆盖我们的假 sleep 进程数据
        app.last_port_refresh = Some(Instant::now());
        h.step(&mut app, 3);

        // 点击「强制结束」按钮
        assert!(h.click_label(&mut app, "强制结束"), "端口卡片里的「强制结束」按钮应可点击");
        h.step(&mut app, 2);
        // 验证 1：必须弹二次确认框，且此刻进程尚未被杀死！
        assert!(h.has_label("强制结束占用"), "点击「强制结束」必须先弹出二次确认框，绝不能直接杀进程！");
        let alive_check = std::process::Command::new("/bin/kill").args(["-0", &pid.to_string()]).output().unwrap().status.success();
        assert!(alive_check, "未确认前测试进程绝不应该被杀死！");

        // 点击「取消」→ 进程依然存活
        assert!(h.click_label(&mut app, "取消"));
        let alive_after_cancel = std::process::Command::new("/bin/kill").args(["-0", &pid.to_string()]).output().unwrap().status.success();
        assert!(alive_after_cancel, "点击取消后进程必须继续存活！");

        // 再次点击「强制结束」并点「确认强制结束」→ 进程必须真的被杀掉！
        // 先把搜索框设为 39999 确保 sleep 假端口可见
        app.port_search = "39999".into();
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "强制结束"));
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "确认强制结束"), "二次确认弹窗里的「确认强制结束」按钮必须存在且可点");

        // 等待子进程退出回收
        let d3 = Instant::now() + Duration::from_secs(5);
        let mut exited_ok = false;
        while Instant::now() < d3 {
            if let Ok(Some(_)) = child.try_wait() {
                exited_ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !exited_ok {
            let _ = child.kill();
            let _ = child.wait();
            panic!("点击「确认强制结束」后进程竟然没有被终止！确认按钮存在失效 bug！");
        }
        println!("✓ 端口强制结束二次确认实测通过：取消进程存活、确认后进程真实终止！");
    });
}

#[test]
fn sweep_all_safe_buttons_across_all_pages_no_panic() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(0, None);
        let mut h = HeadlessUi::new();
        h.step(&mut app, 2);

        // 允许点击的非破坏性纯本地状态按钮关键词（绝不点任何会真正删除文件/杀真实进程/弹密码框的按钮）
        let safe_words = [
            "全不选", "清空勾选", "只勾安全纯缓存", "只勾纯缓存与日志", "只勾默认", "全选可升级",
            "只看外部访问", "仅看外部访问", "只看有流量", "只看对局域网开放", "仅 App 进程",
            "显示 Apple 系统自带启动项", "自动保护未提交改动", "自动暂存并恢复",
        ];
        let tab_words = [
            "全部", "普通应用", "Brew", "运行中", "过期权限与通知残留", "隐藏系统开关",
            "全部启用", "当前用户", "系统守护", "已禁用（可恢复）", "仅监听中", "全部连接",
            "仅可一键升级 (Brew)", "全部应用更新渠道", "保险箱暂存", "移废纸篓", "彻底删除",
        ];

        for page_num in 0..=13usize {
            app.page = page_num;
            app.exec_running = false;
            // 锁定后台自动扫描开关避免真实后台请求干扰纯 UI 测试
            app.agent_started = true;
            app.dev_started = true;
            app.orphan_started = true;
            app.ports_started = true;
            app.priv_started = true;
            app.launch_started = true;
            app.social_started = true;
            app.toggles_loading = false;
            app.updates_loaded = true;
            h.step(&mut app, 2);

            let tree = h.ctx.accessibility();
            let mut targets: Vec<((f32, f32), String)> = Vec::new();
            for (_id, n) in &tree.nodes {
                if !matches!(n.role(), cpui::accesskit::Role::Button | cpui::accesskit::Role::Tab | cpui::accesskit::Role::RadioButton) {
                    continue;
                }
                if n.is_disabled() { continue; }
                let lbl = n.label().unwrap_or("").to_string();
                if lbl.is_empty() { continue; }
                let is_safe = safe_words.iter().any(|w| lbl == *w || lbl.starts_with(w)) || tab_words.contains(&lbl.as_str());
                if !is_safe { continue; }
                if let Some(b) = n.bounds() {
                    let cx = ((b.x0 + b.x1) * 0.5) as f32;
                    let cy = ((b.y0 + b.y1) * 0.5) as f32;
                    if cx >= 0.0 && cy >= 0.0 && cx <= 1440.0 && cy <= 960.0 {
                        targets.push(((cx, cy), lbl));
                    }
                }
            }
            // 只保留每个 label 的第一个位置去重，防重复点
            let mut seen = std::collections::HashSet::new();
            targets.retain(|(_, l)| seen.insert(l.clone()));

            for ((cx, cy), _lbl) in targets {
                h.click_xy(&mut app, cx, cy);
                // 如果误触打开了弹窗（不应发生，白名单不含弹窗按钮），立即取消退出以保证后续安全
                if app.pending_exec.is_some() {
                    app.pending_exec = None;
                    h.step(&mut app, 1);
                }
            }
        }
        assert!(!app.exec_running, "全页面安全按钮遍历绝不能触发任何后台删除任务 exec_running！");
        println!("✓ 14 个页面所有筛选/Tab/勾选类安全按钮逐一真实点击完成，零 panic、零误触后台任务！");
    });
}

#[test]
fn export_offscreen_screenshots_for_visual_check() {
    // 只在显式要求时导出（默认运行测试不额外写文件）
    if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(13, None);
        app.social_started = true;
        app.social_loading = false;
        app.social_items = vec![
            fxcore::social_cleaner::SocialItem {
                id: "s1".into(), app_id: "wecom".into(), app_name: "企业微信".into(),
                tier: fxcore::social_cleaner::SocialTier::PureCache, title: "账号档案 #1 · 内置功能离线资源包 (Publishsys)".into(),
                detail: "内置应用前端离线资源包，清理后下次用到自动下载，与聊天记录无关".into(),
                path: "~/Library/Containers/com.tencent.WeWorkMac/Data/Documents/Profiles/C0E2/Publishsys".into(),
                size_bytes: 161 * 1024 * 1024, size_known: true, default_selected: true, group_siblings: vec![],
            },
            fxcore::social_cleaner::SocialItem {
                id: "s2".into(), app_id: "wecom".into(), app_name: "企业微信".into(),
                tier: fxcore::social_cleaner::SocialTier::ChatMediaCache, title: "账号档案 #1 · 聊天图片缓存".into(),
                detail: "仅清除已缓存的聊天图片：文字聊天记录完整保留；旧图若服务端已过期将无法再查看。".into(),
                path: "~/Library/Containers/com.tencent.WeWorkMac/Data/Documents/Profiles/C0E2/Caches/Images".into(),
                size_bytes: 26 * 1024 * 1024, size_known: true, default_selected: false, group_siblings: vec![],
            },
            fxcore::social_cleaner::SocialItem {
                id: "s3".into(), app_id: "wecom".into(), app_name: "企业微信".into(),
                tier: fxcore::social_cleaner::SocialTier::ChatTextDatabase, title: "账号档案 #1 · 本机聊天文字数据库 (Messages1)".into(),
                detail: "这里存放加密的聊天文字数据库（Session.db 等，含 .db-wal 日志文件）。本工具绝不拆开删除单个数据库文件！".into(),
                path: "~/Library/Containers/com.tencent.WeWorkMac/Data/Documents/Profiles/C0E2/Messages1".into(),
                size_bytes: 57 * 1024 * 1024, size_known: true, default_selected: false, group_siblings: vec![],
            },
        ];
        app.social_checked.insert("s1".into());
        let mut h = HeadlessUi::new();
        h.step(&mut app, 6);
        let snap = h.target.snapshot();
        save_ppm("/tmp/social-preview.ppm", &snap);
        println!("saved social preview: {}x{}", snap.width, snap.height);

        // 端口页截图（模拟外部访问卡片）
        app.page = 8;
        app.ports_started = true;
        app.ports_loading = false;
        app.port_search = String::new();
        app.ports = vec![fxcore::port_mgr::PortBinding {
            id: "TCP:8080:LISTEN".into(), proto: "TCP".into(), port: 8080, addr: "*".into(),
            state: "LISTEN".into(), exposed_lan: true,
            processes: vec![fxcore::port_mgr::PortProcess {
                pid: 4321, name: "node".into(), command: "node /Users/test/project/server.js --port 8080".into(),
                exe_path: "/usr/local/bin/node".into(), cwd: "/Users/test/project".into(), rss_bytes: 120 * 1024 * 1024,
                rx_bps: 12_000.0, tx_bps: 4_500.0, user: "fitz".into(), protected: false, protect_reason: "".into(), app_bundle: None,
            }],
            peers: vec![], has_external_access: true, external_lan_count: 2, external_public_count: 0,
            rx_bps: 12_000.0, tx_bps: 4_500.0,
        }];
        app.port_only_lan = false;
        app.port_only_external = false;
        app.port_flow_only = false;
        app.last_port_refresh = Some(Instant::now());
        h.step(&mut app, 6);
        save_ppm("/tmp/ports-preview.ppm", &h.target.snapshot());
    });
}

fn save_ppm(path: &str, snap: &cpui::Snapshot) {
    let mut out = Vec::with_capacity(snap.width as usize * snap.height as usize * 3 + 32);
    out.extend_from_slice(format!("P6\n{} {}\n255\n", snap.width, snap.height).as_bytes());
    for &px in &snap.pixels {
        let r = ((px >> 16) & 0xFF) as u8;
        let g = ((px >> 8) & 0xFF) as u8;
        let b = (px & 0xFF) as u8;
        out.extend_from_slice(&[r, g, b]);
    }
    std::fs::write(path, out).unwrap();
}

#[test]
fn export_more_pages_for_visual_check() {
    if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    with_sandbox_home(|| {
        let mut h = HeadlessUi::new();
        let mut app = FxClearApp::new_with_args(12, None);
        // 端口修复后的复查图
        app.page = 8;
        app.ports_started = true;
        app.ports_loading = false;
        app.port_search = String::new();
        app.ports = vec![fxcore::port_mgr::PortBinding {
            id: "TCP:8080:LISTEN".into(), proto: "TCP".into(), port: 8080, addr: "*".into(),
            state: "LISTEN".into(), exposed_lan: true,
            processes: vec![fxcore::port_mgr::PortProcess {
                pid: 4321, name: "node".into(), command: "node /Users/test/project/server.js --port 8080".into(),
                exe_path: "/usr/local/bin/node".into(), cwd: "/Users/test/project".into(), rss_bytes: 120 * 1024 * 1024,
                rx_bps: 12_000.0, tx_bps: 4_500.0, user: "fitz".into(), protected: false, protect_reason: "".into(), app_bundle: None,
            }],
            peers: vec![], has_external_access: true, external_lan_count: 2, external_public_count: 0,
            rx_bps: 12_000.0, tx_bps: 4_500.0,
        }];
        app.last_port_refresh = Some(Instant::now());
        h.step(&mut app, 5);
        save_ppm("/tmp/ports-fixed.ppm", &h.target.snapshot());

        // 权限与开关 Tab 截图
        app.page = 12;
        app.priv_started = true;
        app.priv_tab = 1;
        app.tweaks_gk_supported = false;
        app.simple_toggles = fxcore::launch_tweaks::list_simple_toggles();
        app.toggles_loading = true; // 阻止视图层重新触发异步刷新覆盖测试页
        h.step(&mut app, 5);
        save_ppm("/tmp/tweaks-preview.ppm", &h.target.snapshot());
    });
}

#[test]
fn export_delta_upgrade_card_preview() {
    if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(7, None);
        app.update_checking = false;
        app.update_info = Some(fxcore::self_update::RemoteRelease {
            tag_name: "v0.99.0-test".into(), name: "澄净新版本".into(),
            body: "统一为唯一「下载增量包」升级渠道。".into(), published_at: "2026-12-23T05:28:00Z".into(),
            html_url: "https://github.com/fitzyyf/fxClear/releases/tag/v0.4.4".into(),
            assets: vec![fxcore::self_update::RemoteAsset {
                name: format!("chengjing-{}-to-0.99.0-test.cxdelta", fxcore::self_update::CURRENT_VERSION),
                browser_download_url: "https://example.com/a.cxdelta".into(), size: 2_396_000,
                digest: String::new(),
            }],
        });
        app.update_msg = "发现新版本 v0.99.0-test".into();
        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);
        // 滚动设置页到底部附近看版本卡片：直接模拟滚轮向下
        let tree = h.ctx.accessibility();
        for (_id, n) in &tree.nodes {
            if let Some(lbl) = n.label() {
                if lbl.contains("下载增量包并升级") || lbl.contains("方式一") || lbl.contains("方式二") {
                    println!("FOUND BTN: {:?}", lbl);
                }
            }
        }
        // 直接验证「方式一」「方式二」按钮在整页（即使未滚到视图内也算未挂载）已彻底不存在
        assert!(!tree.nodes.iter().any(|(_, n)| n.label().map(|l| l.contains("方式一") || l.contains("方式二") || l.contains("安装包升级")).unwrap_or(false)), "界面不应再出现方式一/方式二按钮");
        // 滚动到「版本与增量升级」区域截图
        h.ctx.input.pointer = Some((600.0, 500.0));
        for _ in 0..25 {
            h.ctx.input.scroll = -40.0;
            h.step(&mut app, 1);
            h.ctx.input.scroll = 0.0;
        }
        h.step(&mut app, 4);
        save_ppm("/tmp/update-card-preview.ppm", &h.target.snapshot());
    });
}
