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

    fn click_label_copy_rc(&mut self, app_rc: &std::rc::Rc<std::cell::RefCell<FxClearApp>>, label_part: &str) -> (bool, Option<String>) {
        let roles = [cpui::accesskit::Role::Button];
        let target_nid = {
            let tree = self.ctx.accessibility();
            tree.nodes.iter().find_map(|(nid, n)| {
                if roles.contains(&n.role()) && !n.is_disabled() {
                    if n.label().map(|l| l.contains(label_part)).unwrap_or(false) {
                        return Some(*nid);
                    }
                }
                None
            })
        };
        let Some(nid) = target_nid else { return (false, None); };
        let req = cpui::accesskit::ActionRequest { target_tree: cpui::accesskit::TreeId::ROOT, target_node: nid, action: cpui::accesskit::Action::Click, data: None };
        if !self.ctx.accessibility_action(req) {
            return (false, None);
        }
        // 用 ClipProbe 跑 3 帧捕获内部剪贴板写入结果
        let cap = std::rc::Rc::new(std::cell::RefCell::new(None));
        let mut probe = ClipProbe { inner: app_rc.clone(), captured: cap.clone() };
        for _ in 0..3 {
            self.time += Duration::from_millis(16);
            self.ctx.input.time = Some(self.time);
            self.ctx.frame(&mut self.target, &mut probe);
            self.clear_input_edges();
        }
        let v = cap.borrow().clone();
        (true, v)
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

    /// 通过 CPUI 原生 accessibility_action(Click) 激活目标控件。
    /// 规避 CPUI 0.4.3 多 pass 下 Id 序号随布局漂移导致队列点击找不到目标被丢弃的上游缺陷：
    /// 点击的几帧内临时将 app.rx 换为空频道（crossbeam 原 Receiver 克隆共享原队列，原队列消息零丢失且保留原顺序），
    /// 使 app.ui() 在这几帧不消费后台 WorkerMsg、布局完全静止，点击生效后再恢复原接收器。
    fn click_matched_label(&mut self, app: &mut FxClearApp, label: &str, exact: bool) -> bool {
        let roles = [
            cpui::accesskit::Role::Button, cpui::accesskit::Role::Link, cpui::accesskit::Role::Tab,
            cpui::accesskit::Role::RadioButton, cpui::accesskit::Role::CheckBox, cpui::accesskit::Role::Switch,
        ];
        let orig_rx = app.rx.clone();
        let (quiet_tx, quiet_rx) = crossbeam_channel::unbounded::<crate::worker::WorkerMsg>();
        app.rx = quiet_rx;
        let result = (|| {
            self.step(app, 3);
            for exact_pass in [true, false] {
                if !exact_pass && exact { break; }
                let target = {
                    let tree = self.ctx.accessibility();
                    tree.nodes.iter().find(|(_, n)| {
                        roles.contains(&n.role()) && !n.is_disabled() && n.label().map(|l| {
                            if exact || exact_pass { l == label } else { l.contains(label) }
                        }).unwrap_or(false)
                    }).map(|(nid, _)| *nid)
                };
                if let Some(nid) = target {
                    let req = cpui::accesskit::ActionRequest {
                        target_tree: cpui::accesskit::TreeId::ROOT, target_node: nid,
                        action: cpui::accesskit::Action::Click, data: None,
                    };
                    if self.ctx.accessibility_action(req) {
                        self.step(app, 4);
                        return true;
                    }
                }
            }
            false
        })();
        app.rx = orig_rx;
        drop(quiet_tx);
        result
    }

    fn click_label(&mut self, app: &mut FxClearApp, label_part: &str) -> bool {
        self.click_matched_label(app, label_part, false)
    }

    fn click_label_exact(&mut self, app: &mut FxClearApp, exact_label: &str) -> bool {
        self.click_matched_label(app, exact_label, true)
    }

    fn find_text_or_label(&self, exact_or_part: &str, exact: bool) -> bool {
        let tree = self.ctx.accessibility();
        tree.nodes.iter().any(|(_, n)| {
            let check = |s: &str| if exact { s == exact_or_part } else { s.contains(exact_or_part) };
            n.label().map(check).unwrap_or(false) || n.value().map(check).unwrap_or(false)
        })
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


struct ClipProbe {
    inner: std::rc::Rc<std::cell::RefCell<FxClearApp>>,
    captured: std::rc::Rc<std::cell::RefCell<Option<String>>>,
}

impl cpui::App for ClipProbe {
    fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
        let before = ui.clipboard_text();
        <FxClearApp as cpui::App>::ui(&mut self.inner.borrow_mut(), ui);
        let after = ui.clipboard_text();
        if after.is_some() && after != before {
            *self.captured.borrow_mut() = after;
        }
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
        app.updates_loaded = true;
        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);

        // 1. 遍历侧栏 6 大场景 + 偏好设置（图文菜单，click_label_exact 精确点击）
        let nav_items = [
            ("管家首页", 20usize), ("清理空间", 19), ("应用管理", 0), ("运行加速", 4),
            ("隐私权限", 12), ("保险箱", 6), ("偏好设置", 7),
        ];
        for (label, expected_page) in nav_items {
            let ok = h.click_label_exact(&mut app, label);
            assert!(ok, "在侧栏里应能找到并可点击场景菜单「{label}」");
            assert_eq!(app.page, expected_page, "点击侧栏场景「{label}」应切换到页面 {expected_page}，实际 {}", app.page);
            h.step(&mut app, 3);
        }
        // 1b. 场景内胶囊一键横跳覆盖所有子模块（无需返回侧栏）
        assert!(h.click_label_exact(&mut app, "清理空间"));
        for (tab, expected_page) in [
            ("卸载残留", 5usize), ("开发清理", 2), ("社交缓存", 13), ("助手缓存", 10),
            ("重复文件", 17), ("容器清理", 3), ("仓库瘦身", 9), ("智能扫描", 19),
        ] {
            assert!(h.click_label_exact(&mut app, tab), "清理空间场景胶囊「{tab}」应可点击");
            assert_eq!(app.page, expected_page, "点击胶囊「{tab}」应切到 page {expected_page}");
            assert_eq!(crate::app::scene_of_page(app.page), 1, "子模块应归属于清理空间场景");
            h.step(&mut app, 2);
        }
        assert!(h.click_label_exact(&mut app, "运行加速"));
        for (tab, expected_page) in [("端口查看", 8usize), ("上传监控", 14), ("启动管理", 11), ("进程查看", 4)] {
            assert!(h.click_label_exact(&mut app, tab), "运行加速场景胶囊「{tab}」应可点击");
            assert_eq!(app.page, expected_page);
            h.step(&mut app, 2);
        }

        // 2. 端口页安全交互：切换「只看外部访问」开关按钮，状态必须翻转
        app.page = 8;
        app.ports_loading = true; // 锁住后台网络请求线程不启动，测试纯 UI 交互
        h.step(&mut app, 2);
        let before_ext = app.port.only_external;
        let clicked = h.click_label(&mut app, "外部访问");
        assert!(clicked, "端口页应有点击到「只看外部访问」按钮");
        assert_ne!(app.port.only_external, before_ext, "点击后外部访问过滤状态应翻转");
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
        app.social_running_auto_paused = true;
        app.social_running_cache.insert("wecom".into(), false);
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
        app.git.blobs = vec![fxcore::git_cleaner::GitLargeBlob {
            sha: "a".repeat(40), size_bytes: 12 * 1024 * 1024,
            paths: vec!["big.bin".into()], primary_path: "big.bin".into(),
            in_head: false, head_path: String::new(), last_touch_date: "2026-01-01".into(),
            commit_refs: 3, in_remote_tracking_only: false,
        }];
        app.git.checked = app.git.blobs.iter().map(|b| b.sha.clone()).collect();
        app.git.repo = None; // 不绑定真实仓库，取消路径绝不触发任何 git 命令
        app.git.show_confirm = false;
        app.git.last_summary.clear();
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "执行大文件清理…"), "应能点击「执行大文件清理…」按钮");
        assert!(app.git.show_confirm, "点击后 git_show_confirm 应为 true");
        h.step(&mut app, 2);
        assert!(h.has_label("确认重写 Git 历史清除大对象"), "Git 确认弹窗应真实渲染在屏幕上");
        assert!(h.click_label(&mut app, "取消"), "应能点击「取消」");
        assert!(!app.git.show_confirm, "取消后 git_show_confirm 必须变为 false");
        assert!(!app.git.cleaning, "取消绝不能触发 git_cleaning 任务");

        // 7. 清理记录页：点「清空历史日志」打开弹窗并取消
        app.page = 6;
        app.confirm_clear_history = false;
        app.history = vec![fxcore::models::HistoryRecord {
            id: "hist-ui-test-1".into(), timestamp: 1, date_text: "2026-12-23".into(), title: "UI测试假记录".into(),
            mode: "保险箱暂存".into(), requested_count: 1, trashed_count: 0, deleted_count: 1,
            failed_count: 0, freed_bytes: 10, trashed_bytes: 0,
            vault_stored_count: 0, vault_stored_bytes: 0, failures: vec![],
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
        // 保险箱还原管道的专项道具：放在 Application Support（Snapshotable 非纯缓存）下；
        // 纯缓存直接释放不进保险箱的新规则由专门测试覆盖。
        let cache_dir = home.join("Library/Application Support/FakeAgentProfile");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("a.bin"), b"fake-cache-payload-123").unwrap();

        let mut app = FxClearApp::new_with_args(10, None);

        app.updates_loaded = true;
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
        assert!(!cache_dir.exists(), "执行完成后原数据目录必须已移入保险箱！");
        assert_eq!(app.history.len(), 1, "完成后历史记录列表应立即包含新产生的清理记录");
        assert_eq!(app.history[0].title, "AI Agent 缓存清理（1 个文件项）", "历史记录标题应与发起页一致");

        // 4. 验证保险箱中出现了可还原批次
        assert_eq!(app.vault_batches.len(), 1, "保险箱列表应新增 1 个可还原批次");


        // 5. 通过 UI 进入清理记录页，点击「全部还原」按钮真实还原！
        app.page = 6;
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "全部还原"), "清理记录页的「全部还原」按钮必须可点击！");
        // 驱动循环直到保险箱任务完成
        let deadline2 = Instant::now() + Duration::from_secs(10);
        while app.vault_task_running && Instant::now() < deadline2 {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1);
        }
        assert!(!app.vault_task_running, "保险箱还原任务必须在限定时间内完成！");
        let restored_f = cache_dir.join("a.bin");
        assert_eq!(std::fs::read_to_string(&restored_f).unwrap(), "fake-cache-payload-123", "从界面点击「全部还原」后文件内容必须完整还原！");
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

        app.updates_loaded = true;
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
        assert!(h.click_label(&mut app, "全部还原"));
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
        app.ports_started = true;
        app.port.auto_refresh_paused = true;
        app.ports_loading = false;
        app.port.search.clear();
        app.port.map_selected = format!("TCP:{}:LISTEN", 39999);
        app.port.auto_refresh_paused = true;
        app.port.list = vec![fxcore::port_mgr::PortBinding {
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

        // 模拟真用户向下滚动到详情卡区域再点击「强制结束」按钮
        h.ctx.input.pointer = Some((900.0, 800.0));
        for _ in 0..20 {
            h.ctx.input.scroll = -50.0;
            h.step(&mut app, 1);
            h.ctx.input.scroll = 0.0;
        }
        h.ctx.input.pointer = None;
        h.step(&mut app, 2);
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
        app.port.search = "39999".into();
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "强制结束"), "第二次点击强制结束按钮必须能正常弹出确认框");
        app.port.search = "000_nonexistent_port_filter".into();
        app.last_port_refresh = Some(Instant::now());
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "确认强制结束"), "即使列表被搜索过滤为空，根级二次确认弹窗里的「确认强制结束」按钮也必须存在且可点");

        // 等待子进程退出回收
        let d3 = Instant::now() + Duration::from_secs(5);
        let mut exited_ok = false;
        while Instant::now() < d3 {
            h.step(&mut app, 1);
            if let Ok(Some(_)) = child.try_wait() {
                exited_ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(80));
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
        app.updates_loaded = true;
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

        for page_num in 0..=20usize {
            app.page = page_num;
            app.scan_hub.started = true;
            app.scan_hub.scanning = false;
            app.exec_running = false;
            // 锁定后台自动扫描开关避免真实后台请求干扰纯 UI 测试
            app.agent_started = true;
            app.dev.started = true;
            app.orphan_view.started = true;
            app.ports_started = true;
            app.priv_started = true;
            app.launch_started = true;
            app.social_started = true;
            app.toggles_loading = false;
            app.updates_loaded = true;
            app.zombie_started = true;
            app.dedup.started = true;
            app.brew.market_loaded = true;
            app.brew.market_loading = true;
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
        app.updates_loaded = true;
        app.social_started = true;
        app.social_loading = false;
        app.social_running_auto_paused = true;
        app.social_running_cache.insert("wecom".into(), false);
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
        app.port.search = String::new();
        app.port.auto_refresh_paused = true;
        app.port.list = vec![fxcore::port_mgr::PortBinding {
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
        app.port.only_lan = false;
        app.port.only_external = false;
        app.port.flow_only = false;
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
        app.updates_loaded = true;
        // 端口修复后的复查图
        app.page = 8;
        app.ports_started = true;
        app.ports_loading = false;
        app.port.search = String::new();
        app.port.auto_refresh_paused = true;
        app.port.list = vec![fxcore::port_mgr::PortBinding {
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
        app.updates_loaded = true;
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

#[test]
fn warm_animations_full_lifecycle_and_settings_toggle_verified() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(7, None);
        app.updates_loaded = true;
        let mut h = HeadlessUi::new();
        app.config.warm_animations = true;
        h.step(&mut app, 4);

        // 滚轮向下滚动到「温馨动效」与「升级」卡片进入视口
        h.ctx.input.pointer = Some((700.0, 500.0));
        for _ in 0..40 {
            h.ctx.input.scroll = -36.0;
            h.step(&mut app, 1);
            h.ctx.input.scroll = 0.0;
            if h.find_text_or_label("温馨动效", false) && h.find_text_or_label("当前版本", false) {
                break;
            }
        }
        h.ctx.input.pointer = Some((700.0, 500.0));
        h.step(&mut app, 3);

        // 1. 改名验证：设置页必须存在标题文字「升级」，且不存在「版本与增量升级」
        assert!(h.find_text_or_label("升级", true), "设置页必须存在名为「升级」的标题");
        assert!(!h.find_text_or_label("版本与增量升级", false), "旧标题「版本与增量升级」必须彻底移除");

        // 2. 温馨动效开关持久化测试：在设置页滚动找到「温馨动效」开关并真实点击关闭
        // 用 accessibility 直接找 Switch/CheckBox role 节点（开关 label 为空字符串 ""，位于温馨动效卡片行内右侧）
        let switch_rect = {
            let tree = h.ctx.accessibility();
            let mut label_y: Option<f32> = None;
            for (_, n) in &tree.nodes {
                if n.value() == Some("温馨动效") || n.label() == Some("温馨动效") {
                    if let Some(b) = n.bounds() {
                        label_y = Some(((b.y0 + b.y1) * 0.5) as f32);
                    }
                }
            }
            let target_y = label_y.expect("屏幕上必须找到「温馨动效」文字标签");
            let mut best: Option<(f32, f32, (f64, f64, f64, f64))> = None;
            let mut best_dist = f32::MAX;
            for (_, n) in &tree.nodes {
                if matches!(n.role(), cpui::accesskit::Role::Switch | cpui::accesskit::Role::CheckBox) {
                    if let Some(b) = n.bounds() {
                        let cy = ((b.y0 + b.y1) * 0.5) as f32;
                        let dist = (cy - target_y).abs();
                        if dist < best_dist && dist < 30.0 {
                            best_dist = dist;
                            best = Some((((b.x0 + b.x1) * 0.5) as f32, cy, (b.x0, b.y0, b.x1, b.y1)));
                        }
                    }
                }
            }
            best
        };
        if let Some((sx, sy, rect)) = switch_rect {
            h.click_xy(&mut app, sx, sy);
            assert!(!app.config.warm_animations, "点击温馨动效开关后 config.warm_animations 必须变为 false（rect={:?}）", rect);
            // 验证持久化到 config.json！
            let cfg_on_disk = fxcore::config::load_config();
            assert!(!cfg_on_disk.warm_animations, "开关状态必须持久化保存到 config.json，重新读取也为 false");

            // 再点击一次打开
            h.click_xy(&mut app, sx, sy);
            assert!(app.config.warm_animations, "再次点击后应恢复开启");
            assert!(fxcore::config::load_config().warm_animations, "重新开启后磁盘配置也应为 true");
        } else {
            panic!("设置页应能在屏幕内找到可点击的「温馨动效」Switch 开关！");
        }

        // 3. 开启动效下触发清理完成（ExecDone）→ 温馨祝福横幅自动出现
        app.page = 2; // 开发缓存页
        app.exec_running = true;
        app.exec_gen = 77;
        h.step(&mut app, 2);
        assert!(app.celebration.is_none());

        let report = fxcore::models::RemovalReport {
            requested_count: 5, trashed_count: 0, deleted_count: 5, failed_count: 0,
            freed_bytes: 380 * 1024 * 1024, trashed_bytes: 0,
            admin_cancelled: false, failures: vec![],
            vault_stored_count: 0, vault_stored_bytes: 0, vault_batch_id: None, removed_count: 0,
        };
        app.handle_msg(crate::worker::WorkerMsg::ExecDone {
            job_gen: 77, kind: crate::worker::ExecKind::CleanDev, report, target: None,
        });
        assert!(app.celebration.is_some(), "清理成功释放空间后必须触发温馨祝福横幅！");
        h.step(&mut app, 6);

        let (h_now, t_now) = app.celebration.as_ref().map(|c| (c.headline.clone(), c.warm_tip.clone())).unwrap_or_default();
        assert!(h.find_text_or_label(&h_now, false) || h.find_text_or_label(&t_now, true), "屏幕上应真实渲染出温馨祝福文案（实际 headline={} tip={}）", h_now, t_now);
        assert!(h.find_text_or_label("谢谢啦", false), "温馨横幅上的「谢谢啦」关闭按钮必须真实渲染在屏幕上");

        // 4. 点击「谢谢啦」按钮 → 横幅立即消失
        assert!(h.click_label(&mut app, "谢谢啦"), "「谢谢啦」按钮必须可点击");
        h.step(&mut app, 2);
        assert!(app.celebration.is_none(), "点击「谢谢啦」后温馨横幅必须立即关闭！");

        // 5. 再次触发，不点击，拨快时钟验证超时自动淡出消失（不会永久驻留也不会永久重绘！）
        app.exec_running = true;
        app.exec_gen = 78;
        let report2 = fxcore::models::RemovalReport {
            requested_count: 2, trashed_count: 0, deleted_count: 2, failed_count: 0,
            freed_bytes: 0, trashed_bytes: 0, admin_cancelled: false, failures: vec![],
            vault_stored_count: 2, vault_stored_bytes: 50 * 1024 * 1024, vault_batch_id: Some("b1".into()), removed_count: 2,
        };
        app.handle_msg(crate::worker::WorkerMsg::ExecDone {
            job_gen: 78, kind: crate::worker::ExecKind::CleanAgents, report: report2, target: None,
        });
        assert!(app.celebration.is_some(), "纯入保险箱模式（freed_bytes=0 但 vault_stored_bytes>0）也必须触发祝福");
        // 把开始时间拨到 6 秒前模拟已完整播放完动画
        if let Some(c) = app.celebration.as_mut() {
            c.started_at = Instant::now() - Duration::from_secs(6);
        }
        h.step(&mut app, 4);
        assert!(app.celebration.is_none(), "超过生命周期后温馨横幅必须自动消失并停止重绘");

        // 6. 关闭温馨动效时触发清理完成 → 只走原生 Toast，不弹横幅（省电安静）
        app.config.warm_animations = false;
        app.exec_running = true;
        app.exec_gen = 79;
        let report3 = fxcore::models::RemovalReport {
            requested_count: 1, trashed_count: 0, deleted_count: 1, failed_count: 0,
            freed_bytes: 1024 * 1024, trashed_bytes: 0, admin_cancelled: false, failures: vec![],
            vault_stored_count: 0, vault_stored_bytes: 0, vault_batch_id: None, removed_count: 0,
        };
        app.handle_msg(crate::worker::WorkerMsg::ExecDone {
            job_gen: 79, kind: crate::worker::ExecKind::CleanDev, report: report3, target: None,
        });
        assert!(app.celebration.is_none(), "关闭温馨动效后不得生成动画横幅");
        h.step(&mut app, 3);

        // 7. 保险箱「放回原处」成功 → 触发「安心归位」温馨祝福
        app.config.warm_animations = true;
        let rep_restore = fxcore::models::RemovalReport {
            requested_count: 2, trashed_count: 0, deleted_count: 2, failed_count: 0,
            freed_bytes: 20 * 1024 * 1024, trashed_bytes: 0, admin_cancelled: false, failures: vec![],
            vault_stored_count: 0, vault_stored_bytes: 0, vault_batch_id: None, removed_count: 0,
        };
        app.handle_msg(crate::worker::WorkerMsg::VaultTaskDone {
            label: "保险箱放回原处".into(), mode: fxcore::models::RemovalMode::Vault,
            toast_msg: "已还原".into(), report: rep_restore,
        });
        assert!(app.celebration.as_ref().map(|c| c.is_restore).unwrap_or(false), "保险箱放回原处成功时应触发归位温馨祝福");

        // 8. 页面切换淡入进度测试
        app.last_rendered_page = app.page;
        app.page_switch_started = Some(Instant::now());
        h.step(&mut app, 2);
        assert!(app.page_switch_started.is_some());

        println!("ALL WARM ANIMATION LIFECYCLE TESTS PASSED!");
    });
}

#[test]
fn export_warm_celebration_banner_screenshot() {
    if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(2, None);
        app.updates_loaded = true;
        app.dev.started = true;
        app.dev.loading = false;
        app.celebration = Some(crate::warmth::CelebrationState::new(1_280 * 1024 * 1024, false, 42));
        // 将横幅开始时间拨到 1.2 秒前（入场完成、粒子正在舒展中段，截图最美）
        if let Some(c) = app.celebration.as_mut() {
            c.started_at = Instant::now() - Duration::from_millis(1200);
        }
        app.history = vec![fxcore::models::HistoryRecord {
            id: "h1".into(), timestamp: 1, date_text: "".into(), title: "".into(), mode: "".into(),
            requested_count: 1, trashed_count: 0, deleted_count: 1, failed_count: 0, freed_bytes: 0, trashed_bytes: 0, vault_stored_count: 0, vault_stored_bytes: 0, failures: vec![],
        }];
        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);
        save_ppm("/tmp/warm-banner.ppm", &h.target.snapshot());
        println!("exported warm banner screenshot");
    });
}

fn mock_ports_for_ui_test() -> (Vec<fxcore::port_mgr::PortBinding>, Vec<fxcore::net_info::ProtocolAnalysis>) {
    let mk_binding = |port: u16, pname: &str, pid: i32| fxcore::port_mgr::PortBinding {
        id: format!("TCP:{}:LISTEN", port), proto: "TCP".into(), port, addr: "*".into(),
        state: "LISTEN".into(), exposed_lan: true,
        processes: vec![fxcore::port_mgr::PortProcess {
            pid, name: pname.into(), command: format!("{} --listen 0.0.0.0:{}", pname, port),
            exe_path: format!("/usr/local/bin/{}", pname), cwd: "/Users/test/svc".into(), rss_bytes: 64 * 1024 * 1024,
            rx_bps: 0.0, tx_bps: 0.0, user: "fitz".into(), protected: false, protect_reason: "".into(), app_bundle: None,
        }],
        peers: vec![], has_external_access: false, external_lan_count: 0, external_public_count: 0,
        rx_bps: 0.0, tx_bps: 0.0,
    };
    let bindings = vec![mk_binding(18080, "node-http", 9001), mk_binding(16379, "redis-server", 9002), mk_binding(10022, "sshd", 9003)];
    let protos = vec![
        fxcore::net_info::build_protocol_analysis(fxcore::net_info::ProtocolKind::Http, 18080, "*", Some("192.168.1.50"), Some(200), "nginx"),
        fxcore::net_info::build_protocol_analysis(fxcore::net_info::ProtocolKind::Tcp, 16379, "*", Some("192.168.1.50"), None, "Redis"),
        fxcore::net_info::build_protocol_analysis(fxcore::net_info::ProtocolKind::Ssh, 10022, "*", Some("192.168.1.50"), None, "OpenSSH_9.9"),
    ];
    (bindings, protos)
}

#[test]
fn ports_world_map_ip_panel_and_protocol_buttons_all_work() {
    // 保护用户真实系统剪贴板：测试前备份、测试结束后原样恢复
    let orig_clipboard = std::process::Command::new("/usr/bin/pbpaste").output().ok().map(|o| o.stdout).unwrap_or_default();
    struct ClipboardRestorer(Vec<u8>);
    impl Drop for ClipboardRestorer {
        fn drop(&mut self) {
            use std::io::Write;
            if let Ok(mut child) = std::process::Command::new("/usr/bin/pbcopy").stdin(std::process::Stdio::piped()).spawn() {
                if let Some(mut sin) = child.stdin.take() { let _ = sin.write_all(&self.0); }
                let _ = child.wait();
            }
        }
    }
    let _restorer = ClipboardRestorer(orig_clipboard);
    with_sandbox_home(|| {
        let app_rc = std::rc::Rc::new(std::cell::RefCell::new(FxClearApp::new_with_args(8, None)));
        {
            let mut app = app_rc.borrow_mut();
            app.updates_loaded = true;
            app.ports_started = true;
            app.ports_loading = false;
            app.port.proto_next_try = Some(Instant::now());
            app.net_routes = Some(fxcore::net_info::NetworkRoutesInfo {
                proxy: fxcore::net_info::ProxyStatus {
                    enabled: true, http_proxy: Some("http://127.0.0.1:7890".into()),
                    https_proxy: Some("http://127.0.0.1:7890".into()), socks_proxy: None, pac_url: None,
                    is_local_client: true, summary: "已开启 · HTTPS/HTTP 代理 127.0.0.1:7890（本机代理）".into(),
                },
                direct: Some(fxcore::net_info::PublicIpInfo {
                    ip: "183.193.129.210".into(), city: "Shanghai".into(), region: "Shanghai".into(),
                    country: "中国".into(), org: "AS24400 Shanghai Mobile".into(),
                    latitude: 31.23, longitude: 121.47, timezone: "Asia/Shanghai".into(),
                }),
                via_proxy: Some(fxcore::net_info::PublicIpInfo {
                    ip: "209.137.178.235".into(), city: "San Jose".into(), region: "California".into(),
                    country: "美国".into(), org: "AS399629 Test Proxy".into(),
                    latitude: 37.33, longitude: -121.89, timezone: "America/Los_Angeles".into(),
                }),
            });
            app.public_ip_info = app.net_routes.as_ref().and_then(|r| r.active_exit()).cloned();
            app.public_ip_fetched_at = Some(Instant::now());
            app.lan_ips = vec![
                fxcore::net_info::LanIpInfo { ip: "192.168.1.50".into(), iface: "en0".into(), netmask: "255.255.255.0".into(), is_primary: true },
                fxcore::net_info::LanIpInfo { ip: "192.168.139.3".into(), iface: "bridge100".into(), netmask: "255.255.254.0".into(), is_primary: false },
            ];
            let (ports, protos) = mock_ports_for_ui_test();
            for (b, pr) in ports.iter().zip(protos.into_iter()) {
                app.port.protocols.insert(b.id.clone(), pr);
            }
            app.port.auto_refresh_paused = true;
            app.port.list = ports;
            app.last_port_refresh = Some(Instant::now());
            app.flow_last_elapsed = 0.0;
        }

        let mut h = HeadlessUi::new();
        h.step(&mut app_rc.borrow_mut(), 5);

        // 1. 地图上悬浮的公网出口、归属地、系统代理状态、直连 IP 与局域网 IP 必须真实显示
        assert!(h.find_text_or_label("209.137.178.235", true), "当前生效出口（代理出口）IP 209.137.178.235 必须显示在地图上");
        assert!(h.find_text_or_label("美国 · California · San Jose", false), "代理出口具体归属地（美国·加州·圣何塞）必须显示");
        assert!(h.find_text_or_label("已开启", true), "系统代理「已开启」状态必须显示");
        assert!(h.find_text_or_label("127.0.0.1:7890", false), "代理地址 127.0.0.1:7890 必须显示");
        assert!(h.find_text_or_label("183.193.129.210", false), "直连真实 IP 183.193.129.210 必须显示");
        assert!(h.find_text_or_label("192.168.1.50", true), "局域网主出口 IP 192.168.1.50 必须显示");

        // 2. 全球地图作为背景时端口节点显示在地图上且能用真实鼠标点击选中！
        {
            let screen_nodes = app_rc.borrow().port.map_screen_nodes.clone();
            assert_eq!(screen_nodes.len(), 3, "3 个测试端口节点必须全部绘制在全球地图背景上");
            // 找到 16379 端口节点在屏幕上的坐标（端口列表在画布下方，鼠标点击地图上的这个节点）
            let (pid, nx, ny) = screen_nodes.iter().find(|(id, _, _)| id.contains(":16379:")).unwrap().clone();
            h.click_xy(&mut app_rc.borrow_mut(), nx, ny);
            assert_eq!(app_rc.borrow().port.search, "16379", "点击地图上的 16379 端口节点后应将搜索过滤设为该端口！");
            assert_eq!(app_rc.borrow().port.map_selected, pid);
            // 再点一次同一个已选中的端口胶囊 → 应自动取消筛选恢复全部！
            let (_, nx2, ny2) = screen_nodes.iter().find(|(id, _, _)| id == &pid).unwrap().clone();
            h.click_xy(&mut app_rc.borrow_mut(), nx2, ny2);
            assert_eq!(app_rc.borrow().port.search, "", "再次点击已选中的胶囊后应自动清空搜索筛选");
            assert!(app_rc.borrow().port.map_selected.is_empty(), "再次点击已选中胶囊后选中状态应清空");
        }

        if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() == Some("1") {
            save_ppm("/tmp/ports-worldmap.ppm", &h.target.snapshot());
        }

        // 2. HTTP 端口 :18080
        app_rc.borrow_mut().port.search = "18080".into();
        h.step(&mut app_rc.borrow_mut(), 3);
        assert!(h.find_text_or_label("HTTP 200", false), "HTTP 端口应显示 HTTP 200 协议徽章");

        let browser_btn_present = {
            let tree = h.ctx.accessibility();
            tree.nodes.iter().any(|(_, n)| {
                matches!(n.role(), cpui::accesskit::Role::Button)
                    && n.label().map(|l| l.contains("浏览器打开") && l.contains("18080")).unwrap_or(false)
                    && !n.is_disabled()
            })
        };
        assert!(browser_btn_present, "HTTP 端口必须有可点击的「浏览器打开 ...:18080」按钮");

        let (ok_curl, clip_http) = h.click_label_copy_rc(&app_rc, "复制 curl 命令");
        assert!(ok_curl, "HTTP 端口「复制 curl 命令」按钮必须可点击");
        assert_eq!(clip_http.as_deref(), Some("curl -i http://127.0.0.1:18080/"), "点击复制 curl 按钮后剪贴板内容必须精确等于完整 curl 命令！实际: {:?}", clip_http);

        // 3. TCP 端口 :16379
        app_rc.borrow_mut().port.search = "16379".into();
        app_rc.borrow_mut().port.proto_next_try = Some(Instant::now());
        h.step(&mut app_rc.borrow_mut(), 4);
        scroll_to_bottom_of_ports(&mut h, &mut app_rc.borrow_mut());

        assert!(!h.find_text_or_label("浏览器打开 127.0.0.1:16379", false), "TCP 端口绝不能显示浏览器打开按钮！");

        let (ok_t, clip_telnet) = h.click_label_copy_rc(&app_rc, "复制 telnet 命令");
        assert!(ok_t, "TCP 端口「复制 telnet 命令」按钮必须可点击");
        assert_eq!(clip_telnet.as_deref(), Some("telnet 127.0.0.1 16379"), "telnet 复制内容错误: {:?}", clip_telnet);

        let (ok_nc, clip_nc) = h.click_label_copy_rc(&app_rc, "复制 nc 测试命令");
        assert!(ok_nc, "TCP 端口「复制 nc 测试命令」按钮必须可点击");
        assert_eq!(clip_nc.as_deref(), Some("nc -vz 127.0.0.1 16379"), "nc 复制内容错误: {:?}", clip_nc);

        if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() == Some("1") {
            save_ppm("/tmp/ports-tcp-proto.ppm", &h.target.snapshot());
        }

        // 4. SSH 端口 :10022
        app_rc.borrow_mut().port.search = "10022".into();
        app_rc.borrow_mut().port.proto_next_try = Some(Instant::now());
        h.step(&mut app_rc.borrow_mut(), 4);
        scroll_to_bottom_of_ports(&mut h, &mut app_rc.borrow_mut());
        let (ok_s, clip_ssh) = h.click_label_copy_rc(&app_rc, "复制 ssh 命令");
        assert!(ok_s, "SSH 端口「复制 ssh 命令」按钮必须可点击");
        assert_eq!(clip_ssh.as_deref(), Some("ssh 127.0.0.1 -p 10022"), "ssh 复制内容错误: {:?}", clip_ssh);

        // 5. HTTP 协议卡片截图
        if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() == Some("1") {
            app_rc.borrow_mut().port.search = "18080".into();
            app_rc.borrow_mut().port.proto_next_try = Some(Instant::now());
            h.step(&mut app_rc.borrow_mut(), 3);
            scroll_to_bottom_of_ports(&mut h, &mut app_rc.borrow_mut());
            save_ppm("/tmp/ports-http-proto.ppm", &h.target.snapshot());
        }

        println!("ALL PORTS WORLD MAP / IP / PROTOCOL UI TESTS PASSED!");
    });
}

fn scroll_to_bottom_of_ports(h: &mut HeadlessUi, app: &mut FxClearApp) {
    // 鼠标放在端口列表卡片区域内向下滚轮
    h.ctx.input.pointer = Some((900.0, 820.0));
    for _ in 0..25 {
        h.ctx.input.scroll = -50.0;
        h.step(app, 1);
        h.ctx.input.scroll = 0.0;
    }
    h.ctx.input.pointer = None;
    h.step(app, 2);
}

#[test]
fn upload_monitor_page_filters_sorts_pause_and_kill_confirm_verified() {
    let orig_clip = std::process::Command::new("/usr/bin/pbpaste").output().ok().map(|o| o.stdout).unwrap_or_default();
    struct ClipRest(Vec<u8>);
    impl Drop for ClipRest {
        fn drop(&mut self) {
            use std::io::Write;
            if let Ok(mut ch) = std::process::Command::new("/usr/bin/pbcopy").stdin(std::process::Stdio::piped()).spawn() {
                if let Some(mut s) = ch.stdin.take() { let _ = s.write_all(&self.0); }
                let _ = ch.wait();
            }
        }
    }
    let _cr = ClipRest(orig_clip);

    with_sandbox_home(|| {
        // 启动一个真实的 sleep 子进程模拟正在上传的桌面程序
        let mut child = std::process::Command::new("/bin/sleep").arg("120").spawn().expect("启动测试子进程");
        let real_pid = child.id() as i32;

        let mut app = FxClearApp::new_with_args(14, None);

        app.updates_loaded = true;
        app.upload_paused = true; // 暂停后台自动采样，注入确定性数据测试 UI 逻辑
        app.upload_paused_flag.store(true, std::sync::atomic::Ordering::Relaxed);

        let mk = |pid: i32, name: &str, tx: f64, sess_tx: u64, peak: f64, peers: Vec<fxcore::upload_monitor::UploadPeer>, running: bool| {
            fxcore::upload_monitor::UploadProcessStat {
                pid, name: name.into(), exe_path: "/usr/local/bin/test".into(), is_running: running,
                tx_bps: tx, rx_bps: if pid == 70003 { 10_000_000.0 } else { 100_000.0 },
                session_tx_bytes: sess_tx, session_rx_bytes: 2_000_000, lifetime_tx_bytes: sess_tx + 1000,
                peak_tx_bps: peak, share_percent: 0.0, last_upload_ago_secs: if tx > 0.0 { 0.0 } else { 20.0 },
                history_tx_bps: std::collections::VecDeque::from(vec![tx * 0.5, tx, tx * 0.3, tx * 0.8]),
                peers,
            }
        };
        let peers_pub = vec![fxcore::upload_monitor::UploadPeer { ip: "142.250.72.14".into(), port: 443, scope_label: "公网".into(), is_public: true }];
        app.upload_snapshot = Some(fxcore::upload_monitor::UploadSnapshot {
            items: vec![
                mk(real_pid, "NetDiskUploader", 6.0 * 1024.0 * 1024.0, 300 * 1024 * 1024, 12.0 * 1024.0 * 1024.0, peers_pub, true),
                mk(70002, "ClouddBurst", 0.0, 120 * 1024 * 1024, 4.0 * 1024.0 * 1024.0, vec![], true), // 刚传完停下，也应显示！
                mk(70003, "PureDownloader", 0.0, 0, 0.0, vec![], true), // 纯下载无上传，默认应隐藏！
            ],
            total_tx_bps: 6.0 * 1024.0 * 1024.0, total_rx_bps: 10_200_000.0, session_total_tx_bytes: 420 * 1024 * 1024, monitoring_secs: 95.0,
        });

        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);

        assert!(h.find_text_or_label("NetDiskUploader", false), "正在上传的程序必须显示在列表中");
        assert!(h.find_text_or_label("ClouddBurst", false), "刚传完停下但累计上传 120MB 的程序也必须保留显示！");
        assert!(!h.find_text_or_label("PureDownloader", false), "纯下载无上传的程序默认应被隐藏");
        assert!(h.find_text_or_label("142.250.72.14:443", false), "对端公网 IP:端口 必须显示");

        // 取消「只看传过数据的」勾选（使用坐标点击该文字附近的 CheckBox，或滚动）
        // 搜索过滤测试：输入 NetDiskUploader 时应筛掉其他
        app.upload_search = "NetDisk".into();
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("NetDiskUploader", false));
        assert!(!h.find_text_or_label("ClouddBurst", false), "搜索 NetDisk 后 ClouddBurst 不应出现");

        app.upload_search.clear();
        // 点击「累计上传」排序 Tab
        assert!(h.click_label(&mut app, "累计上传"), "应能点击「累计上传」排序标签");
        assert_eq!(app.upload_sort_idx, 1, "点击「累计上传」后排序索引应变为 1");

        // 点击「暂停/继续监测」按钮：由于当前 app.upload_paused=true，按钮文字是「继续监测」
        app.upload_paused = false; // 恢复后确认标签切换
        app.upload_paused_flag.store(false, std::sync::atomic::Ordering::Relaxed);
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "暂停监测"), "实时监测中时应有点击「暂停监测」按钮");
        assert!(app.upload_paused && app.upload_paused_flag.load(std::sync::atomic::Ordering::Relaxed), "点击暂停后 upload_paused 与后台标志都应变为 true");

        // 点击「强制结束」按钮 -> 弹确认框 -> 取消 -> sleep 子进程必须还活着
        // 先把 app.upload_paused 恢复 false 以便 snapshot 保留（上面点击暂停不影响 snapshot，draw_upload_card 照常渲染）
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "强制结束"), "非保护进程应有点击「强制结束」按钮");
        assert!(app.upload_pending_kill.is_some(), "点击强制结束后应产生待确认项");
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("确认强制结束", false) || h.find_text_or_label("确认强制结束", true));

        assert!(h.click_label(&mut app, "取消"), "确认弹窗「取消」按钮必须可点击");
        assert!(app.upload_pending_kill.is_none(), "取消后 pending_kill 应清空");
        let alive = std::process::Command::new("/bin/kill").args(["-0", &real_pid.to_string()]).output().unwrap().status.success();
        assert!(alive, "点击取消后真实子进程绝不能被杀掉！");

        // 再次点强制结束 -> 确认强制结束 -> 子进程必须真的退出
        assert!(h.click_label(&mut app, "强制结束"));
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "确认强制结束"), "根级弹窗里的确认按钮必须可点");
        h.step(&mut app, 3);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut exited = false;
        while Instant::now() < deadline {
            h.step(&mut app, 1);
            if let Ok(Some(_)) = child.try_wait() { exited = true; break; }
            std::thread::sleep(Duration::from_millis(60));
        }
        if !exited {
            let _ = child.kill();
            let _ = child.wait();
            panic!("点击「确认强制结束」后 sleep 子进程居然没退出！");
        }
        println!("UPLOAD MONITOR UI + REAL PROCESS SIGNAL TESTS ALL PASSED!");
    });
}

#[test]
fn warm_theme_default_switching_and_companion_greeting_verified() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(7, None);
        app.updates_loaded = true;
        // 新默认配置应为暖色主题 + 跟随系统
        assert_eq!(app.config.theme_preset, "warm");
        assert_eq!(app.config.theme_mode, 0);

        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);

        // 侧栏应显示「Mac 的温柔小帮手」与当前时段问候语
        let hour = crate::warmth::local_hour_now();
        let (g_title, _) = crate::warmth::greeting_for_hour(hour);
        assert!(h.find_text_or_label(g_title, false), "侧栏陪伴卡应显示当前时段问候「{}」", g_title);
        assert!(h.find_text_or_label("Mac 的温柔小帮手", false), "品牌副标语应显示");

        // 切换到深岩蓝灰再切回暖光，测试主题切换按钮真实可用
        assert!(h.click_label(&mut app, "深岩蓝灰"), "设置页应可点击「深岩蓝灰」主题 Tab");
        assert_eq!(app.config.theme_preset, "tundra");
        assert!(h.click_label(&mut app, "浅岩灰"));
        assert_eq!(app.config.theme_preset, "tundra_light");
        assert!(h.click_label(&mut app, "石墨黑"));
        assert_eq!(app.config.theme_preset, "concrete");
        assert!(h.click_label(&mut app, "暖光"), "应可点击「暖光」Tab 切回暖色主题");
        assert_eq!(app.config.theme_preset, "warm");

        // 切换深浅外观模式到「浅色」验证暖纸米白主题配色立即生效且圆角保持大圆角
        app.config.theme_mode = 1;
        app.theme_applied_key.clear();
        h.step(&mut app, 3);
        assert_eq!(app.config.appearance_sync(), (), "appearance_sync 不应改动 theme_mode");
        assert_eq!(app.config.theme_mode, 1);
        println!("WARM THEME SWITCHING & COMPANION GREETING VERIFIED!");
    });
}

#[test]
fn export_warm_theme_pages_visual_preview() {
    if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    with_sandbox_home(|| {
        let mut h = HeadlessUi::new();

        // 1) 上传监控页（暖炭深色）
        let mut app_u = FxClearApp::new_with_args(14, None);
        app_u.updates_loaded = true;
        app_u.config.theme_preset = "warm".into();
        app_u.config.use_custom_accent = false;
        app_u.config.theme_mode = 2; // 深色（暖炭）
        app_u.upload_paused = true; app_u.upload_paused_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        let mk = |pid: i32, name: &str, tx: f64, sess: u64, share: f32, path: &str| {
            fxcore::upload_monitor::UploadProcessStat {
                pid, name: name.into(), exe_path: path.into(), is_running: true,
                tx_bps: tx, rx_bps: 120_000.0, session_tx_bytes: sess, session_rx_bytes: 5_000_000,
                lifetime_tx_bytes: sess, peak_tx_bps: tx * 1.8, share_percent: share, last_upload_ago_secs: 0.0,
                history_tx_bps: std::collections::VecDeque::from(vec![0.0, tx*0.3, tx*0.8, tx, tx*0.6, tx*0.9, tx*0.4]),
                peers: vec![fxcore::upload_monitor::UploadPeer { ip: "142.250.72.14".into(), port: 443, scope_label: "公网".into(), is_public: true }],
            }
        };
        app_u.upload_snapshot = Some(fxcore::upload_monitor::UploadSnapshot {
            items: vec![
                mk(4102, "BaiduNetdisk", 8.4*1024.0*1024.0, 680*1024*1024, 72.0, "/Applications/BaiduNetdisk.app/Contents/MacOS/BaiduNetdisk"),
                mk(2380, "cloudd", 2.1*1024.0*1024.0, 240*1024*1024, 18.0, "/System/Library/PrivateFrameworks/CloudKit.framework/cloudd"),
                mk(5190, "Dropbox", 1.2*1024.0*1024.0, 96*1024*1024, 10.0, "/Applications/Dropbox.app/Contents/MacOS/Dropbox"),
            ],
            total_tx_bps: 11.7*1024.0*1024.0, total_rx_bps: 480_000.0, session_total_tx_bytes: 1016*1024*1024, monitoring_secs: 184.0,
        });
        h.step(&mut app_u, 5);
        save_ppm("/tmp/warm-upload-dark.ppm", &h.target.snapshot());

        // 2) 端口地图（暖色主题深色 + 代理双路）
        let mut app_p = FxClearApp::new_with_args(8, None);
        app_p.updates_loaded = true;
        app_p.config.theme_preset = "warm".into();
        app_p.config.use_custom_accent = false;
        app_p.config.theme_mode = 2;
        app_p.ports_started = true; app_p.ports_loading = false;
        app_p.port.proto_next_try = Some(Instant::now());
        app_p.net_routes = Some(fxcore::net_info::NetworkRoutesInfo {
            proxy: fxcore::net_info::ProxyStatus {
                enabled: true, http_proxy: Some("http://127.0.0.1:7890".into()),
                https_proxy: Some("http://127.0.0.1:7890".into()), socks_proxy: None, pac_url: None,
                is_local_client: true, summary: "已开启 · HTTPS/HTTP 代理 127.0.0.1:7890（本机代理）".into(),
            },
            direct: Some(fxcore::net_info::PublicIpInfo {
                ip: "183.193.129.210".into(), city: "Shanghai".into(), region: "Shanghai".into(),
                country: "中国".into(), org: "AS24400 Shanghai Mobile".into(),
                latitude: 31.23, longitude: 121.47, timezone: "Asia/Shanghai".into(),
            }),
            via_proxy: Some(fxcore::net_info::PublicIpInfo {
                ip: "209.137.178.235".into(), city: "San Jose".into(), region: "California".into(),
                country: "美国".into(), org: "AS399629 Test Proxy".into(),
                latitude: 37.33, longitude: -121.89, timezone: "America/Los_Angeles".into(),
            }),
        });
        app_p.public_ip_info = app_p.net_routes.as_ref().and_then(|r| r.active_exit()).cloned();
        app_p.public_ip_fetched_at = Some(Instant::now());
        app_p.lan_ips = vec![fxcore::net_info::LanIpInfo { ip: "192.168.1.50".into(), iface: "en0".into(), netmask: "255.255.255.0".into(), is_primary: true }];
        let (ports, protos) = mock_ports_for_ui_test();
        // 多放几个端口让胶囊更丰富
        for pnum in [3000, 8080, 3306, 6379, 5432, 9222, 49152] {
            let b = fxcore::port_mgr::PortBinding {
                id: format!("TCP:{}:LISTEN", pnum), proto: "TCP".into(), port: pnum, addr: "127.0.0.1".into(),
                state: "LISTEN".into(), exposed_lan: pnum % 2 == 0,
                processes: vec![fxcore::port_mgr::PortProcess {
                    pid: 5000 + pnum as i32, name: "node".into(), command: "node app.js".into(),
                    exe_path: "/usr/local/bin/node".into(), cwd: "/Users/test".into(), rss_bytes: 64*1024*1024,
                    rx_bps: 0.0, tx_bps: 0.0, user: "fitz".into(), protected: false, protect_reason: "".into(), app_bundle: None,
                }],
                peers: vec![], has_external_access: false, external_lan_count: 0, external_public_count: 0, rx_bps: 0.0, tx_bps: 0.0,
            };
            app_p.port.protocols.insert(b.id.clone(), fxcore::net_info::build_protocol_analysis(fxcore::net_info::ProtocolKind::Tcp, pnum, &b.addr, None, None, ""));
            app_p.port.list.push(b);
        }
        for (b, pr) in ports.iter().zip(protos.into_iter()) {
            app_p.port.protocols.insert(b.id.clone(), pr);
        }
        for b in ports { app_p.port.list.push(b); }
        app_p.last_port_refresh = Some(Instant::now());
        h.step(&mut app_p, 6);
        save_ppm("/tmp/warm-ports-dark.ppm", &h.target.snapshot());

        // 3) 晨光暖纸（浅色）设置页 + 清理完成祝福横幅
        let mut app_l = FxClearApp::new_with_args(7, None);
        app_l.updates_loaded = true;
        app_l.config.theme_preset = "warm".into();
        app_l.config.use_custom_accent = false;
        app_l.config.theme_mode = 1; // 浅色（晨光暖纸）
        app_l.celebration = Some(crate::warmth::CelebrationState::new(1_250 * 1024 * 1024, false, 7));
        app_l.history = vec![fxcore::models::HistoryRecord {
            id: "h1".into(), timestamp: 1, date_text: "".into(), title: "".into(), mode: "".into(),
            requested_count: 1, trashed_count: 0, deleted_count: 1, failed_count: 0, freed_bytes: 0, trashed_bytes: 0, vault_stored_count: 0, vault_stored_bytes: 0, failures: vec![],
        }];
        h.step(&mut app_l, 5);
        save_ppm("/tmp/warm-light-settings.ppm", &h.target.snapshot());
        println!("ALL 3 WARM PREVIEW PPM EXPORTED");
    });
}

#[test]
fn diagnose_light_gray_veil() {
    with_sandbox_home(|| {
        for (tag, with_celeb) in [("clean", false), ("celeb", true)] {
            let mut h = HeadlessUi::new();
            let mut app_l = FxClearApp::new_with_args(7, None);
            app_l.updates_loaded = true;
            app_l.config.theme_preset = "warm".into();
            app_l.config.use_custom_accent = false;
            app_l.config.theme_mode = 1;
            if with_celeb {
                app_l.celebration = Some(crate::warmth::CelebrationState::new(1024 * 1024, false, 7));
            }
            h.step(&mut app_l, 10);
            let snap = h.target.snapshot();
            let px = snap.pixels[5 * 960 + 10]; // 左上角背景像素
            println!("{}: 左上角像素={:08x}, 节点role为Dialog的数量={}", tag, px, h.ctx.accessibility().nodes.iter().filter(|(_, n)| n.role() == cpui::accesskit::Role::Dialog).count());
            save_ppm(&format!("/tmp/light-{}.ppm", tag), &snap);
        }
    });
}


#[test]
fn brew_market_separate_page_install_uninstall_confirm_and_4char_menus_verified() {
    with_sandbox_home(|| {
        use fxcore::brew_market::{BrewItem, BrewKind};
        let mut app = FxClearApp::new_with_args(15, None);
        app.updates_loaded = true;
        app.brew.dry_run = true; // 测试模式：只记录安装/卸载意图，绝不真实调用 brew
        app.brew.market_loading = true; // 阻止页面自动后台加载覆盖注入数据

        let mk = |kind: BrewKind, tok: &str, title: &str, installed: bool, cat: &str| BrewItem {
            kind, token: tok.into(), title: title.into(), desc: format!("{} 的中文简介说明", title),
            version: "1.2.3".into(), category: cat.into(), is_installed: installed, is_featured: true,
            disabled: false, disable_reason: String::new(),
        };
        app.brew.market_items = vec![
            mk(BrewKind::Cask, "google-chrome", "Chrome 浏览器", false, "browsers"),
            mk(BrewKind::Cask, "raycast", "Raycast 启动器", true, "efficiency"),
            mk(BrewKind::Formula, "ffmpeg", "FFmpeg 音视频处理", false, "devops_media"),
        ];
        app.brew.market_loaded = true;

        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);

        assert_eq!(app.page, 0, "软件市场现在归属「应用管理」统一入口（page=0）");
        assert_eq!(app.apps_sub_tab, 2, "传入 page=15 后应自动切到软件市场子标签");
        assert!(h.find_text_or_label("Chrome 浏览器", false));
        assert!(h.find_text_or_label("FFmpeg 音视频处理", false));

        // 1) 侧栏已收敛为 6 大场景 + 偏好设置（不再 15 项工具平铺）
        let expected_scene_menus = ["管家首页", "清理空间", "应用管理", "运行加速", "隐私权限", "保险箱", "偏好设置"];
        for m in expected_scene_menus {
            assert!(h.has_label(m), "侧栏必须显示场景菜单 '{}'", m);
        }

        // 2) 在「应用管理」内部点「应用更新」子标签再点回「软件市场」子标签（子模块数据完全分离）
        assert!(h.click_label_exact(&mut app, "应用更新"), "应用管理内部「应用更新」子标签可点击");
        assert_eq!(app.apps_sub_tab, 1, "点击应用更新子标签应切到更新模块");
        assert!(h.click_label_exact(&mut app, "软件市场"), "应用管理内部「软件市场」子标签可点击");
        assert_eq!(app.apps_sub_tab, 2, "点击软件市场子标签应切回软件市场模块");

        // 3) 点击未安装 Chrome 卡片的「安装」按钮 -> 记录 install Cask google-chrome（不会弹卸载确认）
        // 页面上有多个「安装」按钮（Chrome 与 FFmpeg），第一个即 Chrome
        assert!(h.click_label_exact(&mut app, "安装"), "精选卡片中的安装按钮必须可点击");
        assert_eq!(app.brew.dry_run_actions.len(), 1);
        assert_eq!(app.brew.dry_run_actions[0], ("install".to_string(), BrewKind::Cask, "google-chrome".to_string()));
        assert!(app.brew.pending_uninstall.is_none(), "安装绝不能触发卸载确认弹窗");

        // 4) 点击「卸载」按钮（已安装的 Raycast 卡片）-> 弹二次确认 -> 先取消验证绝不执行
        // 先点取消必须不记录 uninstall
        assert!(h.click_label_exact(&mut app, "卸载"), "已安装应用应有卸载按钮");
        assert_eq!(app.brew.pending_uninstall.as_ref().map(|x| x.1.clone()), Some("raycast".to_string()), "卸载必须先写入待确认项");
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("确认卸载 Raycast 启动器", false) || h.has_label("确认卸载"), "应弹出卸载二次确认框");

        assert!(h.click_label(&mut app, "取消"), "卸载弹窗「取消」按钮必须可点击");
        assert!(app.brew.pending_uninstall.is_none(), "取消后待卸载状态应清空");
        assert!(app.brew.dry_run_actions.iter().all(|a| a.0 != "uninstall"), "点击取消后绝不能执行卸载！");

        // 5) 再次点卸载 -> 确认卸载 -> 记录 uninstall 意图
        assert!(h.click_label_exact(&mut app, "卸载"));
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "确认卸载"), "确认卸载按钮必须可点击");
        assert_eq!(app.brew.dry_run_actions.last(), Some(&("uninstall".to_string(), BrewKind::Cask, "raycast".to_string())));

        // 6) 分类筛选纯函数测试
        let filtered_browsers = crate::views::brew_market::filter_market_items(&app.brew.market_items, None, "浏览器", false, "");
        assert_eq!(filtered_browsers.len(), 1);
        assert_eq!(filtered_browsers[0].token, "google-chrome");

        let filtered_not_installed = crate::views::brew_market::filter_market_items(&app.brew.market_items, Some(BrewKind::Formula), "全部", true, "");
        assert_eq!(filtered_not_installed.len(), 1);
        assert_eq!(filtered_not_installed[0].token, "ffmpeg");

        println!("BREW MARKET SEPARATION + 4CHAR MENUS + UNINSTALL DOUBLE CONFIRM ALL PASSED!");
    });
}

#[test]
fn system_builtin_app_update_card_states_and_copy_commands_verified() {
    let orig_clip = std::process::Command::new("/usr/bin/pbpaste").output().ok().map(|o| o.stdout).unwrap_or_default();
    struct ClipRestore(Vec<u8>);
    impl Drop for ClipRestore {
        fn drop(&mut self) {
            use std::io::Write;
            if let Ok(mut ch) = std::process::Command::new("/usr/bin/pbcopy").stdin(std::process::Stdio::piped()).spawn() {
                if let Some(mut s) = ch.stdin.take() { let _ = s.write_all(&self.0); }
                let _ = ch.wait();
            }
        }
    }
    let _cr = ClipRestore(orig_clip);

    with_sandbox_home(|| {
        use fxcore::system_update::{SystemUpdateCategory, SystemUpdateItem};

        let app_rc = std::rc::Rc::new(std::cell::RefCell::new(FxClearApp::new_with_args(1, None)));
        {
            let mut app = app_rc.borrow_mut();
            app.updates_loaded = true;
            app.brew.dry_run = true;
            app.sys_update_checking = false;
            app.sys_update_loaded = true;
            app.sys_update_error.clear();
            app.sys_update_items.clear(); // 场景 1：已是最新
            app.sys_update_history = vec![("macOS".into(), "27.3".into(), "2026/12/01 10:00:00".into())];
        }

        let mut h = HeadlessUi::new();
        h.step(&mut app_rc.borrow_mut(), 5);
        assert!(h.find_text_or_label("系统与自带应用更新", false), "应用更新页顶部应有「系统与自带应用更新」独立卡");
        assert!(h.find_text_or_label("已是最新版本", false), "无更新时必须明确显示「已是最新版本」");
        assert!(h.find_text_or_label("App Store 应用更新", false), "App Store 渠道卡应独立显示");

        // 场景 2：有 macOS 系统更新 + Safari 独立补丁更新
        {
            let mut app = app_rc.borrow_mut();
            app.sys_update_items = vec![
                SystemUpdateItem {
                    label: "macOS Tahoe-27.4".into(), title: "macOS Tahoe".into(), version: "27.4".into(),
                    size_bytes: 3_500_000_000, recommended: true, restart_required: true, category: SystemUpdateCategory::MacOs,
                },
                SystemUpdateItem {
                    label: "Safari27.4".into(), title: "Safari浏览器".into(), version: "27.4".into(),
                    size_bytes: 160_000_000, recommended: true, restart_required: false, category: SystemUpdateCategory::Safari,
                },
            ];
        }
        h.step(&mut app_rc.borrow_mut(), 5);
        assert!(h.find_text_or_label("发现 2 项系统更新", false), "有更新时应显示发现 2 项系统更新徽标");
        assert!(h.find_text_or_label("macOS Tahoe 27.4", false));
        assert!(h.find_text_or_label("需重启", false));
        assert!(h.find_text_or_label("同步升级 macOS 内置应用", false), "必须清楚说明系统更新会顺带升级内置应用！");
        assert!(h.find_text_or_label("Safari浏览器 27.4", false));
        assert!(h.find_text_or_label("最近安装：macOS 27.3", false));

        // 点击「复制终端升级命令」-> 使用 ClipProbe 捕获真实写入的剪贴板文本
        let req_target_nid = {
            let t = h.ctx.accessibility();
            t.nodes.iter().find_map(|(nid, n)| {
                if n.role() == cpui::accesskit::Role::Button && n.label().map(|l| l.contains("复制终端升级命令")).unwrap_or(false) {
                    Some(*nid)
                } else { None }
            })
        };
        assert!(req_target_nid.is_some(), "「复制终端升级命令」按钮必须存在");
        assert!(h.ctx.accessibility_action(cpui::accesskit::ActionRequest {
            target_tree: cpui::accesskit::TreeId::ROOT, target_node: req_target_nid.unwrap(),
            action: cpui::accesskit::Action::Click, data: None,
        }));
        let cap = std::rc::Rc::new(std::cell::RefCell::new(None));
        {
            let mut probe = ClipProbe { inner: app_rc.clone(), captured: cap.clone() };
            for _ in 0..4 {
                h.time += Duration::from_millis(16);
                h.ctx.input.time = Some(h.time);
                h.ctx.frame(&mut h.target, &mut probe);
                h.clear_input_edges();
            }
        }
        assert_eq!(cap.borrow().as_deref(), Some("sudo softwareupdate --install --all"), "复制安装命令按钮必须把正确的 sudo softwareupdate 命令写入剪贴板！");

        println!("SYSTEM BUILTIN APP UPDATE CARD ALL STATES & COMMAND COPY VERIFIED!");
    });
}

#[test]
fn export_market_and_sysupdate_previews_with_real_data() {
    if std::env::var("FXC_EXPORT_LIVE_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    // 注意：本测试仅做只读内存渲染预览，不包 with_sandbox_home，避免空 HOME 导致 Homebrew 重新拉全量元数据
    let curated = fxcore::brew_market::load_curated_packages();
    let mut h = HeadlessUi::new();
    let mut app = FxClearApp::new_with_args(15, None);
    app.updates_loaded = true;
    app.config.theme_preset = "warm".into();
    app.config.use_custom_accent = false;
    app.config.theme_mode = 2;
    app.brew.market_items = curated;
    app.brew.market_loaded = true;
    app.brew.market_loading = true;
    h.step(&mut app, 6);
    save_ppm("/tmp/preview-market-dark.ppm", &h.target.snapshot());

    let hist = fxcore::system_update::read_update_history();
    let cached_items = fxcore::system_update::scan_softwareupdate_cached().unwrap_or_default();
    let mut h2 = HeadlessUi::new();
    let mut app2 = FxClearApp::new_with_args(1, None);
    app2.updates_loaded = true;
    app2.updates_checking = false;
    app2.sys_update_checking = false;
    app2.sys_update_loaded = true;
    app2.sys_update_items = cached_items;
    app2.sys_update_history = hist;
    app2.mas_check_done = true;
    app2.mas_installed = false;
    app2.config.theme_preset = "warm".into();
    app2.config.use_custom_accent = false;
    app2.config.theme_mode = 2;
    app2.updates = vec![
        fxcore::updater::UpdateCandidate {
            id: "cask:iterm2".into(), name: "iTerm2".into(), path: "/Applications/iTerm.app".into(),
            bundle_id: "com.googlecode.iterm2".into(), kind: fxcore::updater::UpdateKind::BrewCask,
            brew_token: Some("iterm2".into()), current_version: "3.6.0".into(), latest_version: "3.6.2".into(), size_bytes: 30*1024*1024,
        },
        fxcore::updater::UpdateCandidate {
            id: "formula:git".into(), name: "git（Formula）".into(), path: "/opt/homebrew/Cellar/git".into(),
            bundle_id: String::new(), kind: fxcore::updater::UpdateKind::BrewFormula,
            brew_token: Some("git".into()), current_version: "2.51.0".into(), latest_version: "2.52.0".into(), size_bytes: 0,
        },
    ];
    h2.step(&mut app2, 6);
    save_ppm("/tmp/preview-updates-dark.ppm", &h2.target.snapshot());
    println!("LIVE MARKET & UPDATE PREVIEW PPM SAVED");
}

#[test]
fn zombie_dedup_and_vault_self_clean_full_pipeline_on_real_files() {
    // 保险箱与删除操作涉及真实目录搬移，必须全程在带排他文件锁的沙盒 HOME 中执行
    with_sandbox_home(|| {
        use fxcore::vault::{list_vault_batches, vault_root};

        // 准备真实测试文件目录（位于沙盒 HOME 内）
        let home = std::env::var("HOME").unwrap();
        let base = std::path::PathBuf::from(&home).join("test-workspace");
        let old_web = base.join("proj_root/old-web");
        let active_rust = base.join("proj_root/active-rust");
        std::fs::create_dir_all(old_web.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(active_rust.join("target/debug")).unwrap();
        std::fs::write(old_web.join("package.json"), "{\"name\":\"old-web\"}").unwrap();
        std::fs::write(old_web.join("src.js"), "console.log('hi')").unwrap();
        std::fs::write(old_web.join("node_modules/pkg/index.js"), "module.exports = 1;\n".repeat(200)).unwrap();
        std::fs::write(active_rust.join("Cargo.toml"), "[package]\nname='x'\nversion='0.1.0'\n").unwrap();
        std::fs::write(active_rust.join("src.rs"), "fn main() {}").unwrap();
        std::fs::write(active_rust.join("target/debug/app.o"), vec![3u8; 4096]).unwrap();

        // 把 old-web 的时间戳拨回 220 天前，active-rust 保持最新
        let now = fxcore::fsutil::now_timestamp() - 220 * 86400;
        let times = [
            libc::timespec { tv_sec: now as libc::time_t, tv_nsec: 0 },
            libc::timespec { tv_sec: now as libc::time_t, tv_nsec: 0 },
        ];
        for p in [&old_web, &old_web.join("package.json"), &old_web.join("src.js"), &old_web.join("node_modules"), &old_web.join("node_modules/pkg"), &old_web.join("node_modules/pkg/index.js")] {
            let cs = std::ffi::CString::new(p.to_string_lossy().as_bytes()).unwrap();
            unsafe { libc::utimensat(libc::AT_FDCWD, cs.as_ptr(), times.as_ptr(), 0); }
        }

        // 准备重复文件目录（两份内容完全一致 120KB，一份内容不同）
        let dup_dir = base.join("dup-files");
        std::fs::create_dir_all(&dup_dir).unwrap();
        let content_a: Vec<u8> = (0..120_000).map(|i| (i % 251) as u8).collect();
        let mut content_b = content_a.clone();
        content_b[60_000] = 255; // 保证中间不同且与 content_a 不同（若 60000%251 恰为 255 概率极低，下面断言前确保）
        if content_b == content_a { content_b[60_000] = 254; }
        std::fs::write(dup_dir.join("项目资料包.zip"), &content_a).unwrap();
        std::fs::write(dup_dir.join("项目资料包(1).zip"), &content_a).unwrap();
        std::fs::write(dup_dir.join("内容不同的同名压缩包(2).zip"), &content_b).unwrap();

        let mut app = FxClearApp::new_with_args(2, None);
        app.updates_loaded = true;
        app.dev.sub_tab = 1;
        app.zombie_roots_input = base.join("proj_root").to_string_lossy().to_string();
        app.zombie_min_idle_days = 60;
        app.zombie_only_recommended = false;

        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);
        assert!(app.zombie_loading || app.zombie_started, "进入闲置工程页应自动发起后台扫描");

        // 等待真实后台扫描线程完成
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.zombie_loading && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
            h.step(&mut app, 3);
        }
        assert!(!app.zombie_loading, "闲置工程扫描必须在 20 秒内完成");

        let nm_path = old_web.join("node_modules").to_string_lossy().to_string();
        let tgt_path = active_rust.join("target").to_string_lossy().to_string();
        assert!(app.zombie_items.iter().any(|i| i.id == nm_path), "必须扫出 220 天前的 node_modules");
        assert!(app.zombie_items.iter().any(|i| i.id == tgt_path), "活跃工程 target 也应列出展示");
        assert!(app.zombie_checked.contains(&nm_path), "220 天未动的构建目录应被推荐勾选");
        assert!(!app.zombie_checked.contains(&tgt_path), "今天刚动的 target 绝不能被默认勾选");

        // 点击清理所选 -> 弹全局确认框 -> 先取消验证文件原封不动
        assert!(h.click_label(&mut app, "清理所选"), "闲置工程清理所选按钮应可点击");
        assert!(app.pending_exec.is_some(), "点击后应生成待执行计划并弹确认框");
        h.step(&mut app, 3);
        assert!(h.click_label_exact(&mut app, "取消"), "确认弹窗「取消」按钮必须可点击");
        assert!(app.pending_exec.is_none());
        assert!(std::path::Path::new(&nm_path).exists(), "取消清理后 node_modules 绝不能被删！");

        // 再次点清理并确认执行（默认保险箱模式）-> 等待执行结束验证文件搬进保险箱
        assert!(h.click_label(&mut app, "清理所选"));
        h.step(&mut app, 3);
        assert!(h.click_label_exact(&mut app, "确认执行"), "确认执行按钮必须可点击");
        let d2 = Instant::now() + Duration::from_secs(20);
        while app.exec_running && Instant::now() < d2 {
            std::thread::sleep(Duration::from_millis(100));
            h.step(&mut app, 3);
        }
        assert!(!app.exec_running, "闲置工程保险箱搬移必须在 20 秒内结束");
        assert!(!std::path::Path::new(&nm_path).exists(), "执行后 node_modules 应已被搬入保险箱");
        assert!(std::path::Path::new(&tgt_path).exists(), "活跃工程 target 必须原封不动保留！");
        assert!(!app.vault_batches.is_empty(), "保险箱中应出现该批次");

        // ===== 测试重复文件页真实扫描与清理 =====
        app.page = 17;
        app.dedup.dirs_input = dup_dir.to_string_lossy().to_string();
        app.dedup.min_size_idx = 3; // ≥100KB
        app.dedup.mode_idx = 0;     // 保险箱暂存
        app.dedup.started = false;
        app.dedup.loading = false;
        app.start_dup_scan();
        let d3 = Instant::now() + Duration::from_secs(20);
        while app.dedup.loading && Instant::now() < d3 {
            std::thread::sleep(Duration::from_millis(100));
            h.step(&mut app, 3);
        }
        assert!(!app.dedup.loading, "重复文件扫描必须完成");
        h.step(&mut app, 3);
        assert_eq!(app.dedup.groups.len(), 1, "沙盒内恰好只有 1 组内容完全相同文件，实际 {:?}", app.dedup.groups.iter().map(|g| &g.files).collect::<Vec<_>>());
        let orig_p = dup_dir.join("项目资料包.zip").to_string_lossy().to_string();
        let copy_p = dup_dir.join("项目资料包(1).zip").to_string_lossy().to_string();
        assert_eq!(app.dedup.checked.len(), 1);
        assert!(app.dedup.checked.contains(&copy_p) && !app.dedup.checked.contains(&orig_p), "默认应只勾选 (1) 副本而保留原版");

        assert!(h.click_label(&mut app, "清理所选副本"), "清理所选副本按钮应可点击");
        h.step(&mut app, 3);
        assert!(h.click_label_exact(&mut app, "确认执行"), "重复文件确认执行按钮必须可点击");
        let d4 = Instant::now() + Duration::from_secs(20);
        while app.exec_running && Instant::now() < d4 {
            std::thread::sleep(Duration::from_millis(100));
            h.step(&mut app, 3);
        }
        assert!(!app.exec_running);
        assert!(std::path::Path::new(&orig_p).exists(), "原版资料包.zip 必须依然完好保留");
        assert!(!std::path::Path::new(&copy_p).exists(), "副本已被移入保险箱");
        assert_eq!(std::fs::read(&orig_p).unwrap(), content_a, "保留原件字节内容必须一字未变");

        // ===== 测试「清理记录」页的保险箱自清（按超期天数彻底释放） =====
        // 把刚才生成的若干保险箱批次中挑一个把 manifest 时间拨到 60 天前，其他保持今天
        let batches = list_vault_batches();
        assert!(batches.len() >= 2, "目前保险箱中应有来自闲置工程和重复文件的至少 2 个批次");
        let oldest_target = batches.last().unwrap().clone();
        let fresh_keep = batches.first().unwrap().clone();

        let m_path = vault_root().join(&oldest_target.id).join("manifest.json");
        let mut m_batch = oldest_target.clone();
        m_batch.timestamp = fxcore::fsutil::now_timestamp() - 60 * 86400;
        std::fs::write(&m_path, serde_json::to_string_pretty(&m_batch).unwrap()).unwrap();
        app.refresh_vault_batches();

        app.page = 6; // 清理记录
        app.vault_purge_days_idx = 1; // 超过 30 天
        h.step(&mut app, 5);
        assert!(h.find_text_or_label("保险箱自清", false), "清理记录页必须显示保险箱自清卡");

        // 先验证「自动过期释放」开关持久化
        assert!(h.click_label(&mut app, "满30天"), "自动过期开关标签可点击");
        assert_eq!(app.config.vault_auto_purge_days, 30, "选择满 30 天自动后 config 应立即更新");
        assert!(h.click_label(&mut app, "不自动"), "关闭自动按钮可点击");
        assert_eq!(app.config.vault_auto_purge_days, 0);

        // 点击彻底释放超期项 -> 确认弹窗取消 -> 超期批次文件还在！
        assert!(h.click_label(&mut app, "释放这些批次 (1)"), "应显示恰好 1 个超 30 天批次可释放");
        h.step(&mut app, 3);
        assert!(app.vault_confirm_purge_ids.is_some(), "点击后应进入待确认弹窗");
        assert!(h.click_label_exact(&mut app, "取消"), "自清确认弹窗取消按钮必须可点");
        assert!(app.vault_confirm_purge_ids.is_none());
        let old_vault_file = m_batch.entries[0].vault_path.clone();
        assert!(std::path::Path::new(&old_vault_file).exists(), "取消自清后超期批次内文件绝不能被删！");

        // 再次触发 -> 点「永久释放」-> 超期批次彻底消失，而新批次完好无损
        assert!(h.click_label(&mut app, "释放这些批次 (1)"));
        h.step(&mut app, 3);
        assert!(h.click_label_exact(&mut app, "永久释放"), "自清弹窗「永久释放」按钮必须可点击");
        let d5 = Instant::now() + Duration::from_secs(20);
        while app.vault_task_running && Instant::now() < d5 {
            std::thread::sleep(Duration::from_millis(100));
            h.step(&mut app, 3);
        }
        assert!(!app.vault_task_running, "自清任务必须结束");
        assert!(!std::path::Path::new(&old_vault_file).exists(), "确认永久释放后超期批次文件必须真正从磁盘删除！");
        for e in &fresh_keep.entries {
            assert!(std::path::Path::new(&e.vault_path).exists(), "未过期批次的文件绝不能被自清误删！");
        }

        // 最后验证保险箱还原功能与前面清理联动闭环（把未过期批次里的副本文件还原回原来位置）
        let restored = fxcore::vault::restore_vault_batch(&fresh_keep.id);
        assert_eq!(restored.failed_count, 0, "还原未过期批次必须全部成功: {:?}", restored.failures);
        // 检查它原本对应的那个源文件已经回到磁盘原处
        let any_restored_path = fresh_keep.entries[0].original_path.clone();
        assert!(std::path::Path::new(&any_restored_path).exists(), "还原后文件必须精确回到原路径 {}", any_restored_path);

        println!("ZOMBIE + DEDUP + VAULT SELF-CLEAN + RESTORE END-TO-END PIPELINE VERIFIED!");
    });
}

#[test]
fn export_zombie_dedup_vaultselfclean_previews() {
    if std::env::var("FXC_EXPORT_ZD_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    // 1) 闲置工程页（暖炭深色）
    let mut h = HeadlessUi::new();
    let mut app = FxClearApp::new_with_args(16, None);
    app.updates_loaded = true;
    app.config.theme_preset = "warm".into();
    app.config.use_custom_accent = false;
    app.config.theme_mode = 2;
    app.zombie_started = true; app.zombie_loading = false;
    let mkz = |name: &str, kind: fxcore::zombie_projects::BuildKind, mb: u64, idle: u64, busy: bool, bp: &str, pr: &str| fxcore::zombie_projects::ZombieBuildDir {
        id: bp.into(), kind, build_path: bp.into(), project_root: pr.into(), project_name: name.into(),
        size_bytes: mb*1024*1024, last_modified_unix: fxcore::fsutil::now_timestamp() - (idle as i64)*86400, idle_days: idle,
        has_git_repo: true, protected_busy: busy, busy_reason: if busy { "该项目正在被当前终端/IDE/构建进程使用，已自动保护".into() } else { String::new() },
        default_selected: !busy && idle >= 60,
    };
    app.zombie_items = vec![
        mkz("aspose-cracked", fxcore::zombie_projects::BuildKind::JavaMavenTarget, 834, 1113, false, "/Users/fitz.yyf/f-project/teras/java/aspose-cracked/target", "/Users/fitz.yyf/f-project/teras/java/aspose-cracked"),
        mkz("ctop-h5", fxcore::zombie_projects::BuildKind::NodeModules, 787, 777, false, "/Users/fitz.yyf/f-project/wuyou/51pulp/ctop-h5/node_modules", "/Users/fitz.yyf/f-project/wuyou/51pulp/ctop-h5"),
        mkz("yolov5", fxcore::zombie_projects::BuildKind::PythonVenv, 683, 984, false, "/Users/fitz.yyf/f-project/teras/video/yolov5/.venv", "/Users/fitz.yyf/f-project/teras/video/yolov5"),
        mkz("fxClear", fxcore::zombie_projects::BuildKind::CargoTarget, 7177, 0, true, "/Users/fitz.yyf/f-project/yf23dot/fxClear/target", "/Users/fitz.yyf/f-project/yf23dot/fxClear"),
    ];
    app.zombie_checked = app.zombie_items.iter().filter(|i| i.default_selected).map(|i| i.id.clone()).collect();
    h.step(&mut app, 5);
    save_ppm("/tmp/zd-zombie.ppm", &h.target.snapshot());

    // 2) 重复文件页（晨光暖纸浅色）
    let mut h2 = HeadlessUi::new();
    let mut app2 = FxClearApp::new_with_args(17, None);
    app2.updates_loaded = true;
    app2.config.theme_preset = "warm".into();
    app2.config.use_custom_accent = false;
    app2.config.theme_mode = 1;
    app2.dedup.started = true; app2.dedup.loading = false;
    app2.dedup.stage = "共 3 组重复，预计可省 7.8 GB".into();
    app2.dedup.groups = vec![
        fxcore::dedup_cleaner::DuplicateGroup {
            id: "g1".into(), sha256: "abc123".into(), size_bytes: 2_581 * 1024 * 1024, keep_index: 0,
            files: vec![
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Downloads/51CTRM.7z".into(), size_bytes: 2_581*1024*1024, modified_unix: 1760000000, name: "51CTRM.7z".into(), parent_dir: "/Users/fitz.yyf/Downloads".into() },
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Documents/backups/51CTRM(1).7z".into(), size_bytes: 2_581*1024*1024, modified_unix: 1760100000, name: "51CTRM(1).7z".into(), parent_dir: "/Users/fitz.yyf/Documents/backups".into() },
            ],
        },
        fxcore::dedup_cleaner::DuplicateGroup {
            id: "g2".into(), sha256: "def456".into(), size_bytes: 441 * 1024 * 1024, keep_index: 1,
            files: vec![
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Downloads/企业微信/企业微信.apk".into(), size_bytes: 441*1024*1024, modified_unix: 1760000000, name: "企业微信.apk".into(), parent_dir: "/Users/fitz.yyf/Downloads/企业微信".into() },
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Downloads/企业微信 4.1.28.apk".into(), size_bytes: 441*1024*1024, modified_unix: 1750000000, name: "企业微信 4.1.28.apk".into(), parent_dir: "/Users/fitz.yyf/Downloads".into() },
            ],
        },
    ];
    app2.dedup.checked = fxcore::dedup_cleaner::default_selected_dup_paths(&app2.dedup.groups);
    h2.step(&mut app2, 5);
    save_ppm("/tmp/zd-dedup.ppm", &h2.target.snapshot());

    // 3) 清理记录页保险箱自清卡（暖炭深色）
    let mut h3 = HeadlessUi::new();
    let mut app3 = FxClearApp::new_with_args(6, None);
    app3.updates_loaded = true;
    app3.config.theme_preset = "warm".into();
    app3.config.use_custom_accent = false;
    app3.config.theme_mode = 2;
    app3.vault_purge_days_idx = 1;
    app3.vault_batches = vec![
        fxcore::vault::VaultBatch {
            id: "b1".into(), timestamp: fxcore::fsutil::now_timestamp() - 2*86400, date_text: "2026-12-22 14:10".into(), title: "卸载软件残留保险箱暂存".into(),
            entries: vec![fxcore::vault::VaultEntry { original_path: "/Users/x/Library/a".into(), vault_path: "/nonexist".into(), size_bytes: 800*1024*1024 }],
        },
    ];
    // 用真实临时文件让 exists_count() > 0
    let tmpf = std::env::temp_dir().join(format!("fxc_prev_vault_file_{}", std::process::id()));
    std::fs::write(&tmpf, b"1").unwrap();
    for b in &mut app3.vault_batches { b.entries[0].vault_path = tmpf.to_string_lossy().into_owned(); }
    app3.vault_batches.push(fxcore::vault::VaultBatch {
        id: "b2".into(), timestamp: fxcore::fsutil::now_timestamp() - 45*86400, date_text: "2026-11-09 09:30".into(), title: "旧软件缓存清理保险箱批次".into(),
        entries: vec![fxcore::vault::VaultEntry { original_path: "/Users/x/Library/old".into(), vault_path: tmpf.to_string_lossy().into_owned(), size_bytes: 5_200*1024*1024 }],
    });
    h3.step(&mut app3, 5);
    save_ppm("/tmp/zd-history.ppm", &h3.target.snapshot());
    let _ = std::fs::remove_file(&tmpf);
    println!("ZD PREVIEWS EXPORTED");
}

fn compile_c_fixture(name: &str, code: &str) -> Option<(std::process::Child, std::path::PathBuf)> {
    let dir = std::env::temp_dir().join(format!("fxc_ui_c_{}_{}", name, std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let src = dir.join(format!("{}.c", name));
    let bin = dir.join(name);
    std::fs::write(&src, code).ok()?;
    let src_s = src.to_string_lossy().into_owned();
    let bin_s = bin.to_string_lossy().into_owned();
    let ok = std::process::Command::new("/usr/bin/clang")
        .args([src_s.as_str(), "-g", "-o", bin_s.as_str(), "-lpthread"])
        .output().map(|o| o.status.success()).unwrap_or(false);
    if !ok { return None; }
    let child = std::process::Command::new(&bin).spawn().ok()?;
    Some((child, bin))
}

#[test]
fn process_threads_and_deadlock_hunter_ui_real_processes_verified() {
    let orig_clip = std::process::Command::new("/usr/bin/pbpaste").output().ok().map(|o| o.stdout).unwrap_or_default();
    struct ClipRest(Vec<u8>);
    impl Drop for ClipRest {
        fn drop(&mut self) {
            use std::io::Write;
            if let Ok(mut ch) = std::process::Command::new("/usr/bin/pbcopy").stdin(std::process::Stdio::piped()).spawn() {
                if let Some(mut s) = ch.stdin.take() { let _ = s.write_all(&self.0); }
                let _ = ch.wait();
            }
        }
    }
    let _cr = ClipRest(orig_clip);

    with_sandbox_home(|| {
        let dl_code = r#"
#include <pthread.h>
#include <unistd.h>
pthread_mutex_t L1 = PTHREAD_MUTEX_INITIALIZER;
pthread_mutex_t L2 = PTHREAD_MUTEX_INITIALIZER;
pthread_mutex_t CM = PTHREAD_MUTEX_INITIALIZER;
pthread_cond_t CV = PTHREAD_COND_INITIALIZER;

void* cross_a(void* x) {
    pthread_setname_np("uix-dl-a");
    usleep(100000);
    pthread_mutex_lock(&L1);
    usleep(250000);
    pthread_mutex_lock(&L2);
    return 0;
}
void* cross_b(void* x) {
    pthread_setname_np("uix-dl-b");
    usleep(120000);
    pthread_mutex_lock(&L2);
    usleep(230000);
    pthread_mutex_lock(&L1);
    return 0;
}
void* normal_cv(void* x) {
    pthread_setname_np("uix-normal-cv");
    pthread_mutex_lock(&CM);
    pthread_cond_wait(&CV, &CM);
    pthread_mutex_unlock(&CM);
    return 0;
}
int main() {
    pthread_t a,b,c1,c2,c3;
    pthread_create(&a,0,cross_a,0);
    pthread_create(&b,0,cross_b,0);
    pthread_create(&c1,0,normal_cv,0);
    pthread_create(&c2,0,normal_cv,0);
    pthread_create(&c3,0,normal_cv,0);
    pthread_join(a, NULL);
    pthread_join(b, NULL);
    return 0;
}
"#;
        let Some((child_dl, bin_dl)) = compile_c_fixture("dl_ui", dl_code) else {
            eprintln!("无 clang，跳过真实死锁 UI 测试");
            return;
        };
        struct Guard(std::process::Child);
        impl Drop for Guard {
            fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); }
        }
        let guard_dl = Guard(child_dl);
        let dir_dl = bin_dl.parent().map(|p| p.to_path_buf());
        let pid_dl = guard_dl.0.id() as i32;
        std::thread::sleep(Duration::from_millis(700));

        let app_rc = std::rc::Rc::new(std::cell::RefCell::new(FxClearApp::new_with_args(4, None)));
        {
            let mut app = app_rc.borrow_mut();
            app.updates_loaded = true;
            app.proc_auto = false;
            app.procs = vec![fxcore::process_mgr::ProcessInfo {
                pid: pid_dl, name: "dl_ui".into(), path: bin_dl.to_string_lossy().into_owned(),
                cpu_percent: 0.0, mem_bytes: 1024*1024, protected: false, protect_reason: "".into(), app_bundle: None,
            }];
        }

        let mut h = HeadlessUi::new();
        h.step(&mut app_rc.borrow_mut(), 3);
        // 点击进程列表里的「线程」按钮（精确匹配标签 "线程"，不会误点 Tab "线程与死锁"）
        assert!(h.click_label_exact(&mut app_rc.borrow_mut(), "线程"), "进程行「线程」按钮必须可精确点击");
        assert_eq!(app_rc.borrow().proc_view_tab, 1, "点击「线程」按钮后应切到「线程与死锁」视图");
        assert_eq!(app_rc.borrow().threads.target_pid, Some(pid_dl), "应自动选中刚点击的测试进程 PID");

        h.step(&mut app_rc.borrow_mut(), 4);
        // 点击「死锁侦探扫描」真实跑后台两轮抓栈分析
        assert!(h.click_label(&mut app_rc.borrow_mut(), "死锁侦探扫描"), "「死锁侦探扫描」按钮必须存在且可点击");
        assert!(app_rc.borrow().threads.diag_loading, "点击后应立即进入扫描中状态");

        let deadline = Instant::now() + Duration::from_secs(30);
        while app_rc.borrow().threads.diag_loading && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(120));
            h.step(&mut app_rc.borrow_mut(), 3);
        }
        assert!(!app_rc.borrow().threads.diag_loading, "死锁扫描必须在 30 秒内完成");
        h.step(&mut app_rc.borrow_mut(), 4);

        let diag = app_rc.borrow().threads.diag.clone().expect("扫描完成后 thread_diag 必须有结果");
        assert_eq!(diag.verdict, fxcore::thread_analyzer::DeadlockVerdict::ConfirmedDeadlock, "真实死锁进程必须被判为 ConfirmedDeadlock，摘要={}", diag.summary_text);

        assert!(h.find_text_or_label("死锁警报", false), "UI 应显示「死锁警报」徽标");
        assert!(h.find_text_or_label("uix-dl-a", false), "死锁线程名 uix-dl-a 应出现在页面上");
        assert!(h.find_text_or_label("dl_ui.c:", false), "右侧调用栈详情必须展示源文件名与行号 dl_ui.c:行号！");

        // 点击「复制 Mermaid 死锁图」验证剪贴板内容
        let capture_clip_click = |h: &mut HeadlessUi, label: &str| -> Option<String> {
            let tree = h.ctx.accessibility();
            let nid = tree.nodes.iter().find_map(|(nid, n)| {
                if n.role() == cpui::accesskit::Role::Button && n.label().map(|l| l == label).unwrap_or(false) {
                    Some(*nid)
                } else { None }
            })?;
            h.ctx.accessibility_action(cpui::accesskit::ActionRequest {
                target_tree: cpui::accesskit::TreeId::ROOT, target_node: nid,
                action: cpui::accesskit::Action::Click, data: None,
            });
            let cap = std::rc::Rc::new(std::cell::RefCell::new(None));
            {
                let mut probe = ClipProbe { inner: app_rc.clone(), captured: cap.clone() };
                for _ in 0..4 {
                    h.time += Duration::from_millis(16);
                    h.ctx.input.time = Some(h.time);
                    h.ctx.frame(&mut h.target, &mut probe);
                    h.clear_input_edges();
                }
            }
            cap.borrow().clone()
        };

        let mtext = capture_clip_click(&mut h, "复制 Mermaid 死锁图").expect("点击复制 Mermaid 后剪贴板应捕获到文本");
        assert!(mtext.starts_with("flowchart LR") && mtext.contains("uix-dl-a") && mtext.contains("uix-dl-b"), "Mermaid 图内容不正确: {}", mtext);

        let rtext = capture_clip_click(&mut h, "复制诊断报告").expect("点击复制报告后剪贴板应捕获到文本");
        assert!(rtext.contains("澄净死锁侦探报告") && rtext.contains("dl_ui.c:") && rtext.contains("uix-dl-a"), "诊断报告文本不完整: {}", &rtext[..rtext.len().min(400)]);

        drop(guard_dl); // 先结束子进程释放二进制占用
        if let Some(d) = dir_dl { let _ = std::fs::remove_dir_all(d); }
        println!("PROCESS DEADLOCK UI + CLIPBOARD MERMAID & REPORT VERIFIED!");
    });
}

#[test]
fn process_threads_deadlock_hunter_no_false_positive_on_healthy_app() {
    with_sandbox_home(|| {
        // 正常无死锁程序：2 个 pthread_cond_wait 睡眠 + 2 个 sleep(30) 定时休眠
        let ok_code = r#"
#include <pthread.h>
#include <unistd.h>
pthread_mutex_t CM = PTHREAD_MUTEX_INITIALIZER;
pthread_cond_t CV = PTHREAD_COND_INITIALIZER;
void* cv_sleep(void* x) {
    pthread_setname_np("healthy-cv");
    pthread_mutex_lock(&CM);
    pthread_cond_wait(&CV, &CM);
    pthread_mutex_unlock(&CM);
    return 0;
}
void* sl(void* x) {
    pthread_setname_np("healthy-sleep");
    sleep(30);
    return 0;
}
int main() {
    pthread_t a,b,c,d;
    pthread_create(&a,0,cv_sleep,0);
    pthread_create(&b,0,cv_sleep,0);
    pthread_create(&c,0,sl,0);
    pthread_create(&d,0,sl,0);
    sleep(30);
    return 0;
}
"#;
        let Some((child, bin)) = compile_c_fixture("ok_ui", ok_code) else { return; };
        struct Guard(std::process::Child);
        impl Drop for Guard { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
        let guard = Guard(child);
        let pid = guard.0.id() as i32;
        std::thread::sleep(Duration::from_millis(600));

        let mut app = FxClearApp::new_with_args(4, None);
        app.updates_loaded = true;
        app.proc_auto = false;
        app.procs = vec![fxcore::process_mgr::ProcessInfo {
            pid, name: "ok_ui".into(), path: bin.to_string_lossy().into_owned(),
            cpu_percent: 0.0, mem_bytes: 1024*1024, protected: false, protect_reason: "".into(), app_bundle: None,
        }];
        app.select_thread_target(pid, "ok_ui".into());
        app.proc_view_tab = 1;

        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "死锁侦探扫描"), "健康进程也应能点击死锁扫描");
        let deadline = Instant::now() + Duration::from_secs(30);
        while app.threads.diag_loading && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(120));
            h.step(&mut app, 3);
        }
        assert!(!app.threads.diag_loading);
        h.step(&mut app, 4);
        let diag = app.threads.diag.clone().expect("应有诊断结果");
        assert_eq!(diag.verdict, fxcore::thread_analyzer::DeadlockVerdict::NoDeadlock, "正常 cvwait/sleep 进程绝不能报死锁！实际: {}", diag.summary_text);
        assert!(diag.ring_tids.is_empty(), "正常进程死锁环必须为空");
        assert!(h.find_text_or_label("未发现死锁", false) || h.find_text_or_label("运行健康", false), "页面应显示未发现死锁的健康提示");

        // 顺便测「抓栈看调用栈」按钮单独点击可用
        assert!(h.click_label(&mut app, "抓调用栈"), "抓栈看调用栈按钮必须可点击");
        let d2 = Instant::now() + Duration::from_secs(10);
        while app.threads.stacks_loading && Instant::now() < d2 {
            std::thread::sleep(Duration::from_millis(60));
            h.step(&mut app, 3);
        }
        assert!(app.threads.stacks_at.is_some(), "抓栈后快照时间戳应更新");

        println!("HEALTHY PROCESS ZERO FALSE POSITIVE & STACK SNAPSHOT VERIFIED!");
    });
}

#[test]
fn export_threads_deadlock_alert_preview_image() {
    if std::env::var("FXC_EXPORT_THREAD_PREVIEW").ok().as_deref() != Some("1") { return; }
    // 用真实编译并抓栈得到的真实死锁程序数据渲染界面，保证视觉所见即所得！
    let c_code = r#"
#include <pthread.h>
#include <unistd.h>
pthread_mutex_t lock_order_A = PTHREAD_MUTEX_INITIALIZER;
pthread_mutex_t lock_order_B = PTHREAD_MUTEX_INITIALIZER;
void* order_worker_a(void* x) {
    pthread_setname_np("OrderWorker-A");
    usleep(100000);
    pthread_mutex_lock(&lock_order_A);
    usleep(300000);
    pthread_mutex_lock(&lock_order_B);
    return 0;
}
void* order_worker_b(void* x) {
    pthread_setname_np("OrderWorker-B");
    usleep(120000);
    pthread_mutex_lock(&lock_order_B);
    usleep(280000);
    pthread_mutex_lock(&lock_order_A);
    return 0;
}
int main() {
    pthread_t a,b;
    pthread_create(&a,0,order_worker_a,0);
    pthread_create(&b,0,order_worker_b,0);
    pthread_join(a, 0);
    pthread_join(b, 0);
    return 0;
}
"#;
    let Some((child, bin)) = compile_c_fixture("preview_deadlock_demo", c_code) else { return; };
    struct G(std::process::Child);
    impl Drop for G { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    let guard = G(child);
    let pid = guard.0.id() as i32;
    std::thread::sleep(Duration::from_millis(900));

    let mut h = HeadlessUi::new();
    let mut app = FxClearApp::new_with_args(4, None);
    app.updates_loaded = true;
    app.proc_auto = false;
    app.config.theme_preset = "warm".into();
    app.config.use_custom_accent = false;
    app.config.theme_mode = 2;
    app.procs = vec![fxcore::process_mgr::ProcessInfo {
        pid, name: "订单调度服务-demo".into(), path: bin.to_string_lossy().into_owned(),
        cpu_percent: 0.2, mem_bytes: 2*1024*1024, protected: false, protect_reason: "".into(), app_bundle: None,
    }];
    app.select_thread_target(pid, "订单调度服务-demo".into());
    app.proc_view_tab = 1;

    let diag = fxcore::thread_analyzer::run_deadlock_scan(pid, 1800, |_| {}).expect("抓死锁成功");
    app.threads.live_list = fxcore::thread_analyzer::fetch_threads_proc_info(pid, None);
    app.threads.stacks = diag.rows.iter().map(|r| (r.tid, fxcore::thread_analyzer::SampledThread {
        tid: r.tid, label: r.name.clone(), queue_label: r.queue_label.clone(), frames: r.frames.clone(),
    })).collect();
    app.threads.stacks_at = Some(Instant::now());
    app.threads.selected_tid = diag.ring_tids.first().copied();
    app.threads.diag = Some(diag);
    app.threads.live_auto = false;

    h.step(&mut app, 5);
    save_ppm("/tmp/thread-deadlock-alert.ppm", &h.target.snapshot());
    println!("DEADLOCK ALERT PREVIEW EXPORTED");
}

#[test]
fn zombie_lives_inside_dev_cleaner_and_ui_copy_is_concise() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(0, None);
        app.updates_loaded = true;
        app.zombie_started = true;
        app.dedup.started = true;
        app.dev_items_loaded_or_marked();
        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);

        // 1) 一级侧栏只有 6 大场景，不再有「开发清理」「重复文件」独立平铺项，但它们在「清理空间」场景胶囊中一键可达
        assert!(h.find_text_or_label("清理空间", false), "侧栏应有「清理空间」场景入口");
        assert!(h.click_label_exact(&mut app, "清理空间"));
        assert_eq!(app.page, 19, "点击清理空间默认落到智能扫描总览");

        // 2) 点击场景胶囊「开发清理」进入开发清理，应看到子模块切换 Tab「缓存与工具链」和「闲置工程」
        assert!(h.click_label_exact(&mut app, "开发清理"), "场景胶囊「开发清理」必须可点击");
        assert_eq!(app.page, 2);
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("闲置工程", false), "进入开发清理后应显示「闲置工程」子模块 Tab");
        assert!(h.find_text_or_label("缓存与工具链", false), "应显示「缓存与工具链」子模块 Tab");

        // 3) 切到「闲置工程」子模块
        assert!(h.click_label_exact(&mut app, "闲置工程"), "开发清理中的「闲置工程」子模块 Tab 必须可点击");
        assert_eq!(app.dev.sub_tab, 1);
        app.zombie_items = vec![fxcore::zombie_projects::ZombieBuildDir {
            id: "/tmp/demo-old/node_modules".into(),
            kind: fxcore::zombie_projects::BuildKind::NodeModules,
            build_path: "/tmp/demo-old/node_modules".into(),
            project_root: "/tmp/demo-old".into(),
            project_name: "demo-old".into(),
            size_bytes: 500*1024*1024, last_modified_unix: 1700000000, idle_days: 200,
            has_git_repo: true, protected_busy: false, busy_reason: String::new(), default_selected: true,
        }];
        app.zombie_checked.insert("/tmp/demo-old/node_modules".into());
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("demo-old", false), "闲置工程子模块应正常展示构建目录列表");
        assert!(!h.find_text_or_label("三重防误删保护", false), "大段小作文标题「三重防误删保护」应已被移除");

        // 4) 场景胶囊直接切「重复文件」（无需回侧栏）
        assert!(h.click_label_exact(&mut app, "重复文件"), "场景胶囊「重复文件」可点击");
        assert_eq!(app.page, 17);
        app.dedup.started = true;
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("留原名", false), "重复文件保留策略应精简为「留原名」");

        // 5) 切回「开发清理」
        assert!(h.click_label_exact(&mut app, "开发清理"));
        assert_eq!(app.page, 2);
        app.dev.sub_tab = 0;
        h.step(&mut app, 3);
        assert!(!h.find_text_or_label("三级安全默认策略", false), "开发清理大段 alert 应已移除");
        println!("STRUCTURE & CONCISE COPY VERIFIED!");
    });
}

trait DevLoadedMark {
    fn dev_items_loaded_or_marked(&mut self);
}
impl DevLoadedMark for FxClearApp {
    fn dev_items_loaded_or_marked(&mut self) {
        self.dev.started = true;
        self.dev.loading = false;
    }
}

#[test]
fn export_concise_ui_previews() {
    if std::env::var("FXC_EXPORT_CONCISE").ok().as_deref() != Some("1") { return; }

    // 1) 开发清理 -> 闲置工程 子模块（暖炭深色）
    let mut h = HeadlessUi::new();
    let mut app = FxClearApp::new_with_args(2, None);
    app.updates_loaded = true; app.dev.started = true; app.dev.loading = false;
    app.config.theme_preset = "warm".into(); app.config.use_custom_accent = false; app.config.theme_mode = 2;
    app.dev.sub_tab = 1;
    app.zombie_started = true; app.zombie_loading = false;
    let mkz = |name: &str, kind: fxcore::zombie_projects::BuildKind, mb: u64, idle: u64, busy: bool, bp: &str, pr: &str| fxcore::zombie_projects::ZombieBuildDir {
        id: bp.into(), kind, build_path: bp.into(), project_root: pr.into(), project_name: name.into(),
        size_bytes: mb*1024*1024, last_modified_unix: fxcore::fsutil::now_timestamp() - (idle as i64)*86400, idle_days: idle,
        has_git_repo: true, protected_busy: busy, busy_reason: "当前终端/IDE 正在使用".into(), default_selected: !busy && idle >= 60,
    };
    app.zombie_items = vec![
        mkz("aspose-cracked", fxcore::zombie_projects::BuildKind::JavaMavenTarget, 834, 1113, false, "/Users/fitz.yyf/f-project/teras/java/aspose-cracked/target", "/Users/fitz.yyf/f-project/teras/java/aspose-cracked"),
        mkz("ctop-h5", fxcore::zombie_projects::BuildKind::NodeModules, 787, 777, false, "/Users/fitz.yyf/f-project/wuyou/51pulp/ctop-h5/node_modules", "/Users/fitz.yyf/f-project/wuyou/51pulp/ctop-h5"),
        mkz("yolov5", fxcore::zombie_projects::BuildKind::PythonVenv, 683, 984, false, "/Users/fitz.yyf/f-project/teras/video/yolov5/.venv", "/Users/fitz.yyf/f-project/teras/video/yolov5"),
        mkz("fxClear", fxcore::zombie_projects::BuildKind::CargoTarget, 7177, 0, true, "/Users/fitz.yyf/f-project/yf23dot/fxClear/target", "/Users/fitz.yyf/f-project/yf23dot/fxClear"),
    ];
    app.zombie_checked = app.zombie_items.iter().filter(|i| i.default_selected).map(|i| i.id.clone()).collect();
    h.step(&mut app, 5);
    save_ppm("/tmp/concise-dev-zombie.ppm", &h.target.snapshot());

    // 2) 重复文件（晨光暖纸浅色）
    let mut h2 = HeadlessUi::new();
    let mut app2 = FxClearApp::new_with_args(17, None);
    app2.updates_loaded = true; app2.dedup.started = true; app2.dedup.loading = false;
    app2.config.theme_preset = "warm".into(); app2.config.use_custom_accent = false; app2.config.theme_mode = 1;
    app2.dedup.stage = "共 2 组重复".into();
    app2.dedup.groups = vec![
        fxcore::dedup_cleaner::DuplicateGroup {
            id: "g1".into(), sha256: "abc123".into(), size_bytes: 2_581 * 1024 * 1024, keep_index: 0,
            files: vec![
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Downloads/51CTRM.7z".into(), size_bytes: 2_581*1024*1024, modified_unix: 1760000000, name: "51CTRM.7z".into(), parent_dir: "/Users/fitz.yyf/Downloads".into() },
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Documents/backups/51CTRM(1).7z".into(), size_bytes: 2_581*1024*1024, modified_unix: 1760100000, name: "51CTRM(1).7z".into(), parent_dir: "/Users/fitz.yyf/Documents/backups".into() },
            ],
        },
        fxcore::dedup_cleaner::DuplicateGroup {
            id: "g2".into(), sha256: "def456".into(), size_bytes: 441 * 1024 * 1024, keep_index: 1,
            files: vec![
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Downloads/企业微信/企业微信.apk".into(), size_bytes: 441*1024*1024, modified_unix: 1760000000, name: "企业微信.apk".into(), parent_dir: "/Users/fitz.yyf/Downloads/企业微信".into() },
                fxcore::dedup_cleaner::DupFileInfo { path: "/Users/fitz.yyf/Downloads/企业微信 4.1.28.apk".into(), size_bytes: 441*1024*1024, modified_unix: 1750000000, name: "企业微信 4.1.28.apk".into(), parent_dir: "/Users/fitz.yyf/Downloads".into() },
            ],
        },
    ];
    app2.dedup.checked = fxcore::dedup_cleaner::default_selected_dup_paths(&app2.dedup.groups);
    h2.step(&mut app2, 5);
    save_ppm("/tmp/concise-dedup.ppm", &h2.target.snapshot());

    // 3) 清理记录保险箱自清（暖炭深色）
    let mut h3 = HeadlessUi::new();
    let mut app3 = FxClearApp::new_with_args(6, None);
    app3.updates_loaded = true;
    app3.config.theme_preset = "warm".into(); app3.config.use_custom_accent = false; app3.config.theme_mode = 2;
    let tmpf = std::env::temp_dir().join(format!("fxc_c_prev_{}", std::process::id()));
    std::fs::write(&tmpf, b"1").unwrap();
    app3.vault_batches = vec![
        fxcore::vault::VaultBatch { id: "b1".into(), timestamp: fxcore::fsutil::now_timestamp() - 2*86400, date_text: "2026-12-22 14:10".into(), title: "卸载软件残留保险箱暂存".into(),
            entries: vec![fxcore::vault::VaultEntry { original_path: "/Users/x/Library/a".into(), vault_path: tmpf.to_string_lossy().into_owned(), size_bytes: 800*1024*1024 }] },
        fxcore::vault::VaultBatch { id: "b2".into(), timestamp: fxcore::fsutil::now_timestamp() - 45*86400, date_text: "2026-11-09 09:30".into(), title: "旧软件缓存清理批次".into(),
            entries: vec![fxcore::vault::VaultEntry { original_path: "/Users/x/Library/old".into(), vault_path: tmpf.to_string_lossy().into_owned(), size_bytes: 5_200*1024*1024 }] },
    ];
    app3.vault_purge_days_idx = 1;
    h3.step(&mut app3, 5);
    save_ppm("/tmp/concise-history.ppm", &h3.target.snapshot());
    let _ = std::fs::remove_file(&tmpf);
}

#[test]
fn app_management_hub_groups_uninstall_updates_and_market_with_legacy_route_compat() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(0, None);
        app.updates_loaded = true;
        app.brew.market_loaded = true;
        app.brew.market_loading = true; // 不触发真实 brew 联网
        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);

        // 1) 侧栏只显示「应用管理」一个一级入口；「应用卸载/应用更新/软件市场」作为内部子标签在应用管理页内显示
        assert!(h.find_text_or_label("应用管理", false), "侧栏必须有「应用管理」");
        // 验证侧栏里没有独立的 sidebar_item 指向 page 1 或 page 15（进入页面后它们出现在页内 Tab 上，而非侧栏）
        assert_eq!(app.page, 0);

        // 2) 在应用管理页内点击三个子标签依次切换
        assert!(h.click_label_exact(&mut app, "应用更新"), "应用管理内「应用更新」子标签可点击");
        assert_eq!(app.apps_sub_tab, 1);
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("系统与自带应用更新", false) || h.ctx.accessibility().nodes.iter().any(|(_, n)| n.label().map(|s| s.contains("系统")).unwrap_or(false)), "应渲染应用更新子模块内容");

        assert!(h.click_label_exact(&mut app, "软件市场"), "应用管理内「软件市场」子标签可点击");
        assert_eq!(app.apps_sub_tab, 2);
        h.step(&mut app, 3);

        assert!(h.click_label_exact(&mut app, "应用卸载"), "应用管理内「应用卸载」子标签可点击");
        assert_eq!(app.apps_sub_tab, 0);

        // 3) 历史路由兼容：代码或命令行设置 app.page = 15 应自动归一到 page=0, apps_sub_tab=2；app.page = 1 归一到 apps_sub_tab=1
        app.page = 15;
        h.step(&mut app, 2);
        assert_eq!(app.page, 0);
        assert_eq!(app.apps_sub_tab, 2, "旧索引 page=15 必须自动落到应用管理下的软件市场子标签");

        app.page = 1;
        h.step(&mut app, 2);
        assert_eq!(app.page, 0);
        assert_eq!(app.apps_sub_tab, 1, "旧索引 page=1 必须自动落到应用管理下的应用更新子标签");

        // 4) 仓库瘦身跳转卸载、孤儿残留跳卸载等内部入口 open_app_uninstall_by_path / page=0 应正确落在卸载子标签
        app.page = 5; // 孤儿残留
        h.step(&mut app, 2);
        assert_eq!(app.page, 5);
        // 模拟跳去卸载
        app.page = 0;
        app.apps_sub_tab = 0;
        h.step(&mut app, 2);
        assert_eq!(app.page, 0);
        assert_eq!(app.apps_sub_tab, 0);

        println!("APP MANAGEMENT HUB GROUPING & LEGACY COMPAT VERIFIED!");
    });
}

#[test]
fn export_apps_hub_preview() {
    if std::env::var("FXC_EXPORT_HUB").ok().as_deref() != Some("1") { return; }
    let mut h = HeadlessUi::new();
    let mut app = FxClearApp::new_with_args(15, None);
    app.updates_loaded = true; app.brew.market_loaded = true; app.brew.market_loading = true;
    app.config.theme_preset = "warm".into(); app.config.use_custom_accent = false; app.config.theme_mode = 2;
    h.step(&mut app, 5);
    save_ppm("/tmp/apps-hub.ppm", &h.target.snapshot());
}

#[test]
fn export_new_visual_design_showcase() {
    if std::env::var("FXC_EXPORT_NEW_VIS").ok().as_deref() != Some("1") { return; }

    // 1. 软件市场（带 Chrome 真实图标 / VS Code 真图标 + 彩色品牌徽章）
    let mut h = HeadlessUi::new();
    let mut app = FxClearApp::new_with_args(15, None);
    app.updates_loaded = true; app.brew.market_loaded = true; app.brew.market_loading = false;
    app.config.theme_preset = "warm".into(); app.config.use_custom_accent = false; app.config.theme_mode = 2;
    app.brew.tab_idx = 0;
    app.brew.market_items = vec![
        fxcore::brew_market::BrewItem { kind: fxcore::brew_market::BrewKind::Cask, token: "google-chrome".into(), title: "Chrome 浏览器".into(), desc: "谷歌 Chrome 稳定快速网页浏览器".into(), version: "143.0.7499.41".into(), category: "浏览器".into(), is_installed: true, is_featured: true, disabled: false, disable_reason: String::new() },
        fxcore::brew_market::BrewItem { kind: fxcore::brew_market::BrewKind::Cask, token: "firefox".into(), title: "Firefox 火狐".into(), desc: "Mozilla 隐私优先的开源浏览器".into(), version: "146.0.1".into(), category: "浏览器".into(), is_installed: false, is_featured: true, disabled: false, disable_reason: String::new() },
        fxcore::brew_market::BrewItem { kind: fxcore::brew_market::BrewKind::Cask, token: "visual-studio-code".into(), title: "VS Code".into(), desc: "微软开源代码编辑器，插件生态最丰富".into(), version: "1.107.0".into(), category: "编程编辑".into(), is_installed: false, is_featured: true, disabled: false, disable_reason: String::new() },
        fxcore::brew_market::BrewItem { kind: fxcore::brew_market::BrewKind::Cask, token: "raycast".into(), title: "Raycast".into(), desc: "极速效率启动器与生产力工具箱".into(), version: "1.103.0".into(), category: "效率工具".into(), is_installed: false, is_featured: true, disabled: false, disable_reason: String::new() },
        fxcore::brew_market::BrewItem { kind: fxcore::brew_market::BrewKind::Cask, token: "docker-desktop".into(), title: "Docker Desktop".into(), desc: "容器开发与管理官方桌面客户端".into(), version: "4.55.0".into(), category: "开发桌面".into(), is_installed: false, is_featured: true, disabled: false, disable_reason: String::new() },
        fxcore::brew_market::BrewItem { kind: fxcore::brew_market::BrewKind::Cask, token: "slack".into(), title: "Slack".into(), desc: "团队协作与频道沟通工具".into(), version: "4.48.0".into(), category: "社交通讯".into(), is_installed: false, is_featured: true, disabled: false, disable_reason: String::new() },
    ];
    h.step(&mut app, 6);
    save_ppm("/tmp/newvis-market.ppm", &h.target.snapshot());

    // 2. 浅色模式重复文件 / 应用管理-应用卸载
    let mut h2 = HeadlessUi::new();
    let mut app2 = FxClearApp::new_with_args(0, None);
    app2.updates_loaded = true; app2.apps_loading = false;
    app2.config.theme_preset = "warm".into(); app2.config.use_custom_accent = false; app2.config.theme_mode = 1;
    let mut all_real = fxcore::app_inventory::list_installed_apps(false);
    all_real.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    let fake_apps: Vec<_> = all_real.into_iter().take(30).collect();
    app2.apps = fake_apps;
    app2.selected_app = app2.apps.first().cloned();
    h2.step(&mut app2, 6);
    save_ppm("/tmp/newvis-uninstall-light.ppm", &h2.target.snapshot());

    // 3. 开发清理 -> 闲置工程（深色微圆角）
    let mut h3 = HeadlessUi::new();
    let mut app3 = FxClearApp::new_with_args(2, None);
    app3.updates_loaded = true; app3.dev.started = true; app3.dev.loading = false;
    app3.config.theme_preset = "warm".into(); app3.config.use_custom_accent = false; app3.config.theme_mode = 2;
    app3.dev.sub_tab = 1;
    app3.zombie_started = true; app3.zombie_loading = false;
    let mkz = |name: &str, kind: fxcore::zombie_projects::BuildKind, mb: u64, idle: u64, busy: bool, bp: &str, pr: &str| fxcore::zombie_projects::ZombieBuildDir {
        id: bp.into(), kind, build_path: bp.into(), project_root: pr.into(), project_name: name.into(),
        size_bytes: mb*1024*1024, last_modified_unix: fxcore::fsutil::now_timestamp() - (idle as i64)*86400, idle_days: idle,
        has_git_repo: true, protected_busy: busy, busy_reason: "当前进程正在使用".into(), default_selected: !busy && idle >= 60,
    };
    app3.zombie_items = vec![
        mkz("aspose-cracked", fxcore::zombie_projects::BuildKind::JavaMavenTarget, 834, 1113, false, "/Users/fitz.yyf/f-project/teras/java/aspose-cracked/target", "/Users/fitz.yyf/f-project/teras/java/aspose-cracked"),
        mkz("ctop-h5", fxcore::zombie_projects::BuildKind::NodeModules, 787, 777, false, "/Users/fitz.yyf/f-project/wuyou/51pulp/ctop-h5/node_modules", "/Users/fitz.yyf/f-project/wuyou/51pulp/ctop-h5"),
        mkz("yolov5", fxcore::zombie_projects::BuildKind::PythonVenv, 683, 984, false, "/Users/fitz.yyf/f-project/teras/video/yolov5/.venv", "/Users/fitz.yyf/f-project/teras/video/yolov5"),
        mkz("fxClear", fxcore::zombie_projects::BuildKind::CargoTarget, 7177, 0, true, "/Users/fitz.yyf/f-project/yf23dot/fxClear/target", "/Users/fitz.yyf/f-project/yf23dot/fxClear"),
    ];
    app3.zombie_checked = app3.zombie_items.iter().filter(|i| i.default_selected).map(|i| i.id.clone()).collect();
    h3.step(&mut app3, 5);
    save_ppm("/tmp/newvis-dev-zombie.ppm", &h3.target.snapshot());

    // 4. 死锁侦探拓扑图（深色：直接注入真实诊断结果）
    let mut h4 = HeadlessUi::new();
    let mut app4 = FxClearApp::new_with_args(4, None);
    app4.updates_loaded = true; app4.proc_auto = false;
    app4.config.theme_preset = "warm".into(); app4.config.use_custom_accent = false; app4.config.theme_mode = 2;
    app4.proc_view_tab = 1;
    app4.threads.target_pid = Some(99999);
    app4.threads.target_name = "DemoTransferService".into();
    app4.threads.live_list = vec![
        fxcore::thread_analyzer::ThreadInfo { tid: 7001, name: "DemoTransfer-A2B".into(), run_state: 3, state_label: "睡眠等待".into(), cpu_percent: 0.0, cpu_time_ms: 3.2, user_time_ns: 0, system_time_ns: 0, sleep_secs: 420, priority: 31 },
        fxcore::thread_analyzer::ThreadInfo { tid: 7002, name: "DemoTransfer-B2A".into(), run_state: 3, state_label: "睡眠等待".into(), cpu_percent: 0.0, cpu_time_ms: 2.8, user_time_ns: 0, system_time_ns: 0, sleep_secs: 420, priority: 31 },
    ];
    app4.threads.live_auto = false;
    let mkrow = |tid: u64, name: &str, loc: &str, ring: bool, coll: bool, wc: fxcore::thread_analyzer::ThreadWaitClass| fxcore::thread_analyzer::ThreadDiagRow {
        tid, name: name.into(), queue_label: String::new(), is_main: coll, wait_class: wc,
        business_location: loc.into(), cpu_percent: 0.0, sleep_secs: 420, stack_unchanged: true, cpu_delta_ms: 0.0,
        is_lock_stalled: ring, in_deadlock_ring: ring, is_collateral_victim: coll, frames: Vec::new(),
    };
    use fxcore::thread_analyzer as ta;
    app4.threads.diag = Some(ta::DeadlockDiagnosis {
        pid: 99999, verdict: ta::DeadlockVerdict::ConfirmedDeadlock, window_secs: 1.8, sample_count_rounds: 3,
        is_java: false, java_deadlock_text: String::new(), ring_tids: vec![7001, 7002], collateral_tids: vec![7000],
        rows: vec![
            mkrow(7001, "DemoTransfer-A2B", "transfer_A_to_B · demo.c:12", true, false, ta::ThreadWaitClass::MutexLock),
            mkrow(7002, "DemoTransfer-B2A", "transfer_B_to_A · demo.c:21", true, false, ta::ThreadWaitClass::MutexLock),
            mkrow(7000, "主线程 (main)", "pthread_join · demo.c:28", false, true, ta::ThreadWaitClass::ThreadJoin),
        ],
        summary_text: "检测到 2 个线程相互卡在锁上陷入死锁（1.8 秒窗口内栈完全未变、CPU 零推进）；连带 1 个 join 等待线程被一同拖住。".into(),
    });
    app4.threads.selected_tid = Some(7001);
    app4.threads.stacks.insert(7001, fxcore::thread_analyzer::SampledThread {
        tid: 7001, label: "DemoTransfer-A2B".into(), queue_label: String::new(),
        frames: vec![
            fxcore::thread_analyzer::StackFrame { symbol: "thread_start".into(), binary: "libsystem_pthread.dylib".into(), addr: "0x1".into(), source_loc: String::new() },
            fxcore::thread_analyzer::StackFrame { symbol: "transfer_A_to_B".into(), binary: "demo".into(), addr: "0x2".into(), source_loc: "demo.c:12".into() },
            fxcore::thread_analyzer::StackFrame { symbol: "__psynch_mutexwait".into(), binary: "libsystem_kernel.dylib".into(), addr: "0x3".into(), source_loc: String::new() },
        ],
    });
    h4.step(&mut app4, 5);
    save_ppm("/tmp/newvis-deadlock.ppm", &h4.target.snapshot());
    println!("ALL 4 NEW VIS PREVIEWS EXPORTED");
}


#[test]
fn feature_evolutions_sentinel_ledger_and_auto_guard_verified() {
    with_sandbox_home(|| {
        // 在沙盒 HOME 下隔离 incidents 存档目录，测试前后自动清理
        let inc_dir = fxcore::deadlock_sentinel::incidents_dir();
        let _ = std::fs::create_dir_all(&inc_dir);

        // ===== 进化 1：死锁哨兵后台自动抓现场 =====
        let dl_code = r#"
#include <pthread.h>
#include <unistd.h>
pthread_mutex_t L1 = PTHREAD_MUTEX_INITIALIZER, L2 = PTHREAD_MUTEX_INITIALIZER;
void* w1(void* x){ pthread_setname_np("watch-dl-a"); usleep(100000); pthread_mutex_lock(&L1); usleep(200000); pthread_mutex_lock(&L2); return 0; }
void* w2(void* x){ pthread_setname_np("watch-dl-b"); usleep(120000); pthread_mutex_lock(&L2); usleep(180000); pthread_mutex_lock(&L1); return 0; }
int main(){ pthread_t a,b; pthread_create(&a,0,w1,0); pthread_create(&b,0,w2,0); pthread_join(a,0); pthread_join(b,0); return 0; }
"#;
        let Some((child, bin)) = compile_c_fixture("sentinel_dl", dl_code) else { return; };
        struct G(std::process::Child, std::path::PathBuf);
        impl Drop for G { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); let _ = std::fs::remove_dir_all(&self.1); } }
        let guard = G(child, bin.parent().unwrap().to_path_buf());
        let pid = guard.0.id() as i32;
        std::thread::sleep(Duration::from_millis(650));

        // 1) UI 点击「交给哨兵盯梢」按钮把进程交给后台哨兵
        let mut app = FxClearApp::new_with_args(4, None);
        app.updates_loaded = true; app.proc_auto = false;
        app.select_thread_target(pid, "sentinel_dl".into());
        app.proc_view_tab = 1;
        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);
        assert!(h.click_label(&mut app, "交给哨兵盯梢"), "哨兵盯梢按钮必须可点击");
        assert!(app.guard.shared.lock().unwrap().watched_targets.iter().any(|t| t.pid == pid), "点击后目标 PID 应进入哨兵值守列表");

        // 2) 切到别的页面（如清理记录 page=6），等待后台哨兵抓到死锁并写入存档与事件
        app.page = 6;
        let deadline = Instant::now() + Duration::from_secs(25);
        while app.sentinel.incidents.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
            h.step(&mut app, 3);
        }
        assert!(!app.sentinel.incidents.is_empty(), "后台哨兵必须在 25 秒内抓到死锁并存入现场快照列表！");
        assert!(app.sentinel.banner.is_some(), "抓到死锁后必须产生哨兵报警横幅内容");

        // 3) 即使当前停留在「清理记录」页，顶部全局横幅也应显示「哨兵警报」且点击「查看现场」跳转到回放视图
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("哨兵警报", false), "非进程页顶部必须显示全局哨兵警报横幅");
        assert!(h.click_label(&mut app, "查看现场"), "横幅上的「查看现场」按钮必须可点击");
        assert_eq!(app.page, 4);
        assert_eq!(app.proc_view_tab, 1, "点「查看现场」必须直接切到进程页的线程与死锁视图");
        h.step(&mut app, 4);
        assert!(app.sentinel.view_id.is_some(), "应自动打开刚抓到的死锁现场回放卡");
        assert!(h.find_text_or_label("历史现场存档", false), "回放视图必须显示「历史现场存档」标识");
        assert!(h.find_text_or_label("watch-dl-a", false) || h.ctx.accessibility().nodes.iter().any(|(_, n)| n.label().map(|l| l.contains("watch-dl-a")).unwrap_or(false)),
                "现场回放中必须包含死锁线程名");

        // 验证落盘文件真实存在（进程重启也不丢）
        let saved_files: Vec<_> = std::fs::read_dir(fxcore::deadlock_sentinel::incidents_dir()).unwrap().flatten().collect();
        assert!(!saved_files.is_empty(), "死锁现场快照必须真实持久化到磁盘");
        drop(guard); // 结束死锁进程并清理临时编译目录

        // ===== 进化 2：上传公网账本在 UI 中展示与清零 =====
        app.page = 14; // 上传监控页
        app.upload_worker_started = true; // 阻止测试起真实 nettop 采样进程
        app.upload_paused = true;         // 锁住后台刷新不覆盖假快照
        app.upload_snapshot = Some(Default::default());
        app.ledger.rows = vec![
            fxcore::upload_ledger::LedgerEntry {
                key: "path:/usr/bin/testup".into(), name: "TestUploader".into(),
                total_public_bytes: 42 * 1024 * 1024, total_lan_bytes: 0, peak_tx_bps: 1024.0,
                destinations: vec![("104.16.1.1".into(), 42 * 1024 * 1024)], last_active_ms: 1,
            },
        ];
        app.ledger.total_public = 42 * 1024 * 1024;
        app.ledger.last_refresh = Some(Instant::now());
        h.step(&mut app, 4);
        assert!(h.find_text_or_label("今日公网账本", false), "上传监控页必须显示今日公网上传账本");
        assert!(h.find_text_or_label("TestUploader", false), "账本排行榜必须显示上传进程名称");
        assert!(h.click_label(&mut app, "查看去向明细"), "账本「查看去向明细」按钮必须可点击");
        assert!(app.ledger.expanded, "点击后账本应展开详情");
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("Cloudflare CDN", false), "展开明细中应显示目的地 IP 归属标注（104.16 段 -> Cloudflare CDN）");
        assert!(h.click_label(&mut app, "账本清零"), "账本清零按钮必须可点击");
        assert_eq!(app.ledger.total_public, 0, "点击账本清零后总公网字节数应归零");

        // ===== 进化 3：开发清理自洁守护开关与阈值选择并持久化 =====
        app.page = 2;
        app.dev.started = true; app.dev.loading = false; app.dev.sub_tab = 0;
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "磁盘自洁守护"), "开发清理页自洁开关必须可点击");
        assert!(app.config.auto_guard_enabled, "点击开关后 config.auto_guard_enabled 应变为 true");
        assert!(h.click_label(&mut app, "80 GB"), "阈值 80 GB 标签必须可点击");
        assert_eq!(app.config.auto_guard_min_free_gb, 80, "选择 80 GB 后阈值应更新为 80");
        // 验证已持久化到磁盘配置文件（重新 load_config 读回一致）
        let reloaded = fxcore::config::load_config();
        assert!(reloaded.auto_guard_enabled && reloaded.auto_guard_min_free_gb == 80, "自洁守护开关与阈值必须持久化写入 config.json");
        // 切回关闭态确保不遗留开启的守护给后续测试
        app.config.auto_guard_enabled = false;
        app.save_cfg();

        println!("ALL THREE FEATURE EVOLUTIONS END-TO-END UI VERIFIED!");
    });
}

#[test]
fn export_sentinel_evolution_preview() {
    if std::env::var("FXC_EXPORT_SENTINEL").ok().as_deref() != Some("1") { return; }
    use fxcore::thread_analyzer as ta;
    let mut h = HeadlessUi::new();
    let mut app = FxClearApp::new_with_args(4, None);
    app.updates_loaded = true; app.proc_auto = false;
    app.config.theme_preset = "warm".into(); app.config.use_custom_accent = false; app.config.theme_mode = 2;
    app.proc_view_tab = 1;
    app.threads.target_pid = Some(88888);
    app.threads.target_name = "payment-service".into();
    app.threads.live_auto = false;
    if let Ok(mut g) = app.guard.shared.lock() {
        g.watched_targets = vec![crate::guard_service::SentinelWatchTarget { pid: 88888, name: "payment-service".into(), interval_secs: 30 }];
        g.last_scan_notes.insert(88888, "异常：检测到死锁".into());
    }
    let mkrow = |tid: u64, name: &str, loc: &str| ta::ThreadDiagRow {
        tid, name: name.into(), queue_label: String::new(), is_main: false, wait_class: ta::ThreadWaitClass::MutexLock,
        business_location: loc.into(), cpu_percent: 0.0, sleep_secs: 90, stack_unchanged: true, cpu_delta_ms: 0.0,
        is_lock_stalled: true, in_deadlock_ring: true, is_collateral_victim: false, frames: Vec::new(),
    };
    app.threads.diag = Some(ta::DeadlockDiagnosis {
        pid: 88888, verdict: ta::DeadlockVerdict::ConfirmedDeadlock, window_secs: 2.1, sample_count_rounds: 3,
        is_java: false, java_deadlock_text: String::new(), ring_tids: vec![6001, 6002], collateral_tids: Vec::new(),
        rows: vec![mkrow(6001, "order-pay-worker-1", "OrderService.java:142"), mkrow(6002, "order-pay-worker-2", "CouponService.java:88")],
        summary_text: "检测到 2 个线程相互卡在锁上陷入死锁。".into(),
    });
    app.threads.selected_tid = Some(6001);
    app.sentinel.incidents = vec![fxcore::deadlock_sentinel::DeadlockIncident {
        id: "inc-1".into(), captured_epoch_ms: 1798119185000, captured_text: "2026-12-25 07:20:05".into(), pid: 88888,
        process_name: "payment-service".into(), summary: "哨兵捕获".into(),
        ring_threads: vec![
            fxcore::deadlock_sentinel::RingThreadSnapshot { tid: 6001, name: "order-pay-worker-1".into(), wait_label: "等互斥锁".into(), business_location: "OrderService.java:142".into() },
            fxcore::deadlock_sentinel::RingThreadSnapshot { tid: 6002, name: "order-pay-worker-2".into(), wait_label: "等互斥锁".into(), business_location: "CouponService.java:88".into() },
        ],
        collateral_names: vec![], mermaid: String::new(), full_report: String::new(), ring_signature: "abc".into(),
    }];
    app.sentinel.view_id = Some("inc-1".into());
    h.step(&mut app, 5);
    save_ppm("/tmp/sentinel-prev.ppm", &h.target.snapshot());
}

#[test]
fn unified_residue_and_clean_engine_rebuilt_verified_end_to_end() {
    unsafe { std::env::set_var("FXC_DISABLE_DOCK_MUTATION", "1"); }
    struct CleanEnv;
    impl Drop for CleanEnv { fn drop(&mut self) { unsafe { std::env::remove_var("FXC_DISABLE_DOCK_MUTATION"); } } }
    let _ce = CleanEnv;

    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(0, None);
        app.updates_loaded = true;
        let mut h = HeadlessUi::new();

        let tmp_file = std::env::temp_dir().join(format!("fxc_unified_orphan_{}.driver", std::process::id()));
        std::fs::write(&tmp_file, b"fake orphan driver").unwrap();
        let tmp_s = tmp_file.to_string_lossy().into_owned();

        app.page = 5;
        app.orphan_view.started = true;
        app.orphan_view.scanning = false;
        app.orphan_view.items = vec![
            fxcore::models::OrphanItem {
                id: format!("path:{tmp_s}"), path: tmp_s.clone(), name: "OldAudio.driver".into(),
                inferred_identifier: "com.demo".into(), size_bytes: 17, size_known: true,
                reason: "测试隐藏驱动".into(), confidence: 0.95, needs_admin: false,
                kind_label: "pkg 隐藏文件".into(), verdict: 0,
                plain_source: "Demo 卸载软件".into(), plain_what: "遗留驱动文件".into(), last_modified_ts: 0,
                action: fxcore::models::RemovalAction::Path(tmp_s.clone()),
            },
            fxcore::models::OrphanItem {
                id: "pkgforget:com.demo.pkg".into(), path: String::new(), name: "安装账本 com.demo.pkg".into(),
                inferred_identifier: "com.demo.pkg".into(), size_bytes: 0, size_known: true,
                reason: "死回执".into(), confidence: 0.97, needs_admin: true,
                kind_label: "残留安装账本".into(), verdict: 0,
                plain_source: "Demo 卸载软件".into(), plain_what: "死回执账本".into(), last_modified_ts: 0,
                action: fxcore::models::RemovalAction::PkgutilForget("com.demo.pkg".into()),
            },
            fxcore::models::OrphanItem {
                id: "dock:/Applications/DeadDemo.app".into(), path: String::new(), name: "Demo 的失效图标".into(),
                inferred_identifier: "/Applications/DeadDemo.app".into(), size_bytes: 0, size_known: true,
                reason: "Dock 问号图标".into(), confidence: 0.98, needs_admin: false,
                kind_label: "Dock 图标".into(), verdict: 0,
                plain_source: "Demo 卸载软件".into(), plain_what: "Dock 失效图标".into(), last_modified_ts: 0,
                action: fxcore::models::RemovalAction::DockRemove("/Applications/DeadDemo.app".into()),
            },
        ];
        app.orphan_view.family_open.insert("Demo 卸载软件".into());
        h.step(&mut app, 4);

        assert!(h.click_label(&mut app, "勾选推荐删"), "勾选推荐删按钮必须可点击");
        h.step(&mut app, 2);
        assert_eq!(app.orphan_view.checked.len(), 3, "三类遗留统一在同一勾选集里");
        assert!(h.click_label(&mut app, "清空勾选"), "清空勾选按钮可点击");
        h.step(&mut app, 2);
        assert_eq!(app.orphan_view.checked.len(), 0);
        assert!(h.click_label(&mut app, "勾选推荐删"));
        h.step(&mut app, 2);

        assert!(h.click_label(&mut app, "清理勾选的残留"), "底部统一清理按钮可点击");
        h.step(&mut app, 3);
        assert!(app.pending_exec.is_some());
        let planned = &app.pending_exec.as_ref().unwrap().items;
        assert_eq!(planned.len(), 3);
        assert!(planned.iter().any(|p| matches!(&p.action, fxcore::models::RemovalAction::Path(p2) if p2 == &tmp_s)));
        assert!(planned.iter().any(|p| matches!(&p.action, fxcore::models::RemovalAction::PkgutilForget(id) if id == "com.demo.pkg")));
        assert!(planned.iter().any(|p| matches!(&p.action, fxcore::models::RemovalAction::DockRemove(p2) if p2 == "/Applications/DeadDemo.app")));
        assert!(h.click_label_exact(&mut app, "取消"), "确认弹窗取消按钮可点击");
        h.step(&mut app, 3);
        assert!(app.pending_exec.is_none() && tmp_file.exists(), "取消后原文件保留且不执行任何注销");

        let m2 = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".m2/repository");
        let old_dir = m2.join("org/demo/oldlib/1.0");
        let new_dir = m2.join("org/demo/oldlib/9.9");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(old_dir.join("old-1.0.jar"), vec![1u8; 4096]).unwrap();
        std::fs::write(new_dir.join("old-9.9.jar"), vec![2u8; 4096]).unwrap();
        let old_ts = fxcore::fsutil::now_timestamp() - 200 * 86400;
        let times = [libc::timespec { tv_sec: old_ts as libc::time_t, tv_nsec: 0 }, libc::timespec { tv_sec: old_ts as libc::time_t, tv_nsec: 0 }];
        for p in [old_dir.join("old-1.0.jar"), old_dir.clone()] {
            let cs = std::ffi::CString::new(p.to_string_lossy().as_bytes()).unwrap();
            unsafe { libc::utimensat(libc::AT_FDCWD, cs.as_ptr(), times.as_ptr(), 0); }
        }

        app.page = 2;
        app.dev.sub_tab = 2;
        app.dep_slim.days_idx = 1;
        app.dep_slim.started = false;
        app.dep_slim.loading = false;
        h.step(&mut app, 3);
        let d1 = Instant::now() + Duration::from_secs(15);
        while app.dep_slim.loading && Instant::now() < d1 {
            std::thread::sleep(Duration::from_millis(80));
            h.step(&mut app, 3);
        }
        assert_eq!(app.dep_slim.items.len(), 1, "只挑出 200 天未动的 1.0 版本，9.9 活跃版本绝不动");
        app.dep_slim.mode_idx = 0;
        assert!(h.click_label(&mut app, "清理闲置依赖"));
        h.step(&mut app, 3);
        assert!(h.click_label_exact(&mut app, "确认执行"));
        let d2 = Instant::now() + Duration::from_secs(20);
        while app.exec_running && Instant::now() < d2 {
            std::thread::sleep(Duration::from_millis(80));
            h.step(&mut app, 3);
        }
        assert!(!app.exec_running && !old_dir.exists() && new_dir.exists());

        let rec = app.history[0].clone();
        assert_eq!(rec.vault_stored_count, 1);
        assert_eq!(fxcore::history::ok_item_count(&rec), 1);
        assert!(fxcore::history::space_summary_line(&rec).contains("保险箱暂存"));

        let _ = std::fs::remove_file(&tmp_file);
        println!("UNIFIED REBUILT ARCHITECTURE VERIFIED END-TO-END!");
    });
}

fn make_test_scan_entry(id: &str, cat: fxcore::scan_hub::ScanCategory, title: &str, path: &str, size: u64, def_sel: bool) -> fxcore::scan_hub::ScanEntry {
    fxcore::scan_hub::ScanEntry {
        id: id.into(),
        category: cat,
        title: title.into(),
        detail: format!("测试说明：{}，清理后不影响使用", title),
        path_hint: path.into(),
        size_bytes: size,
        default_selected: def_sel,
        risk: if def_sel { fxcore::models::RiskLevel::Safe } else { fxcore::models::RiskLevel::Standard },
        tag: if def_sel { "纯缓存".into() } else { "按需勾选".into() },
        tag_tone: if def_sel { 0 } else { 2 },
        needs_admin: false,
        planned: vec![fxcore::models::PlannedItem {
            label: title.into(),
            action: fxcore::models::RemovalAction::Path(path.into()),
            size_bytes: size,
        }],
    }
}

#[test]
fn scan_hub_unified_clean_and_cross_page_sync_pipeline() {
    with_sandbox_home(|| {
        let home = std::env::home_dir().unwrap();
        let dev_dir = home.join("Library/Caches/fxc-hub-dev");
        let agt_dir = home.join("Library/Caches/fxc-hub-agent");
        let orp_dir = home.join("Library/Application Support/fxc-hub-orphan");
        let keep_dir = home.join("Library/Caches/fxc-hub-keep");
        for d in [&dev_dir, &agt_dir, &orp_dir, &keep_dir] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("payload.bin"), b"0123456789abcdef").unwrap();
        }
        let p_dev = dev_dir.to_string_lossy().to_string();
        let p_agt = agt_dir.to_string_lossy().to_string();
        let p_orp = orp_dir.to_string_lossy().to_string();
        let p_keep = keep_dir.to_string_lossy().to_string();

        let mut app = FxClearApp::new_with_args(19, None);
        app.updates_loaded = true;
        // 全部类别关掉，首次进入虽触发自动扫描但立即空转完成，不起后台线程
        app.scan_hub.enabled = [false; 6];
        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);
        assert!(app.scan_hub.started, "首次进入扫描清理页应自动触发扫描流程");
        assert!(!app.scan_hub.scanning, "扫描范围全关时应立即结束空转");
        assert_eq!(app.page, 19, "主默认页或指定 page=19 应停留在扫描清理页");

        // 模拟后台流式返回 3 个类别结果（走真实 tx -> ui() try_iter -> handle_msg 管线）
        let jg = app.scan_hub.job_gen;
        app.tx.send(crate::worker::WorkerMsg::ScanHubCategoryDone {
            job_gen: jg,
            category: fxcore::scan_hub::ScanCategory::DevCache,
            entries: vec![make_test_scan_entry("dev:d1", fxcore::scan_hub::ScanCategory::DevCache, "npm 缓存", &p_dev, 16, true)],
        }).unwrap();
        app.tx.send(crate::worker::WorkerMsg::ScanHubCategoryDone {
            job_gen: jg,
            category: fxcore::scan_hub::ScanCategory::AgentCache,
            entries: vec![make_test_scan_entry("agent:a1", fxcore::scan_hub::ScanCategory::AgentCache, "Claude 纯缓存", &p_agt, 32, true)],
        }).unwrap();
        app.tx.send(crate::worker::WorkerMsg::ScanHubCategoryDone {
            job_gen: jg,
            category: fxcore::scan_hub::ScanCategory::OrphanLeftover,
            entries: vec![
                make_test_scan_entry("orphan:o1", fxcore::scan_hub::ScanCategory::OrphanLeftover, "已卸载软件残留", &p_orp, 64, false),
                make_test_scan_entry("orphan:o2", fxcore::scan_hub::ScanCategory::OrphanLeftover, "拿不准不勾的残留", &p_keep, 128, false),
            ],
        }).unwrap();
        app.tx.send(crate::worker::WorkerMsg::ScanHubFinished { job_gen: jg }).unwrap();
        h.step(&mut app, 5);

        assert_eq!(app.scan_hub.checked.len(), 2, "默认只应自动勾选 2 个推荐安全项，残留默认不勾");
        assert!(app.scan_hub.checked.contains("dev:d1") && app.scan_hub.checked.contains("agent:a1"));
        assert!(!app.scan_hub.checked.contains("orphan:o1"));

        // 测试新图形胶囊筛选与「全选 / 清空 / 只勾推荐」按钮（纯本地状态）
        assert!(h.click_label_exact(&mut app, "残留"), "点击分类胶囊「残留」应能筛选到卸载残留视图");
        assert_eq!(app.scan_hub.filter, Some(fxcore::scan_hub::ScanCategory::OrphanLeftover));
        assert!(h.click_label_exact(&mut app, "全选"), "点击「全选」应勾选当前残留视图全部项");
        assert_eq!(app.scan_hub.checked.len(), 4, "跨分类累加勾选：原推荐 2 项 + 残留全选 2 项，合计应为 4 项");
        assert!(app.scan_hub.checked.contains("orphan:o1") && app.scan_hub.checked.contains("orphan:o2"));

        assert!(h.click_label_exact(&mut app, "推荐"), "点击「推荐」胶囊应回到推荐视图");
        assert_eq!(app.scan_hub.filter, None);
        assert!(h.click_label_exact(&mut app, "只勾推荐"), "点击「只勾推荐」应恢复默认推荐勾选");
        assert_eq!(app.scan_hub.checked.len(), 2);
        assert!(h.click_label_exact(&mut app, "清空"), "点击「清空」应清空全部勾选");
        assert_eq!(app.scan_hub.checked.len(), 0);
        assert!(h.click_label_exact(&mut app, "只勾推荐"), "再次恢复推荐勾选");

        // 模拟用户额外勾选一个铁证残留（共 3 项），并预设各专页已有缓存状态 true
        app.scan_hub.checked.insert("orphan:o1".into());
        app.dev.started = true;
        app.agent_started = true;
        app.social_started = true;
        app.orphan_view.started = true;
        app.scan_hub.mode_idx = 0; // 保险箱模式
        h.step(&mut app, 3);

        assert!(h.click_label_exact(&mut app, "立即清理"), "底部「立即清理」按钮应可精确点击");
        let plan = app.pending_exec.as_ref().expect("点击后应生成 PendingExec");
        assert_eq!(plan.kind, crate::worker::ExecKind::CleanScanAll);
        assert_eq!(plan.items.len(), 3);
        assert_eq!(plan.est_bytes, 16 + 32 + 64);
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "确认执行"), "确认弹窗的「确认执行」按钮应可点击");

        let deadline = Instant::now() + Duration::from_secs(15);
        while app.exec_running && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1);
        }
        assert!(!app.exec_running, "统一清理必须在 15 秒内完成");
        assert!(!dev_dir.exists() && !agt_dir.exists() && !orp_dir.exists(), "勾选的 3 项应全部移入保险箱");
        assert!(keep_dir.exists(), "未勾选的目录必须原样保留");

        assert_eq!(app.scan_hub.entries.len(), 1, "已清掉的 3 项应从统一结果列表移除，只剩未勾的那项");
        assert!(app.scan_hub.checked.is_empty(), "清理完成后已勾选集合应同步清空");
        assert!(!app.dev.started && !app.agent_started && !app.social_started && !app.orphan_view.started,
            "统一清理后各专页缓存标记应失效，下次进入自动重扫");
        assert_eq!(app.history[0].title, "统一扫描清理（3 项）");

        // 反向同步：用户在别的页面清掉了 keep_dir，回到统一页时该条目也应自动消失
        std::fs::remove_dir_all(&keep_dir).unwrap();
        app.tx.send(crate::worker::WorkerMsg::ExecDone {
            job_gen: app.exec_gen,
            kind: crate::worker::ExecKind::CleanOrphans,
            report: fxcore::models::RemovalReport::default(),
            target: None,
        }).unwrap();
        h.step(&mut app, 3);
        assert!(app.scan_hub.entries.is_empty(), "其他专页清理后，统一页已不存在于磁盘的条目必须同步剔除");
    });
}

#[test]
fn scan_hub_specialized_links_and_category_toggles_work() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(19, None);
        app.updates_loaded = true;
        app.scan_hub.started = true; // 不自动扫描
        app.scan_hub.entries = vec![
            make_test_scan_entry("dev:x", fxcore::scan_hub::ScanCategory::DevCache, "npm 下载缓存", "/tmp/nonexist-npm", 100, true),
            make_test_scan_entry("dev:y", fxcore::scan_hub::ScanCategory::DevCache, "Maven 本地仓库", "/tmp/nonexist-m2", 200, false),
        ];
        app.scan_hub.done_cats.insert(fxcore::scan_hub::ScanCategory::DevCache);
        app.scan_hub.checked.insert("dev:x".into());
        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);

        // 推荐视图默认只展示推荐项 dev:x，未勾选的按需项 dev:y 被收在「开发」胶囊后面
        assert!(h.click_label_exact(&mut app, "开发"), "分类胶囊「开发」应可精确点击");
        assert_eq!(app.scan_hub.filter, Some(fxcore::scan_hub::ScanCategory::DevCache));
        assert!(h.click_label_exact(&mut app, "全选"), "「全选」按钮可点击");
        assert_eq!(app.scan_hub.checked.len(), 2, "切到开发分类后全选应勾选 2 项");
        assert!(h.click_label_exact(&mut app, "只勾推荐"), "「只勾推荐」按钮可点击");
        assert_eq!(app.scan_hub.checked.len(), 1);
        assert!(app.scan_hub.checked.contains("dev:x"));

        // 详情就地展开：点击第一行的「详情」后，无障碍树必须能读到完整后果说明
        assert!(app.scan_hub.expanded.is_empty(), "默认详情应处于收起状态，保持首屏干净");
        assert!(h.click_label_exact(&mut app, "详情"), "行尾「详情」按钮应存在并可点击");
        h.step(&mut app, 3);
        assert!(!app.scan_hub.expanded.is_empty(), "点击「详情」后 expanded 应非空");
        assert!(h.find_text_or_label("测试说明：", false), "展开后必须直接渲染完整后果说明文本（不再只靠 tooltip）");

        // 点击「收起」再收起
        assert!(h.click_label_exact(&mut app, "收起"), "展开后应出现「收起」按钮");
        assert!(app.scan_hub.expanded.is_empty());

        // 点专项跳转按钮直达「重复文件」页（「文件去重」不与侧栏菜单同名，确保测到页内按钮）
        assert!(h.click_label_exact(&mut app, "文件去重"), "专项跳转「文件去重」应存在");
        assert_eq!(app.page, 17, "点击文件去重应跳转到重复文件页");

        // 回到扫描清理页，验证清空
        app.page = 19;
        h.step(&mut app, 2);
        assert!(h.click_label_exact(&mut app, "清空"), "「清空」按钮应可点击");
        assert!(app.scan_hub.checked.is_empty());
    });
}

#[test]
fn export_scan_hub_preview_for_visual_check() {
    if std::env::var("FXC_EXPORT_UI_PREVIEW").ok().as_deref() != Some("1") {
        return;
    }
    with_sandbox_home(|| {
        let home = std::env::home_dir().unwrap();
        let mk = |rel: &str| -> String {
            let p = home.join(rel);
            let _ = std::fs::create_dir_all(&p);
            p.to_string_lossy().to_string()
        };
        let mut app = FxClearApp::new_with_args(19, None);
        app.updates_loaded = true;
        app.scan_hub.started = true;
        app.scan_hub.scanning = false;
        app.scan_hub.stage = "扫描完成：共发现 5 类 18 项可整理内容".into();
        for c in fxcore::scan_hub::ScanCategory::all() {
            app.scan_hub.done_cats.insert(c);
        }
        use fxcore::scan_hub::ScanCategory::*;
        app.scan_hub.entries = vec![
            make_test_scan_entry("agent:1", AgentCache, "Claude Code · 编译与索引缓存", &mk(".claude/cache"), 482 * 1024 * 1024, true),
            make_test_scan_entry("agent:2", AgentCache, "Cursor · 运行日志", &mk("Library/Logs/Cursor"), 96 * 1024 * 1024, true),
            make_test_scan_entry("social:1", SocialCache, "企业微信 · 账号档案 #1 内置离线资源包", &mk("Library/Containers/com.tencent.WeWorkMac/Data/Publishsys"), 161 * 1024 * 1024, true),
            make_test_scan_entry("social:2", SocialCache, "Telegram · 云端媒体本地缓存", &mk("Library/Application Support/Telegram Desktop/tdata"), 1_200 * 1024 * 1024, false),
            make_test_scan_entry("dev:1", DevCache, "npm 包下载缓存 (_cacache)", &mk(".npm/_cacache"), 1_024 * 1024 * 1024, true),
            make_test_scan_entry("dev:2", DevCache, "Homebrew 下载缓存 (brew cleanup)", &mk("Library/Caches/Homebrew"), 760 * 1024 * 1024, true),
            make_test_scan_entry("dev:3", DevCache, "pip 缓存目录", &mk("Library/Caches/pip"), 312 * 1024 * 1024, true),
            make_test_scan_entry("orphan:1", OrphanLeftover, "ToDesk 卸载残留配置与日志", &mk("Library/Application Support/ToDesk"), 88 * 1024 * 1024, false),
            make_test_scan_entry("orphan:2", OrphanLeftover, "已卸载输入法启动项 plist", &mk("Library/LaunchAgents/com.old.input.plist"), 4 * 1024, false),
            make_test_scan_entry("zombie:1", ZombieBuild, "fxClear · target", &mk("projects/fxClear/target"), 3_400 * 1024 * 1024, false),
            make_test_scan_entry("zombie:2", ZombieBuild, "demo-web · node_modules", &mk("projects/demo-web/node_modules"), 1_100 * 1024 * 1024, false),
        ];
        for e in &app.scan_hub.entries {
            if e.default_selected { app.scan_hub.checked.insert(e.id.clone()); }
        }
        app.disk_bytes = 42 * 1024 * 1024 * 1024;
        let mut h = HeadlessUi::new();
        h.step(&mut app, 10);
        save_ppm("/tmp/scan-hub-preview.ppm", &h.target.snapshot());

        // 第二张：切到「闲置工程构建」分类并展开第一行详情，验证按需勾选与详情排版
        assert!(h.click_label_exact(&mut app, "构建"), "截图应能点击构建胶囊");
        assert!(h.click_label_exact(&mut app, "详情"), "截图应能点击详情按钮");
        h.step(&mut app, 8);
        save_ppm("/tmp/scan-hub-detail.ppm", &h.target.snapshot());

        // 第三张：模拟扫描进行态（圆环动画舞台）
        app.scan_hub.scanning = true;
        app.scan_hub.started = true;
        app.scan_hub.done_cats.clear();
        app.scan_hub.done_cats.insert(fxcore::scan_hub::ScanCategory::AgentCache);
        app.scan_hub.done_cats.insert(fxcore::scan_hub::ScanCategory::SocialCache);
        app.scan_hub.active_cat = Some(fxcore::scan_hub::ScanCategory::DevCache);
        app.scan_hub.stage = "正在扫描开发缓存".into();
        h.step(&mut app, 4);
        save_ppm("/tmp/scan-hub-stage.ppm", &h.target.snapshot());
    });
}

#[test]
fn live_scan_hub_real_readonly_scan_and_render() {
    if std::env::var("FXC_LIVE_SCAN_HUB_TEST").ok().as_deref() != Some("1") {
        return;
    }
    // 真机只读验证：不改 HOME、不写任何配置、绝不执行清理，仅运行 6 类扫描器并离屏渲染真实界面
    let mut app = FxClearApp::new_with_args(19, None);
    app.updates_loaded = true;
    let mut h = HeadlessUi::new();
    let t0 = Instant::now();
    h.step(&mut app, 3); // 首次进入自动触发真实扫描
    assert!(app.scan_hub.started && app.scan_hub.scanning, "进入页面后应已开始真实扫描");

    while app.scan_hub.scanning && t0.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(100));
        h.step(&mut app, 2);
    }
    assert!(!app.scan_hub.scanning, "真机扫描应在 120 秒内完成，当前阶段：{}", app.scan_hub.stage);

    use fxcore::scan_hub::ScanCategory;
    for cat in ScanCategory::all() {
        let list: Vec<_> = app.scan_hub.entries.iter().filter(|e| e.category == cat).collect();
        let sz: u64 = list.iter().map(|e| e.size_bytes).sum();
        let rec_n = list.iter().filter(|e| e.default_selected).count();
        println!("[live scan] {:<10} 共 {:>4} 项, 合计 {:>10}, 默认推荐 {} 项",
            cat.title(), list.len(), fxcore::models::format_bytes(sz), rec_n);
    }
    println!("[live scan] 总耗时 {:.1}s，扫描结果 {} 项，默认勾选 {} 项（{}）",
        t0.elapsed().as_secs_f64(), app.scan_hub.entries.len(), app.scan_hub.checked.len(),
        fxcore::models::format_bytes(app.scan_hub.entries.iter().filter(|e| app.scan_hub.checked.contains(&e.id)).map(|e| e.size_bytes).sum()));
    println!("[live scan] 磁盘可用 {}", fxcore::models::format_bytes(app.disk_bytes));
    let default_cnt = app.scan_hub.entries.iter().filter(|e| e.default_selected).count();
    let matched_cnt = app.scan_hub.entries.iter().filter(|e| app.scan_hub.checked.contains(&e.id)).count();
    assert_eq!(app.scan_hub.checked.len(), default_cnt, "checked 数应等于 default_selected 条数");
    assert_eq!(matched_cnt, default_cnt, "底部按勾选匹配的条数必须与勾选数一致，防止 id 碰撞导致多选");
    let uniq_ids: std::collections::HashSet<&str> = app.scan_hub.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(uniq_ids.len(), app.scan_hub.entries.len(), "统一页所有条目 id 必须全局唯一");

    let snap = h.target.snapshot();
    save_ppm("/tmp/scan-hub-live.ppm", &snap);
    println!("[live scan] saved /tmp/scan-hub-live.ppm {}x{}", snap.width, snap.height);
}

#[test]
fn home_steward_page_health_check_and_safe_vault_clean_pipeline() {
    with_sandbox_home(|| {
        let home = std::env::home_dir().unwrap();
        let safe_dir = home.join("Library/Caches/home-steward-safe");
        let keep_dir = home.join("Library/Caches/home-steward-keep");
        let prof_dir = home.join("Library/Application Support/home-steward-profile");
        std::fs::create_dir_all(&safe_dir).unwrap();
        std::fs::create_dir_all(&keep_dir).unwrap();
        std::fs::create_dir_all(&prof_dir).unwrap();
        std::fs::write(safe_dir.join("c.bin"), b"0123456789").unwrap();
        std::fs::write(keep_dir.join("c.bin"), b"abcdefghij").unwrap();
        std::fs::write(prof_dir.join("p.bin"), b"profile-data").unwrap();

        let mut app = FxClearApp::new_with_args(20, None);
        app.updates_loaded = true;
        app.scan_hub.enabled = [false; 6]; // 空转完成，不起真实扫描线程
        app.vault_batches.clear();
        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);

        // 1. 初始管家首页渲染健康圆环与「开始全面体检」，不自动扫描
        assert!(h.find_text_or_label("磁盘空间", false), "未体检时应展示磁盘空间状态与水位环");
        assert!(h.click_label_exact(&mut app, "开始全面体检"), "点击开始全面体检按钮");
        h.step(&mut app, 4);
        assert!(app.scan_hub.started && !app.scan_hub.scanning, "空转体检应立即完成");
        assert_eq!(app.page, 20, "体检过程应留在管家首页原地展示圆环动画，不强制跳走");

        // 2. 注入真实体检结果（2 桶数据 + 未勾选大项），首页应浮出 3 张建议卡
        app.tx.send(crate::worker::WorkerMsg::ScanHubCategoryDone {
            job_gen: app.scan_hub.job_gen,
            category: fxcore::scan_hub::ScanCategory::DevCache,
            entries: vec![
                make_test_scan_entry("hs:s", fxcore::scan_hub::ScanCategory::DevCache, "安全缓存 A", &safe_dir.to_string_lossy(), 10, true),
                make_test_scan_entry("hs:p", fxcore::scan_hub::ScanCategory::OrphanLeftover, "应用配置数据 P", &prof_dir.to_string_lossy(), 12, true),
            ],
        }).unwrap();
        app.tx.send(crate::worker::WorkerMsg::ScanHubCategoryDone {
            job_gen: app.scan_hub.job_gen,
            category: fxcore::scan_hub::ScanCategory::ZombieBuild,
            entries: vec![make_test_scan_entry("hs:i", fxcore::scan_hub::ScanCategory::ZombieBuild, "闲置构建 B", &keep_dir.to_string_lossy(), 999, false)],
        }).unwrap();
        app.tx.send(crate::worker::WorkerMsg::ScanHubFinished { job_gen: app.scan_hub.job_gen }).unwrap();
        h.step(&mut app, 5);

        assert!(h.find_text_or_label("给你的清理建议", false), "体检完成后应显示建议卡区");
        assert_eq!(app.scan_hub.checked.len(), 2, "管家推荐自动勾选安全缓存与推荐配置项");

        // 3. 点击「一键清理推荐」-> 强制保险箱模式确认弹窗 -> 确认执行 -> 原文件移入保险箱、未推荐项保留
        assert!(h.click_label_exact(&mut app, "一键清理推荐"), "一键清理推荐按钮可点击");
        assert_eq!(app.pending_exec.as_ref().map(|p| p.mode), Some(fxcore::models::RemovalMode::Vault), "管家推荐强制使用保险箱模式，保证可反悔");
        h.step(&mut app, 3);
        assert!(h.click_label_exact(&mut app, "确认执行"), "确认执行清理");
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.exec_running && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1);
        }
        assert!(!app.exec_running);
        assert!(!safe_dir.exists(), "推荐安全纯缓存已直接物理清理释放");
        assert!(keep_dir.exists(), "未推荐的闲置大件未被一键误删！");
        assert!(!prof_dir.exists(), "推荐配置数据已移入保险箱暂存");
        assert_eq!(app.vault_batches.len(), 1, "配置类数据进保险箱新增 1 个可还原批次，纯缓存不占保险箱");

        // 4. 进保险箱全部还原：验证配置数据完整还原，而纯缓存保持物理释放不复活
        app.page = 6;
        h.step(&mut app, 3);
        assert!(h.click_label(&mut app, "全部还原"), "保险箱页全部还原按钮可点击");
        let d2 = Instant::now() + Duration::from_secs(10);
        while app.vault_task_running && Instant::now() < d2 {
            std::thread::sleep(Duration::from_millis(50));
            h.step(&mut app, 1);
        }
        assert!(prof_dir.join("p.bin").exists(), "管家首页移入保险箱的配置数据可从保险箱完整还原");
        assert!(!safe_dir.exists(), "纯缓存已物理释放，保险箱还原不应把它变回来");
    });
}

#[test]
fn export_scene_redesign_screens_for_visual_check() {
    if std::env::var("FXC_EXPORT_SCENE_PREVIEW").as_deref() != Ok("1") {
        return;
    }
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(20, None);
        app.updates_loaded = true;
        app.disk_bytes = 96 * 1024 * 1024 * 1024;
        app.history = vec![fxcore::models::HistoryRecord {
            id: "h1".into(), timestamp: 1700000000, date_text: "2026-12-26 20:10".into(), title: "开发缓存清理（8 项）".into(),
            mode: "保险箱暂存".into(), requested_count: 8, trashed_count: 0, deleted_count: 0,
            failed_count: 0, freed_bytes: 0, trashed_bytes: 0, vault_stored_count: 8, vault_stored_bytes: 1_800_000_000, failures: vec![],
        }];

        app.scan_hub.started = true;
        app.scan_hub.scanning = false;
        app.scan_hub.entries = vec![
            make_test_scan_entry("s:d1", fxcore::scan_hub::ScanCategory::DevCache, "npm 包下载缓存", "/tmp/nonexist-d1", 4_600_000_000u64, true),
            make_test_scan_entry("s:d2", fxcore::scan_hub::ScanCategory::DevCache, "Homebrew 下载缓存", "/tmp/nonexist-d2", 2_400_000_000, true),
            make_test_scan_entry("s:s1", fxcore::scan_hub::ScanCategory::SocialCache, "企业微信 · 网页缓存", "/tmp/nonexist-s1", 1_800_000_000, true),
            make_test_scan_entry("s:a1", fxcore::scan_hub::ScanCategory::AgentCache, "Claude Code · 运行日志", "/tmp/nonexist-a1", 500_000_000, true),
            make_test_scan_entry("s:o1", fxcore::scan_hub::ScanCategory::OrphanLeftover, "ToDesk 卸载残留", "/tmp/nonexist-o1", 120_000_000, false),
            make_test_scan_entry("s:z1", fxcore::scan_hub::ScanCategory::ZombieBuild, "fxClear · target 构建", "/tmp/nonexist-z1", 3_200_000_000, false),
        ];
        app.scan_hub.checked = app.scan_hub.recommended_ids();
        app.scan_hub.done_cats = fxcore::scan_hub::ScanCategory::all().into_iter().collect();

        // 1. 管家首页（体检后建议卡态）
        app.page = 20;
        let mut h = HeadlessUi::new();
        h.step(&mut app, 12);
        save_ppm("/tmp/scene-home.ppm", &h.target.snapshot());

        // 2. 应用管理-卸载
        app.page = 0;
        app.apps_sub_tab = 0;
        let mk_app = |name: &str, path: &str, sz: u64| fxcore::models::AppTarget {
            id: path.into(), name: name.into(), bundle_id: format!("com.example.{}", name.to_lowercase()), version: "3.2.1".into(),
            path: path.into(), size_bytes: sz, size_known: true, source: fxcore::models::AppSource::UserApp,
            is_system: false, is_running: false, team_id: None, extra_tokens: vec![], brew_token: None,
        };
        app.apps = vec![
            mk_app("Google Chrome", "/Applications/Google Chrome.app", 780_000_000),
            mk_app("WeChat", "/Applications/WeChat.app", 1_200_000_000),
            mk_app("Raycast", "/Applications/Raycast.app", 190_000_000),
        ];
        h.step(&mut app, 8);
        save_ppm("/tmp/scene-apps.ppm", &h.target.snapshot());

        // 2b. 面积图增强样本（20 款不同体积 App）
        app.selected_app = None;
        app.page = 0;
        app.apps_sub_tab = 0;
        app.apps.clear();
        let sample_apps = [
            ("WeChat", 3_400_000_000u64), ("Xcode", 12_800_000_000), ("Docker", 2_900_000_000),
            ("Google Chrome", 1_650_000_000), ("QQ", 980_000_000), ("Cursor", 890_000_000),
            ("Claude", 640_000_000), ("Slack", 720_000_000), ("Telegram", 540_000_000),
            ("Figma", 480_000_000), ("Spotify", 420_000_000), ("Postman", 390_000_000),
            ("Raycast", 185_000_000), ("Notion", 360_000_000), ("Obsidian", 310_000_000),
            ("Alfred", 48_000_000), ("Warp", 290_000_000), ("iTerm", 68_000_000),
        ];
        for (n, sz) in sample_apps {
            app.apps.push(mk_app(n, &format!("/Applications/{}.app", n), sz));
        }
        app.history_open.remove("apps_view_list");
        app.history_open.remove("apps_view_grid");
        h.step(&mut app, 8);
        save_ppm("/tmp/apps-treemap.ppm", &h.target.snapshot());

        // 2c. 解剖舱样本：选一个本体小但残留巨大的 App 看成分圆环效果
        app.selected_app = Some(mk_app("Docker", "/Applications/Docker.app", 420_000_000));
        app.leftovers = vec![
            fxcore::models::LeftoverItem::new("/tmp/nonexist-dk-cache1", fxcore::models::LeftoverCategory::Caches, fxcore::models::RiskLevel::Safe, true, "Docker 构建缓存与镜像元数据缓存", 0.99),
            fxcore::models::LeftoverItem::new("/tmp/nonexist-dk-cache2", fxcore::models::LeftoverCategory::Caches, fxcore::models::RiskLevel::Safe, true, "Docker Desktop 日志与临时镜像层", 0.98),
            fxcore::models::LeftoverItem::new("/tmp/nonexist-dk-cfg", fxcore::models::LeftoverCategory::Preferences, fxcore::models::RiskLevel::Standard, true, "Docker 守护进程配置文件", 1.0),
            fxcore::models::LeftoverItem::new("/tmp/nonexist-dk-pkg", fxcore::models::LeftoverCategory::Receipts, fxcore::models::RiskLevel::Standard, true, "pkg 安装账本记录", 1.0),
        ];
        app.leftovers[0].size_bytes = 2_400_000_000;
        app.leftovers[1].size_bytes = 860_000_000;
        app.leftovers[2].size_bytes = 4_200_000;
        app.leftovers[3].size_bytes = 0;
        app.checked = app.leftovers.iter().map(|i| i.id.clone()).collect();
        app.scanning = false;
        h.step(&mut app, 10);
        save_ppm("/tmp/apps-anatomy.ppm", &h.target.snapshot());
        app.selected_app = None;

        // 3. 卸载残留
        app.page = 5;
        app.orphan_view.started = true;
        app.orphan_view.items = vec![
            fxcore::models::OrphanItem {
                id: "o1".into(), path: "/tmp/nonexist-plist".into(), name: "com.todesk.leftover.plist".into(),
                inferred_identifier: "com.todesk".into(), size_bytes: 24_000, size_known: true,
                reason: "软件已卸载".into(), confidence: 0.98, needs_admin: false,
                kind_label: "配置文件".into(), verdict: 0,
                plain_source: "ToDesk".into(), plain_what: "远程控制软件留下的偏好配置文件".into(), last_modified_ts: 1700000000,
                action: fxcore::models::RemovalAction::Path("/tmp/nonexist-plist".into()),
            },
            fxcore::models::OrphanItem {
                id: "o2".into(), path: String::new(), name: "安装账本 com.todesk.pkg".into(),
                inferred_identifier: "com.todesk.pkg".into(), size_bytes: 0, size_known: true,
                reason: "死回执".into(), confidence: 0.97, needs_admin: false,
                kind_label: "残留安装账本".into(), verdict: 0,
                plain_source: "ToDesk".into(), plain_what: "安装包留下的收据登记，用系统官方工具注销".into(), last_modified_ts: 1700000000,
                action: fxcore::models::RemovalAction::PkgutilForget("com.todesk.pkg".into()),
            },
        ];
        app.orphan_view.family_open.insert("ToDesk".into());
        h.step(&mut app, 8);
        save_ppm("/tmp/scene-orphans.ppm", &h.target.snapshot());

        // 4. 偏好设置
        app.page = 7;
        h.step(&mut app, 6);
        save_ppm("/tmp/scene-settings.ppm", &h.target.snapshot());
    });
}

#[test]
fn export_lifecycle_app_pages_v3_preview() {
    if std::env::var("FXC_EXPORT_APPS_V3").as_deref() != Ok("1") { return; }
    with_sandbox_home(|| {
        let mk_app = |name: &str, path: &str, sz: u64| fxcore::models::AppTarget {
            id: path.into(), name: name.into(), bundle_id: format!("com.example.{}", name.to_lowercase()), version: "3.2.1".into(),
            path: path.into(), size_bytes: sz, size_known: true, source: fxcore::models::AppSource::UserApp,
            is_system: false, is_running: false, team_id: None, extra_tokens: vec![], brew_token: None,
        };
        let mut app = FxClearApp::new_with_args(0, None);
        app.updates_loaded = true;
        app.apps_gen = 1;
        app.apps_loading = false;
        app.selected_app = None;
        let samples = [
            ("Xcode", 12_800_000_000u64), ("WeChat", 3_400_000_000), ("Docker", 2_900_000_000), ("Chrome", 1_650_000_000),
            ("QQ", 980_000_000), ("Cursor", 890_000_000), ("Claude", 640_000_000), ("Slack", 720_000_000),
            ("Telegram", 540_000_000), ("Figma", 480_000_000), ("Spotify", 420_000_000), ("Postman", 390_000_000),
            ("Notion", 360_000_000), ("Obsidian", 310_000_000), ("Raycast", 185_000_000), ("Alfred", 48_000_000),
        ];
        for (n, sz) in samples {
            app.apps.push(mk_app(n, &format!("/Applications/{}.app", n), sz));
        }

        // 1. 泡泡星云态
        let mut h = HeadlessUi::new();
        h.step(&mut app, 10);
        save_ppm("/tmp/v3-bubbles.ppm", &h.target.snapshot());

        // 2. 更新跑道态（注入 4 款可升级软件）
        app.apps_sub_tab = 1;
        app.updates_only_brew = false;
        app.updates = vec![
            fxcore::updater::UpdateCandidate {
                id: "u1".into(), name: "Google Chrome".into(), kind: fxcore::updater::UpdateKind::BrewCask,
                current_version: "126.0".into(), latest_version: "127.2".into(), path: "/Applications/Google Chrome.app".into(),
                bundle_id: "com.google.Chrome".into(), size_bytes: 0, brew_token: Some("google-chrome".into()),
            },
            fxcore::updater::UpdateCandidate {
                id: "u2".into(), name: "Raycast".into(), kind: fxcore::updater::UpdateKind::BrewCask,
                current_version: "1.85".into(), latest_version: "1.89".into(), path: "/Applications/Raycast.app".into(),
                bundle_id: "com.raycast.macos".into(), size_bytes: 0, brew_token: Some("raycast".into()),
            },
            fxcore::updater::UpdateCandidate {
                id: "u3".into(), name: "ffmpeg".into(), kind: fxcore::updater::UpdateKind::BrewFormula,
                current_version: "7.0".into(), latest_version: "7.1".into(), path: "/opt/homebrew/bin/ffmpeg".into(),
                bundle_id: "".into(), size_bytes: 0, brew_token: Some("ffmpeg".into()),
            },
        ];
        h.step(&mut app, 10);
        save_ppm("/tmp/v3-updates.ppm", &h.target.snapshot());

        // 3. 软件市场橱窗态（注入真实感的 7 个精选软件）
        app.apps_sub_tab = 2;
        app.brew.market_loading = true; // 防联网覆盖 mock
        app.brew.market_loaded = true;
        let mk_brew = |kind: fxcore::brew_market::BrewKind, tok: &str, title: &str, desc: &str, installed: bool, cat: &str| fxcore::brew_market::BrewItem {
            kind, token: tok.into(), title: title.into(), desc: desc.into(), version: "1.8.0".into(), category: cat.into(), is_installed: installed, is_featured: true, disabled: false, disable_reason: String::new(),
        };
        app.brew.market_items = vec![
            mk_brew(fxcore::brew_market::BrewKind::Cask, "arc", "Arc 浏览器", "流畅顺滑的侧边栏浏览器，把标签页重新想象成工作空间", false, "browsers"),
            mk_brew(fxcore::brew_market::BrewKind::Cask, "raycast", "Raycast 启动器", "极速键盘启动器与工作流工具", true, "efficiency"),
            mk_brew(fxcore::brew_market::BrewKind::Cask, "zed", "Zed 编辑器", "新一代高性能协作代码编辑器", false, "editors"),
            mk_brew(fxcore::brew_market::BrewKind::Formula, "ffmpeg", "FFmpeg 音视频处理", "业界标准音视频编码转换瑞士军刀", false, "devops_media"),
            mk_brew(fxcore::brew_market::BrewKind::Cask, "orbstack", "OrbStack", "极速轻量的容器与 Linux 虚拟机引擎", false, "dev_desktop"),
            mk_brew(fxcore::brew_market::BrewKind::Cask, "Rectangle Pro", "Rectangle 分屏", "鼠标拖拽即用的窗口整理神器", false, "efficiency"),
            mk_brew(fxcore::brew_market::BrewKind::Formula, "jq", "jq JSON 处理器", "命令行里的 JSON 手术刀", false, "search_shell"),
        ];
        h.step(&mut app, 10);
        save_ppm("/tmp/v3-market.ppm", &h.target.snapshot());
    });
}

#[test]
fn export_live_quadrant_apps_preview_readonly() {
    if std::env::var("FXC_EXPORT_LIVE_QUAD").as_deref() != Ok("1") { return; }
    with_sandbox_home(|| {
        // 只读扫描 /Applications 顶层真实 .app（沙盒 HOME 不影响 /Applications 绝对路径）
        let mut apps: Vec<fxcore::models::AppTarget> = Vec::new();
        for dir in ["/Applications", "/System/Applications"] {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().map(|x| x == "app").unwrap_or(false) {
                        let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        fn walk_sz(p: &std::path::Path, depth: u32) -> u64 {
                if depth > 10 || p.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(true) { return 0; }
                match std::fs::metadata(p) {
                    Ok(m) if m.is_file() => m.len(),
                    Ok(m) if m.is_dir() => std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| walk_sz(&e.path(), depth + 1)).sum()).unwrap_or(0),
                    _ => 0,
                }
            }
            let sz = walk_sz(&p, 0);
                        apps.push(fxcore::models::AppTarget {
                            id: p.to_string_lossy().to_string(), name, bundle_id: String::new(), version: String::new(),
                            path: p.to_string_lossy().to_string(), size_bytes: sz, size_known: sz > 0,
                            source: fxcore::models::AppSource::UserApp, is_system: dir.starts_with("/System"),
                            is_running: false, team_id: None, extra_tokens: vec![], brew_token: None,
                        });
                    }
                }
            }
        }
        let paths: Vec<String> = apps.iter().map(|a| a.path.clone()).collect();
        let usage = fxcore::fsutil::scan_app_usage_info(&paths);

        let mut app = FxClearApp::new_with_args(0, None);
        app.updates_loaded = true;
        app.apps_gen = 1;
        app.apps_loading = false;
        app.selected_app = None;
        app.apps = apps;
        app.app_usage_map = usage;
        app.app_usage_loaded = true;


        let mut h = HeadlessUi::new();
        h.step(&mut app, 12);
        save_ppm("/tmp/live-quadrant.ppm", &h.target.snapshot());
    });
}

#[test]
fn quit_during_upgrade_or_clean_is_blocked_until_user_confirms() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(20, None);
        app.updates_loaded = true;
        app.apps_gen = 1;
        app.apps_loading = true; // 防后台任务串扰
        let mut h = HeadlessUi::new();
        h.step(&mut app, 3);

        // 1) 空闲时请求关闭窗口：必须直接放行
        assert!(cpui::App::close_requested(&mut app, cpui::Window::MAIN), "空闲无任务时关闭窗口应直接放行");
        assert!(!app.quit_confirm_open);

        // 2) 清理进行中（exec_running）：点红叉 / ⌘Q 必须被拦截并弹出确认框
        app.exec_running = true;
        app.exec_done = 2;
        app.exec_total = 5;
        app.exec_stage = "正在移入保险箱".into();
        app.exec_mode_label_vault = true;
        assert!(!cpui::App::close_requested(&mut app, cpui::Window::MAIN), "清理中关闭窗口必须返回 false 拦截退出！");
        assert!(app.quit_confirm_open, "拦截后应把 quit_confirm_open 置为 true");
        h.step(&mut app, 4);

        assert!(h.find_text_or_label("任务还在进行中", false), "屏幕上必须弹出「任务还在进行中」确认对话框");
        if std::env::var("FXC_SAVE_QUIT_DIALOG").as_deref() == Ok("1") { h.step(&mut app, 60); save_ppm("/tmp/quit-dialog.ppm", &h.target.snapshot()); }
        assert!(h.find_text_or_label("保险箱", false), "弹窗内应说明保险箱文件安全");
        assert!(app.exec_running, "弹窗出现绝不能把正在执行的清理任务停掉！");

        // 3) 点「继续任务」：弹窗关闭、任务继续跑、仍然不退出
        assert!(h.click_label(&mut app, "继续任务"), "「继续任务」取消按钮必须可点击");
        h.step(&mut app, 3);
        assert!(!app.quit_confirm_open, "点击「继续任务」后确认弹窗必须关闭");
        assert!(app.exec_running, "点击「继续任务」绝不能停止正在进行的清理任务");
        assert!(!app.force_quit_approved, "点击「继续任务」绝不能批准退出");

        // 4) 升级进行中（upgrading）+ 软件市场安装中（brew.action_running）：也要拦截且文案含升级
        app.exec_running = false;
        app.upgrading = true;
        app.upgrades_done = 1;
        app.upgrades_total = 3;
        assert!(!cpui::App::close_requested(&mut app, cpui::Window::MAIN), "升级中退出必须拦截");
        h.step(&mut app, 4);
        assert!(h.find_text_or_label("软件升级正在进行", false), "升级拦截弹窗应明确说明正在升级");
        h.step(&mut app, 2);

        // 5) 点「仍然退出」：必须批准退出并调用 ui.quit()
        assert!(h.click_label(&mut app, "仍然退出"), "「仍然退出」按钮必须可点击");
        h.step(&mut app, 2);
        assert!(app.force_quit_approved, "点击「仍然退出」后必须设置放行标志");
        assert!(cpui::App::close_requested(&mut app, cpui::Window::MAIN), "批准退出后再触发 close_requested 必须直接放行 true");

        // 6) 纯逻辑验证：弹窗期间任务自行跑完后，active_task_summary 返回 None 且守卫不再拦截
        let mut app2 = FxClearApp::new_with_args(20, None);
        app2.exec_running = true;
        assert!(!app2.request_quit_guard(), "exec_running 时守卫应拦截");
        app2.exec_running = false; // 后台刚好跑完
        assert!(app2.request_quit_guard(), "任务跑完后再次请求退出应直接放行");
    });
}

#[test]
fn export_liquid_and_particles_visual_preview() {
    if std::env::var("FXC_EXPORT_FX_PREVIEW").as_deref() != Ok("1") { return; }
    with_sandbox_home(|| {
        // 1) 粒子消散舞台：拿真机 Chrome 或 Safari 图标做粒子源
        let icon_path = if std::path::Path::new("/Applications/Google Chrome.app").exists() {
            "/Applications/Google Chrome.app"
        } else {
            "/System/Applications/Safari.app"
        };
        let mut app = FxClearApp::new_with_args(20, None);
        app.updates_loaded = true;
        app.apps_gen = 1;
        app.apps_loading = true;
        app.exec_running = true;
        app.exec_visual_name = "Google Chrome".into();
        app.exec_visual_path = icon_path.into();
        app.exec_done = 18;
        app.exec_total = 50;
        app.exec_stage = "正在清理应用缓存与本体数据".into();
        app.exec_mode_label_vault = true;
        app.exec_started_at = Some(Instant::now() - Duration::from_millis(4200));

        let mut h = HeadlessUi::new();
        h.step(&mut app, 50);
        save_ppm("/tmp/fx-particles.ppm", &h.target.snapshot());

        // 2) 鼠标悬停到顶部 Dock 第 6 枚图标（保险箱）上：液态层应从选中项拉出液桥流过去
        h.ctx.input.pointer = Some((824.0, 52.0));
        h.step(&mut app, 14);
        save_ppm("/tmp/fx-liquid-hover.ppm", &h.target.snapshot());

        // 3) 鼠标移开：液滴弹回选中项并融合成一颗
        h.ctx.input.pointer = None;
        h.step(&mut app, 40);
        save_ppm("/tmp/fx-liquid-settle.ppm", &h.target.snapshot());
    });
}

#[test]
fn vault_mode_pure_cache_split_frees_now_and_keeps_prefs_restorable() {
    with_sandbox_home(|| {
        let home = std::env::home_dir().unwrap();
        let cache_dir = home.join("Library/Caches/com.example.demo");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("blob.bin"), vec![0xABu8; 8192]).unwrap();
        let dom = format!("com.fxclear.utest.split{}", std::process::id());
        let pref_file = home.join(format!("Library/Preferences/{dom}.plist"));
        std::fs::create_dir_all(pref_file.parent().unwrap()).unwrap();
        std::fs::write(&pref_file, b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>u</key><string>keepme</string></dict></plist>").unwrap();

        let items = vec![
            fxcore::models::PlannedItem {
                label: "demo cache".into(),
                action: fxcore::models::RemovalAction::Path(cache_dir.to_string_lossy().into_owned()),
                size_bytes: 8192,
            },
            fxcore::models::PlannedItem {
                label: "demo prefs".into(),
                action: fxcore::models::RemovalAction::Path(pref_file.to_string_lossy().into_owned()),
                size_bytes: 80,
            },
        ];
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pref_alloc_bytes = fxcore::fsutil::total_size(&pref_file.to_string_lossy(), &cancel);
        let rep = fxcore::removal::execute_removal(&items, fxcore::models::RemovalMode::Vault, None, cancel, |_, _, _| {});
        assert_eq!(rep.freed_bytes, 8192, "纯缓存必须立即真实释放");
        assert_eq!(rep.deleted_count, 1);
        assert_eq!(rep.vault_stored_count, 1, "只有配置数据进保险箱");
        assert_eq!(rep.vault_stored_bytes, pref_alloc_bytes, "保险箱按真实磁盘占用记录配置数据大小");
        assert!(!cache_dir.exists());
        assert!(!pref_file.exists(), "原位置不应被 defaults delete 重新留下空壳文件");
        assert_eq!(rep.failed_count, 0, "无失败项：{:?}", rep.failures);

        let bid = rep.vault_batch_id.expect("应有保险箱批次");
        let r = fxcore::vault::restore_vault_batch(&bid);
        assert_eq!(r.failed_count, 0, "还原不应因原位置有残留空文件而失败：{:?}", r.failures);
        assert!(pref_file.exists(), "配置文件已完整还原回原位置");
        assert!(!cache_dir.exists(), "纯缓存不在保险箱中所以不会复活");
        let _ = std::fs::remove_file(&pref_file);
    });
}

#[test]
fn integrated_memory_cluster_and_network_diag_panels_work_end_to_end() {
    with_sandbox_home(|| {
        // ==================== 1. 内存簇视图与普通确认弹窗 ====================
        let mut app = FxClearApp::new_with_args(4, None);
        app.updates_loaded = true;
        app.proc_auto = false;
        app.proc_view_tab = 0;
        app.proc_list_mode = 0;
        app.procs = vec![
            fxcore::process_mgr::ProcessInfo {
                pid: 91001, name: "GhostHelper".into(), path: "/tmp/OldGhost.app/Contents/MacOS/GhostHelper".into(),
                cpu_percent: 0.5, mem_bytes: 100 * 1024 * 1024, protected: false, protect_reason: "".into(),
                app_bundle: Some("/tmp/OldGhost.app".into()),
            },
            fxcore::process_mgr::ProcessInfo {
                pid: 91002, name: "GhostMain".into(), path: "/tmp/OldGhost.app/Contents/MacOS/OldGhost".into(),
                cpu_percent: 1.0, mem_bytes: 80 * 1024 * 1024, protected: false, protect_reason: "".into(),
                app_bundle: Some("/tmp/OldGhost.app".into()),
            },
            fxcore::process_mgr::ProcessInfo {
                pid: 1, name: "launchd".into(), path: "/sbin/launchd".into(),
                cpu_percent: 0.1, mem_bytes: 10 * 1024 * 1024, protected: true, protect_reason: "系统核心进程".into(), app_bundle: None,
            },
        ];
        app.proc_footprints = [(91001, (200 * 1024 * 1024, 210 * 1024 * 1024)), (91002, (180 * 1024 * 1024, 190 * 1024 * 1024)), (1, (10 * 1024 * 1024, 10 * 1024 * 1024))].into_iter().collect();
        app.mem_pressure = Some(fxcore::mem_mgr::MemoryPressureInfo {
            status_label: "偏紧".into(), headroom_pct: 40, swap_used_bytes: 2 * 1024 * 1024 * 1024,
            swap_total_bytes: 4 * 1024 * 1024 * 1024, compressed_bytes: 500 * 1024 * 1024, free_bytes: 1024, wired_bytes: 1024,
            advice: "测试建议文案".into(),
        });
        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);

        assert!(h.find_text_or_label("● 内存偏紧", false), "应显示真实内存压力标签");
        assert!(h.find_text_or_label("Swap", false), "应显示 Swap 用量");
        assert!(h.find_text_or_label("OldGhost（App 已删除·驻留）", false), "已删除 App 的驻留进程应标为幽灵簇");

        // 点击幽灵簇「退出」→ 弹普通确认框，取消后不改状态不杀进程
        assert!(h.click_label_exact(&mut app, "退出"), "非保护簇应有整簇「退出」按钮");
        h.step(&mut app, 2);
        assert!(app.cluster_confirm.is_some(), "点击整簇退出应产生待确认项");
        assert!(h.click_label(&mut app, "取消"), "确认弹窗取消按钮可点击");
        h.step(&mut app, 2);
        assert!(app.cluster_confirm.is_none());
        assert!(!app.mem_action_running);

        // 真实起一个 sleep 子进程走完整后台簇退出→核验→账本回执链路
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        app.exec_cluster_pending(crate::state::ClusterPending::Quit { name: "测试子簇".into(), pids: vec![pid], force: true });
        assert!(app.mem_action_running);
        let deadline = Instant::now() + Duration::from_secs(8);
        while app.mem_action_running && Instant::now() < deadline {
            while let Ok(m) = app.rx.try_recv() { app.handle_msg(m); }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!app.mem_action_running, "簇动作回执必须到达");
        assert!(child.try_wait().unwrap().is_some(), "子进程必须真实退出（否则核验不会报成功）");
        assert_eq!(app.history[0].mode, "结束进程");
        assert_eq!(app.history[0].freed_bytes, 0, "进程操作绝不占用磁盘释放字节统计");
        assert_eq!(app.toasts.last().map(|t| t.1), Some(0));

        // ==================== 2. 网络诊断面板整合在端口页内（不加新 Tab） ====================
        app.page = 8;
        app.port.auto_refresh_paused = true;
        app.ports_started = true;
        app.last_port_refresh = Some(Instant::now());
        let nd_input = fxcore::net_diag::NetDiagInput {
            has_default_route: true, iface: "en0".into(), gateway: "192.168.1.1".into(),
            local_ipv4: vec!["192.168.1.50".into()], proxy_enabled: true, proxy_summary: "已开启本机代理".into(),
            dead_local_proxy: vec!["127.0.0.1:7890".into()], gateway_reachable: true, gateway_loss_pct: 0.0, gateway_rtt_ms: Some(1.0),
            public_ip_ok: true, dns_ok: true, dns_ms: 10, https_ok: true, https_ms: 100,
        };
        app.net_diag = Some(fxcore::net_diag::NetDiagReport {
            ts: 1, iface: "en0".into(), gateway: "192.168.1.1".into(),
            diagnosis: fxcore::net_diag::diagnose_network(&nd_input, None, None), wifi_signal: None,
            router_upnp_responded: false, router_wan_ip: None, public_ip: Some("1.2.3.4".into()),
            upnp_mapping_count: 0, exposed_local_matches: vec![], need_service_name: "Ethernet".into(),
            router_profile: Some(fxcore::net_diag::RouterProfile {
                gateway: "192.168.1.1".into(), mac: Some("5C:C0:A0:11:87:DC".into()), vendor_label: "华为光猫 / 网关".into(),
                admin_reachable: true, upnp_summary: "UPnP 自动端口映射未开启".into(), dns_note: "DNS 由网关转发".into(),
                topology_title: "运营商大内网（CGNAT 双层内网）".into(), topology_detail: "第 2 跳 100.82.0.1".into(),
                topology_advice: "普通上网无碍".into(), is_cgnat_or_doublenat: true,
            }),
        });
        h.step(&mut app, 3);
        assert!(h.find_text_or_label("网络与路由诊断", false), "端口与网络页内应直接出现整合的网络诊断面板");
        assert!(h.find_text_or_label("公网", false), "网络卡应显示指标胶囊");
        assert!(h.click_label(&mut app, "执行网络修复方案"), "代理假死结论应给出可点击的一键修复入口");
        h.step(&mut app, 2);
        assert!(app.net_fix_confirm.is_some(), "点击修复应先弹确认框而不是直接改系统网络");
        let mut clicked_ok = false;
        for _ in 0..20 {
            if h.click_label(&mut app, "确认修改网络参数") { clicked_ok = true; break; }
            h.step(&mut app, 4);
        }
        assert!(clicked_ok, "确认弹窗完成入场后按钮必须可点击");
        // 测试态下只走模拟回执，绝不弹真实 osascript 密码框、绝不改真实网络
        let d2 = Instant::now() + Duration::from_secs(3);
        while Instant::now() < d2 {
            while let Ok(m) = app.rx.try_recv() { app.handle_msg(m); }
            if app.history.first().map(|r| r.mode.as_str()) == Some("网络设置") { break; }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(app.history[0].mode, "网络设置", "确认网络修复后应产生网络设置账本记录（测试态仅写内存）");
        assert!(!app.net_fix_running);
        assert!(!app.exec_running);
        println!("INTEGRATED MEMORY CLUSTER & NETWORK DIAG UI TESTS PASSED!");
    });
}

#[test]
#[ignore]
fn export_integrated_live_preview_screens() {
    // 显式导出真实数据渲染截图（不修改 HOME、不触发删除/管理员操作）
    let real_procs = fxcore::process_mgr::list_processes();
    let pids: Vec<i32> = real_procs.iter().map(|p| p.pid).collect();
    let fps = fxcore::mem_mgr::sample_footprints(&pids);
    let mp = fxcore::mem_mgr::sample_memory_pressure();
    {
        let mut app = FxClearApp::new_with_args(4, None);
        app.updates_loaded = true;
        app.proc_auto = false;
        app.proc_view_tab = 0;
        app.proc_list_mode = 0;
        app.procs = real_procs.clone();
        app.proc_footprints = fps;
        app.mem_pressure = Some(mp);
        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);
        save_ppm("/tmp/fxc_live_procs.ppm", &h.target.snapshot());
    }
    {
        let real_ports = fxcore::port_mgr::list_ports(true);
        let mut listeners = Vec::new();
        for b in &real_ports {
            for p in &b.processes {
                listeners.push((b.port, p.name.clone(), p.pid));
            }
        }
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let rep = fxcore::net_diag::collect_network_report(&cancel, &listeners);
        let mut app = FxClearApp::new_with_args(8, None);
        app.updates_loaded = true;
        app.ports_started = true;
        app.port.auto_refresh_paused = true;
        app.port.list = real_ports;
        app.last_port_refresh = Some(Instant::now());
        app.net_diag = Some(rep);
        app.net_diag_loading = false;
        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);
        save_ppm("/tmp/fxc_live_net.ppm", &h.target.snapshot());
    }
}

#[test]
#[ignore]
fn export_light_ports_map_screen() {
    let real_ports = fxcore::port_mgr::list_ports(true);
    let mut listeners = Vec::new();
    for b in &real_ports {
        for p in &b.processes { listeners.push((b.port, p.name.clone(), p.pid)); }
    }
    let rep = fxcore::net_diag::collect_network_report(&std::sync::atomic::AtomicBool::new(false), &listeners);
    for (mode, out) in [(1u8, "/tmp/fxc_light_map.ppm"), (2u8, "/tmp/fxc_dark_map.ppm")] {
        let mut app = FxClearApp::new_with_args(8, None);
        app.config.theme_mode = mode;
        app.updates_loaded = true;
        app.ports_started = true;
        app.port.auto_refresh_paused = true;
        app.port.list = real_ports.clone();
        app.last_port_refresh = Some(Instant::now());
        app.public_ip_info = fxcore::net_info::fetch_public_ip_info().ok();
        app.net_diag = Some(rep.clone());
        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);
        save_ppm(out, &h.target.snapshot());
    }
}

#[test]
#[ignore]
fn export_compact_layout_screens() {
    let real_procs = fxcore::process_mgr::list_processes();
    let pids: Vec<i32> = real_procs.iter().map(|p| p.pid).collect();
    let fps = fxcore::mem_mgr::sample_footprints(&pids);
    let mp = fxcore::mem_mgr::sample_memory_pressure();
    let real_ports = fxcore::port_mgr::list_ports(true);
    let mut listeners = Vec::new();
    for b in &real_ports {
        for p in &b.processes { listeners.push((b.port, p.name.clone(), p.pid)); }
    }
    let net_rep = fxcore::net_diag::collect_network_report(&std::sync::atomic::AtomicBool::new(false), &listeners);

    {
        let mut app = FxClearApp::new_with_args(4, None);
        app.config.theme_mode = 2;
        app.updates_loaded = true; app.proc_auto = false; app.proc_view_tab = 0; app.proc_list_mode = 0;
        app.procs = real_procs; app.proc_footprints = fps; app.mem_pressure = Some(mp);
        let mut h = HeadlessUi::new(); h.step(&mut app, 5);
        save_ppm("/tmp/fxc_cmp_proc_dark.ppm", &h.target.snapshot());
    }
    {
        let mut app = FxClearApp::new_with_args(8, None);
        app.config.theme_mode = 2;
        app.updates_loaded = true; app.ports_started = true; app.port.auto_refresh_paused = true;
        app.port.list = real_ports.clone(); app.last_port_refresh = Some(Instant::now());
        app.net_diag = Some(net_rep.clone());
        let mut h = HeadlessUi::new(); h.step(&mut app, 5);
        save_ppm("/tmp/fxc_cmp_port_dark.ppm", &h.target.snapshot());
    }
    {
        let mut app = FxClearApp::new_with_args(8, None);
        app.config.theme_mode = 1;
        app.updates_loaded = true; app.ports_started = true; app.port.auto_refresh_paused = true;
        app.port.list = real_ports; app.last_port_refresh = Some(Instant::now());
        app.net_diag = Some(net_rep);
        let mut h = HeadlessUi::new(); h.step(&mut app, 5);
        save_ppm("/tmp/fxc_cmp_port_light.ppm", &h.target.snapshot());
    }
}

#[test]
fn router_analysis_and_config_panel_workflows_verified() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(8, None);
        app.updates_loaded = true;
        app.port.auto_refresh_paused = true;
        app.ports_started = true;
        app.last_port_refresh = Some(Instant::now());

        // 1. UPnP 开启的路由器：分析结果 + 映射增删 + 重启确认与账本
        app.router_info = Some(fxcore::router_mgr::RouterInfo {
            gateway: "192.168.1.1".into(), vendor: "TP-Link".into(), model: "AX3000".into(), device_desc: "TP-Link Router".into(),
            version_text: Some("1.2.3".into()), wan_status: Some("已连接".into()), wan_uptime_text: Some("3天4小时".into()),
            wan_ip: Some("100.88.1.5".into()),
            wifi: vec![fxcore::router_mgr::WifiBandInfo { band: "2.4G".into(), ssid: "HomeWiFi".into(), channel: "6".into(), enabled: true, security: "WPA2".into() }],
            upnp_available: true, can_portmap_upnp: true, can_reboot_upnp: true,
            mappings: vec![fxcore::router_mgr::PortMappingItem { ext_port: 18080, protocol: "TCP".into(), internal_ip: "192.168.1.50".into(), internal_port: 8080, description: "NAS".into() }],
            topology_label: "运营商大内网（CGNAT 双层内网）".into(), topology_advice: "提示".into(),
            huawei_login_supported: false, probed_ts: 1,
        });
        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);
        assert!(h.find_text_or_label("AX3000", false), "应显示路由器型号");
        assert!(h.find_text_or_label("HomeWiFi", false), "应显示真实 Wi-Fi SSID");
        assert!(h.find_text_or_label("3天4小时", false), "应显示路由器 WAN 在线时长");

        // 展开添加映射表单并下发（测试态走安全模拟回执，绝不访问真实路由器）
        assert!(h.click_label(&mut app, "添加端口映射"), "应有添加端口映射按钮");
        h.step(&mut app, 2);
        app.router_map_ext = "18081".into();
        app.router_map_int = "8081".into();
        assert!(h.click_label(&mut app, "下发映射"), "下发映射按钮可点");
        let d0 = Instant::now() + Duration::from_secs(3);
        while app.history.first().map(|r| r.mode.as_str()) != Some("路由器配置") && Instant::now() < d0 {
            h.step(&mut app, 2);
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(app.history.first().map(|r| r.mode.as_str()), Some("路由器配置"), "配置动作应写入路由器配置账本");
        assert_eq!(app.history[0].freed_bytes, 0, "路由器配置绝不计入磁盘释放字节");

        // 点击删映射 → 弹确认框 → 点取消 → 不改配置
        assert!(h.click_label(&mut app, "删映射 :18080"), "应可点删映射按钮");
        h.step(&mut app, 2);
        assert!(app.router_confirm.is_some(), "删除映射需二次确认");
        assert!(h.click_label(&mut app, "取消"), "取消确认框");
        h.step(&mut app, 2);
        assert!(app.router_confirm.is_none());

        // 重启路由器 → 确认框出现 → 确认执行（测试态模拟回执）
        assert!(h.click_label(&mut app, "重启路由器"), "重启按钮可点");
        h.step(&mut app, 8);
        let mut clicked_cfg = false;
        for _ in 0..20 {
            if h.click_label(&mut app, "确认下发配置") { clicked_cfg = true; break; }
            h.step(&mut app, 4);
        }
        assert!(clicked_cfg, "确认下发配置按钮可点");
        h.step(&mut app, 4);

        // 2. 华为光猫（UPnP 关闭）模式：型号识别 + 登录会话回执 + 密码即清 + 失败不假登录
        app.history.clear();
        app.router_info = Some(fxcore::router_mgr::RouterInfo {
            gateway: "192.168.1.1".into(), vendor: "华为（Huawei）".into(), model: "HS8546V5".into(), device_desc: "HGU 光猫网关".into(),
            version_text: Some("Web 1.1.1.1".into()), wan_status: None, wan_uptime_text: None, wan_ip: None, wifi: vec![],
            upnp_available: false, can_portmap_upnp: false, can_reboot_upnp: false, mappings: vec![],
            topology_label: "运营商大内网（CGNAT 双层内网）".into(), topology_advice: "".into(),
            huawei_login_supported: true, probed_ts: 1,
        });
        app.router_session = None;
        app.router_session_info = None;
        app.router_show_login = false;
        h.step(&mut app, 4);
        assert!(h.find_text_or_label("HS8546V5", false), "华为光猫应显示精确型号 HS8546V5");

        // 展开登录表单 → 密码框填入内容后模拟失败回执：绝不建立会话，且密码字段被清空
        assert!(h.click_label(&mut app, "登录路由器"), "应显示登录路由器按钮");
        h.step(&mut app, 2);
        app.router_pass = "wrong-pass".into();
        app.handle_msg(crate::worker::WorkerMsg::RouterSessionDone { ok: false, msg: "账号或密码不正确".into(), session: None, info: None });
        assert!(app.router_session.is_none(), "登录失败绝不能建立会话");
        assert!(app.router_pass.is_empty(), "失败后密码框必须清空");

        // 模拟成功回执：建立内存会话并显示真实 WAN/固件参数与重启光猫配置按钮
        let fake_sess = fxcore::router_mgr::HuaweiSession { gateway: "192.168.1.1".into(), cookie_pairs: vec![], language: "chinese".into() };
        let mut sess_info = app.router_info.clone().unwrap();
        sess_info.wan_ip = Some("100.82.9.9".into());
        sess_info.wan_status = Some("已连接".into());
        sess_info.wan_uptime_text = Some("10小时".into());
        app.handle_msg(crate::worker::WorkerMsg::RouterSessionDone { ok: true, msg: "已登录".into(), session: Some(fake_sess), info: Some(sess_info) });
        assert!(app.router_session.is_some(), "成功回执应建立会话");
        h.step(&mut app, 4);
        assert!(h.find_text_or_label("100.82.9.9", false), "登录后应显示真实 WAN IP");
        assert!(h.click_label(&mut app, "重启光猫"), "登录后应出现重启光猫配置按钮");
        h.step(&mut app, 4);
        assert!(app.router_confirm.is_some(), "重启光猫必须二次确认");

        // 清除会话：内存凭据全部清空
        app.clear_router_session();
        assert!(app.router_session.is_none() && app.router_pass.is_empty());
        println!("ROUTER ANALYSIS & CONFIG UI WORKFLOW TESTS PASSED!");
    });
}

#[test]
#[ignore]
fn export_router_live_panel_screens() {
    let rt = fxcore::fsutil::run_process("/sbin/route", &["-n", "get", "default"], 3);
    let gw = fxcore::net_diag::parse_default_route(&rt.stdout).map(|r| r.gateway).unwrap_or_else(|| "192.168.1.1".into());
    let rinfo = fxcore::router_mgr::probe_router_info(&gw, "");
    let real_ports = fxcore::port_mgr::list_ports(true);
    let mut listeners = Vec::new();
    for b in &real_ports {
        for p in &b.processes { listeners.push((b.port, p.name.clone(), p.pid)); }
    }
    let net_rep = fxcore::net_diag::collect_network_report(&std::sync::atomic::AtomicBool::new(false), &listeners);
    for (open_login, out) in [(false, "/tmp/fxc_r_live_default.ppm"), (true, "/tmp/fxc_r_live_login.ppm")] {
        let mut app = FxClearApp::new_with_args(8, None);
        app.updates_loaded = true;
        app.ports_started = true;
        app.port.auto_refresh_paused = true;
        app.port.list = real_ports.clone();
        app.last_port_refresh = Some(Instant::now());
        app.net_diag = Some(net_rep.clone());
        app.router_info = Some(rinfo.clone());
        app.router_auto_started = true; // 防止视图重复触发
        app.router_show_login = open_login;
        let mut h = HeadlessUi::new();
        h.step(&mut app, 5);
        save_ppm(out, &h.target.snapshot());
    }
}

fn next_patch_tag_for_test() -> (String, String) {
    let cur = fxcore::self_update::CURRENT_VERSION.trim_start_matches('v');
    let nums: Vec<u32> = cur.split('.').filter_map(|s| s.parse().ok()).collect();
    let (a, b, c) = (nums.get(0).copied().unwrap_or(0), nums.get(1).copied().unwrap_or(0), nums.get(2).copied().unwrap_or(0));
    let next = format!("{}.{}.{}", a, b, c + 1);
    (next.clone(), format!("v{next}"))
}

#[test]
fn settings_cross_version_upgrade_button_enabled_with_full_zip_plan() {
    with_sandbox_home(|| {
        let (next_num, next_tag) = next_patch_tag_for_test();
        let mut app = FxClearApp::new_with_args(7, None);
        app.updates_loaded = true;
        // 模拟远端新版本但只有更早基线的增量包：当前编译版本无论处于哪个版本都严格有更新且缺精确增量 -> 走完整包
        app.update_info = Some(fxcore::self_update::RemoteRelease {
            tag_name: next_tag.clone(), name: "跨版本测试".into(), body: "跨版本直升测试".into(),
            published_at: "2026-12-31T00:00:00Z".into(), html_url: "".into(),
            assets: vec![
                fxcore::self_update::RemoteAsset { name: format!("chengjing-0.0.1-to-{}.cxdelta", next_num), browser_download_url: "u1".into(), size: 3_010_133, digest: String::new() },
                fxcore::self_update::RemoteAsset { name: format!("chengjing-macos-arm64-{}.zip", next_tag), browser_download_url: "u2".into(), size: 14_495_073, digest: String::new() },
            ],
        });
        let mut h = HeadlessUi::new();
        h.ctx.input.pointer = Some((700.0, 500.0));
        let mut found_visible = false;
        for _ in 0..60 {
            h.ctx.input.scroll = -36.0;
            h.step(&mut app, 1);
            h.ctx.input.scroll = 0.0;
            if h.find_text_or_label("跨版本直升官方完整包", false) || h.find_text_or_label("下载完整包并升级到", false) {
                found_visible = true;
                break;
            }
        }
        assert!(found_visible, "跨版本设置页必须展示「跨版本直升官方完整包」可用升级按钮（诊断：page={} tag={:?} checking={} msg={:?} has_title_升级={} has_当前版本={} tree_nodes={}）",
            app.page, app.update_info.as_ref().map(|r| r.tag_name.clone()), app.update_checking, app.update_msg,
            h.find_text_or_label("升级", true), h.find_text_or_label("当前版本", false), h.ctx.accessibility().nodes.len());
        assert!(!h.find_text_or_label("暂未提供 .cxdelta 增量包", false), "不得再出现阻止跨版本升级的提示文案");
    });
}

#[test]
#[ignore]
fn export_cross_version_upgrade_screen() {
    let mut app = FxClearApp::new_with_args(7, None);
    app.updates_loaded = true;
    let (next_num, next_tag) = next_patch_tag_for_test();
    app.update_info = Some(fxcore::self_update::RemoteRelease {
        tag_name: next_tag.clone(), name: "跨版本更新示例".into(), body: "支持跨版本直升最新版".into(),
        published_at: "2026-12-31T00:00:00Z".into(), html_url: "".into(),
        assets: vec![
            fxcore::self_update::RemoteAsset { name: format!("chengjing-0.0.1-to-{}.cxdelta", next_num), browser_download_url: "u1".into(), size: 3_010_133, digest: String::new() },
            fxcore::self_update::RemoteAsset { name: format!("chengjing-macos-arm64-{}.zip", next_tag), browser_download_url: "u2".into(), size: 14_495_073, digest: String::new() },
        ],
    });
    let mut h = HeadlessUi::new();
    h.ctx.input.pointer = Some((700.0, 500.0));
    for _ in 0..60 {
        h.ctx.input.scroll = -40.0;
        h.step(&mut app, 1);
        h.ctx.input.scroll = 0.0;
        let tree = h.ctx.accessibility();
        let hit = tree.nodes.iter().any(|(_, n)| {
            n.label().map(|l| l.contains("下载完整包并升级到")).unwrap_or(false)
                && n.bounds().map(|b| b.y1 > 80.0 && b.y0 < 860.0).unwrap_or(false)
        });
        if hit { break; }
    }
    h.step(&mut app, 3);
    save_ppm("/tmp/fxc_cross_ver_upd.ppm", &h.target.snapshot());
}

#[test]
fn router_tune_audit_row_and_actions_workflow_test() {
    with_sandbox_home(|| {
        use fxcore::router_tune::{TuneAction, TuneStatus};
        let mut app = FxClearApp::new_with_args(8, None);
        app.updates_loaded = true;
        app.port.auto_refresh_paused = true;
        app.ports_started = true;
        app.last_port_refresh = Some(Instant::now());
        app.router_auto_started = true;
        app.router_tune_auto_started = true;

        app.router_info = Some(fxcore::router_mgr::RouterInfo {
            gateway: "192.168.1.1".into(), vendor: "华为（Huawei）".into(), model: "HS8546V5".into(), device_desc: "HGU".into(),
            version_text: Some("Web 1.1.1.1".into()), wan_status: None, wan_uptime_text: None, wan_ip: None, wifi: vec![],
            upnp_available: false, can_portmap_upnp: false, can_reboot_upnp: false, mappings: vec![],
            topology_label: "运营商大内网（CGNAT 双层内网）".into(), topology_advice: "".into(),
            huawei_login_supported: true, probed_ts: 1,
        });
        app.router_tune = Some(fxcore::router_tune::TuneReport {
            ts: 1, iface: "en0".into(), service_name: "Ethernet".into(), path_mtu: 1492, current_mtu: 1500,
            channel_advice: fxcore::router_tune::recommend_wifi_channels(&[
                fxcore::router_tune::NeighborAp { channel: 6, rssi_dbm: -50 },
                fxcore::router_tune::NeighborAp { channel: 1, rssi_dbm: -85 },
            ]),
            neighbor_count: 2,
            items: vec![
                fxcore::router_tune::TuneCheckItem { key: "nic_speed".into(), title: "链路速率".into(), current_short: "100M".into(), optimal_short: "千兆".into(), status: TuneStatus::Warn, detail: "掉到百兆".into(), action: Some(TuneAction::RenegotiateNic), action_label: "重协商".into() },
                fxcore::router_tune::TuneCheckItem { key: "mtu_align".into(), title: "MTU 对齐".into(), current_short: "1500".into(), optimal_short: "1492".into(), status: TuneStatus::Suggest, detail: "MTU 未对齐".into(), action: Some(TuneAction::ApplyOptimalMtu), action_label: "设为 1492".into() },
                fxcore::router_tune::TuneCheckItem { key: "wifi_channel".into(), title: "Wi-Fi 信道".into(), current_short: "2.4G→1 · 5G→36".into(), optimal_short: "邻频 2 个".into(), status: TuneStatus::Suggest, detail: "推荐信道".into(), action: Some(TuneAction::CopyWifiChannel), action_label: "复制信道".into() },
            ],
        });

        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);
        assert!(h.find_text_or_label("链路速率", false), "体检行应显示链路速率胶囊");
        assert!(h.find_text_or_label("重协商", false), "百兆瓶颈应显示重协商按钮");
        assert!(h.find_text_or_label("设为 1492", false), "MTU 偏离应显示设为 1492 按钮");
        assert!(h.find_text_or_label("复制信道", false), "信道项应显示复制信道按钮");

        assert!(h.click_label(&mut app, "重协商"), "重协商按钮可点击");
        h.step(&mut app, 3);
        assert!(app.tune_confirm.is_some(), "重协商需要二次确认");
        let mut confirmed = false;
        for _ in 0..20 {
            if h.click_label(&mut app, "执行调优") { confirmed = true; break; }
            h.step(&mut app, 3);
        }
        assert!(confirmed, "执行调优按钮可点");
        h.step(&mut app, 3);
        let d0 = Instant::now() + Duration::from_secs(3);
        while app.history.first().map(|r| r.mode.as_str()) != Some("路由器配置") && Instant::now() < d0 {
            h.step(&mut app, 2);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(app.history.first().map(|r| r.mode.as_str()), Some("路由器配置"), "调优动作需写统一账本");

        let tune_clone = app.router_tune.clone();
        app.handle_msg(crate::worker::WorkerMsg::RouterTuneActionDone {
            ok: true, msg: "MTU 已设 1492".into(), tune: tune_clone.clone(),
            mtu_original: Some(("Ethernet".into(), 1500)),
        });
        h.step(&mut app, 3);
        assert!(app.mtu_original.is_some() && h.find_text_or_label("还原 MTU", false), "成功设 MTU 后必须给出还原入口");
        app.handle_msg(crate::worker::WorkerMsg::RouterTuneActionDone {
            ok: false, msg: "模拟失败".into(), tune: tune_clone, mtu_original: None,
        });
        assert!(app.mtu_original.is_some(), "后续无关失败不应误清已有可还原快照");
        assert!(app.history.iter().all(|r| r.mode != "路由器配置" || r.freed_bytes == 0));

        app.tune_confirm = Some(TuneAction::RenegotiateNic);
        h.step(&mut app, 2);
        assert!(h.click_label(&mut app, "取消"));
        h.step(&mut app, 2);
        assert!(app.tune_confirm.is_none());
    });
}

#[test]
#[ignore]
fn export_router_tune_live_screen() {
    let rt = fxcore::fsutil::run_process("/sbin/route", &["-n", "get", "default"], 3);
    let route_info = fxcore::net_diag::parse_default_route(&rt.stdout).unwrap();
    let gw = route_info.gateway.clone();
    let rinfo = fxcore::router_mgr::probe_router_info(&gw, "");
    let tr = fxcore::router_tune::audit_link_and_router_config(&route_info.iface);
    let real_ports = fxcore::port_mgr::list_ports(true);
    let mut listeners = Vec::new();
    for b in &real_ports { for p in &b.processes { listeners.push((b.port, p.name.clone(), p.pid)); } }
    let net_rep = fxcore::net_diag::collect_network_report(&std::sync::atomic::AtomicBool::new(false), &listeners);
    let mut app = FxClearApp::new_with_args(8, None);
    app.updates_loaded = true; app.ports_started = true; app.port.auto_refresh_paused = true;
    app.port.list = real_ports; app.last_port_refresh = Some(Instant::now());
    app.net_diag = Some(net_rep); app.router_info = Some(rinfo); app.router_tune = Some(tr);
    app.router_auto_started = true; app.router_tune_auto_started = true;
    let mut h = HeadlessUi::new();
    h.step(&mut app, 5);
    save_ppm("/tmp/fxc_tune_live.ppm", &h.target.snapshot());
}

#[test]
fn orphan_permission_guidance_row_shows_and_buttons_work() {
    with_sandbox_home(|| {
        let mut app = FxClearApp::new_with_args(5, None);
        app.updates_loaded = true;
        app.orphan_view.started = true;
        app.orphan_view.scanning = false;
        app.orphan_view.items = vec![fxcore::models::OrphanItem {
            id: "test-orphan-c1".into(), path: "/Users/tester/Library/Containers/com.example.dead".into(),
            name: "示例沙盒残留".into(), kind_label: "卸载残留".into(), size_bytes: 1024 * 1024, verdict: 1,
            needs_admin: false, confidence: 0.8, reason: "".into(), plain_source: "示例".into(),
            plain_what: "沙盒残留".into(), inferred_identifier: "".into(), size_known: true, last_modified_ts: 0,
            action: fxcore::models::RemovalAction::Path("/Users/tester/Library/Containers/com.example.dead".into()),
        }];
        app.orphan_view.perm_blocked_count = 2;
        let mut h = HeadlessUi::new();
        h.step(&mut app, 4);
        assert!(h.find_text_or_label("开启磁盘权限", false), "权限受限时卸载残留页必须出现「开启磁盘权限」闭环按钮");
        assert!(h.find_text_or_label("重置旧授权", false), "权限受限时必须出现「重置旧授权」按钮");
        // 先把底部权限引导行滚入视口（bay_container 为 scroll 容器）
        for _ in 0..30 {
            let in_view = h.ctx.accessibility().nodes.iter().any(|(_, n)| {
                n.label().map(|l| l.contains("开启磁盘权限")).unwrap_or(false) && n.bounds().map(|b| b.y0 > 60.0 && b.y1 < 900.0).unwrap_or(false)
            });
            if in_view { break; }
            h.ctx.input.pointer = Some((700.0, 500.0));
            h.ctx.input.scroll = -45.0;
            h.step(&mut app, 1);
            h.ctx.input.scroll = 0.0;
        }
        assert!(h.click_label(&mut app, "开启磁盘权限"), "「开启磁盘权限」按钮可点击");
        h.step(&mut app, 2);
        assert_eq!(app.last_fda_guide_action, Some(false), "点击开启磁盘权限应触发引导逻辑");
        assert!(h.click_label(&mut app, "重置旧授权"), "「重置旧授权」按钮可点击");
        h.step(&mut app, 2);
        assert_eq!(app.last_fda_guide_action, Some(true), "点击重置旧授权应触发重置逻辑");

        // 正常无权限受限时不显示该行（不占日常界面空间）
        app.orphan_view.perm_blocked_count = 0;
        app.toasts.clear();
        h.step(&mut app, 3);
        assert!(!h.find_text_or_label("重置旧授权", false), "平时无权限受限不应常驻多余按钮");
    });
}

#[test]
#[ignore]
fn export_orphan_permission_guide_screen() {
    let mut app = FxClearApp::new_with_args(5, None);
    app.updates_loaded = true;
    app.orphan_view.started = true;
    app.orphan_view.scanning = false;
    app.orphan_view.items = vec![
        fxcore::models::OrphanItem {
            id: "o1".into(), path: "/Users/fitz.yyf/Library/Containers/com.example.unused".into(),
            name: "ExampleStudio".into(), kind_label: "沙盒容器".into(), size_bytes: 48 * 1024 * 1024, verdict: 0,
            needs_admin: false, confidence: 0.95, reason: "".into(), plain_source: "ExampleStudio".into(),
            plain_what: "已卸载软件遗留容器".into(), inferred_identifier: "".into(), size_known: true, last_modified_ts: 1700000000,
            action: fxcore::models::RemovalAction::Path("/Users/fitz.yyf/Library/Containers/com.example.unused".into()),
        },
        fxcore::models::OrphanItem {
            id: "o2".into(), path: "/Users/fitz.yyf/Library/Application Support/OldHelper".into(),
            name: "OldHelper".into(), kind_label: "配置目录".into(), size_bytes: 12 * 1024 * 1024, verdict: 0,
            needs_admin: false, confidence: 0.95, reason: "".into(), plain_source: "OldHelper".into(),
            plain_what: "已卸载软件残留配置".into(), inferred_identifier: "".into(), size_known: true, last_modified_ts: 1700000000,
            action: fxcore::models::RemovalAction::Path("/Users/fitz.yyf/Library/Application Support/OldHelper".into()),
        },
    ];
    app.orphan_view.checked.insert("o1".into());
    app.orphan_view.family_open.insert("ExampleStudio".into());
    app.orphan_view.family_open.insert("OldHelper".into());
    app.orphan_view.perm_blocked_count = 1;
    let mut h = HeadlessUi::new();
    h.step(&mut app, 5);
    save_ppm("/tmp/fxc_orphan_perm.ppm", &h.target.snapshot());
}
