# AGENTS.md — fxClear（澄净）仓库协作与发版约定

本文件写给在本仓库工作的 AI 助手（包括 Alma 与后续任何接手的 Agent）。

## 项目定位
- 中文名 **澄净**，英文名 **fxClear**：基于 **Rust 2024 + CPUI 0.4** 的 macOS 深度卸载与系统清理工具（无 Swift）。
- 工作区成员：`crates/fxcore`（核心逻辑）、`crates/fxapp`（CPUI 桌面端）、`crates/fxcli`（命令行工具 `fxclear`）。
- 本地构建 App 一律走 `./Scripts/build-app.sh`（不带 `--install` 只输出到 `dist/澄净.app`，绝不误装）。

## 发版铁律（最高优先级）
1. **用户只会对 Alma 说「发包 / 发版 / 升级发个版本」——`Scripts/release.sh` 是 Alma 自己使用的工具，绝不要求用户去手动运行脚本。**
2. 收到发包指令时，**必须调用 `./Scripts/release.sh` 完成发版**，严禁手工零散拼 `cargo` / `git` / `gh` / `delta-pack` 命令代替它。若发版流程有变化或脚本不够好用，**先修改 `Scripts/release.sh` 再运行**。
3. 正式跑之前视改动风险先执行一次 `./Scripts/release.sh <ver> --dry-run`（脚本会自动恢复 `Cargo.toml` 与 `Cargo.lock`），确认全量测试、增量打包与老客户端打补丁字节一致性演练全通过后再正式执行。
4. 版本号建议先运行脚本时由 `--bump-patch` / `--bump-minor` 自动推导（基线默认取线上最新 Release），或确认远端最新 Release 后递增；切勿重复发布已存在的 tag。
5. 发版完成后**必须核对以下全部在远端**：
   - GitHub Release `vX.Y.Z` 非草稿、非预发布、为 Latest，且三个附件（`chengjing-macos-arm64-vX.Y.Z.zip`、`fxclear-cli-macos-arm64-vX.Y.Z.zip`、`chengjing-<旧>-to-<新>.cxdelta`）全部 `state=uploaded`；
   - 远端 `main` 包含本次全部代码提交**以及 `Scripts/release.sh` 自身的最新改动**，不存在未提交的源码或脚本改动（`git status --short` 干净）。

## 工程与测试纪律
- 测试必须默认多线程并发跑通（`cargo test --workspace`），不用 `--test-threads=1` 掩盖并发问题；零警告。
- 任何测试里修改 `HOME` 必须加跨进程文件锁并恢复；测试禁止触发真实 `brew outdated` 联网（预置 `updates_loaded = true`），禁止在空沙盒 `HOME` 里跑真实 `load_curated_packages()`（Homebrew 会全量重下 API 元数据卡死）。
- UI 无头测试点击优先使用 `accessibility_action`（已有封装 `click_label` 与精确匹配的 `click_label_exact`）；涉及端口假数据的测试须设置 `port_auto_refresh_paused = true` 防止后台真实 lsof 覆盖假数据。
- 子进程调用必须放进独立进程组（`process_group(0)`），超时或取消时对整个进程组 `SIGKILL` 杀净（防 Homebrew 下的 Ruby/curl 孤儿进程滚雪球）。

## 产品形态（场景管家模型，已定稿）
- **澄净是「Mac 的温柔小帮手」（安全清理管家），不是极客效率启动器**。导航与首页遵循 **场景管家首页 + 精简场景菜单**：
  - **无左侧菜单栏（用户明确要求去掉左侧菜单，功能全部保留）+ 顶部图标主导航**：不要加回左侧竖向菜单栏。改为 **顶部正中的「悬浮磨砂玻璃 Dock 岛 + 7 枚手绘渐变宝石图标砖」**（`draw_top_scene_bar` / `draw_dock_tile`：无整顶栏边框与分割线；用 `ui.canvas(54, 56).focusable().keys([Enter, Space]).aria_role(Role::Button).aria_label("管家首页").paint(...)` 纯自绘 135° 对角渐变 Squircle 圆角砖 + 白色矢量图标，下方无任何文字；选中项仅在底部亮一颗琥珀小圆点指示灯，hover 弹簧放大上浮。无障碍 label 为「管家首页」等中文全名，鼠标点击、键盘、读屏与自动化测试 `click_label_exact` 全部原生支持）。禁止使用框架默认小按钮堆一排当导航+ **管家首页全屏场景磁贴矩阵**（`draw_function_tiles`），7 个入口对应 `管家首页`(20) / `清理空间`(19) / `应用管理`(0) / `运行加速`(4) / `隐私权限`(12) / `保险箱`(6) / `偏好设置`(7)；不要退回左侧竖菜单、15+ 项工具平铺菜单或纯图标轨 / ⌘K 面板主入口。
  - 子模块（保留原 page 编号）通过场景顶部的分段胶囊横跳（`draw_scene_sub_tabs`），代码内跳页 `app.page = X` 由 `scene_of_page` 自动归入所属场景高亮。
  - `管家首页`（`views/home.rs`）是默认主页：负责原地体检大圆环动画、主动守护状态、大白话建议卡和「一键清理推荐（强制 Vault 保险箱模式）」。
- **顶部 Dock 液态融合（`draw_liquid_stack_base` + `goo_bridge_path`）**：Dock 岛用 `ui.stack()` 叠放——底层 454×76 自绘画布（胶囊玻璃底座 + 液态层），上层 7 枚图标砖。液态层：选中图标下方常驻锚点液滴与液柱，鼠标悬停时主液滴以弹簧阻尼（k=320/c=22）流向目标图标，速度越快拉伸越长（体积守恒 sqrt 缩放），两者之间按 18px 间距拉出一串**粘稠液珠链**（中间细两端粗 + 正弦摆动），目标图标下升起液柱触手；相邻液滴用 `goo_bridge_path`（外切线 + 中点二次贝塞尔凹颈液桥，距离过远自动断裂）融合。悬停状态经静态 `liquid_hover_slot()` 跨帧共享。
- **卸载清理「粒子消散」舞台（`draw_disintegration_canvas` / `build_icon_particles`）**：执行横幅左侧 178×124 画布，用 `Bitmap::rgba()` 把被卸载 App 的真实图标采样成 24×24 像素微粒（保留原色，透明像素丢弃，静态缓存），未消散部分严丝合缝拼成原图标；消散波前由真实进度驱动（左下先散），每颗粒子向右上飘散并带 4 段流光拖尾、柔光晕和初段暖金高光，波前处画金色扫描光带，另有 26 颗环境金色微火星。`state.rs` 用 `exec_visual_name` / `exec_visual_path` 记录本次执行目标（`execute_pending` 时从 `plan.target` 或首个 `.app` 路径取）。
- **进行中退出守卫**：`impl App::close_requested` 统一拦截红叉、⌘Q、菜单与 Dock 退出；若 `app.active_task_summary()` 非空（`exec_running` 清理/卸载、`upgrading` 升级、`brew.action_running` 市场安装卸载），调用 `request_quit_guard()` 返回 `false` 并置 `quit_confirm_open=true`，在主根列末尾（紧邻 `draw_confirm_dialog`）用 `ui.dialog("fxclear_quit_task_guard")` 弹确认窗（用 `.text` 显式 `line_height`，不要用 `alert_dialog.description` 传多行，易重叠）。「继续任务」仅关窗不动任务；「仍然退出」置 `force_quit_approved=true` 并 `ui.quit()` 真正退出。测试里调用 trait 方法用 `cpui::App::close_requested(&mut app, cpui::Window::MAIN)`。
- **应用管理按「软件生命周期」设计，三个子模块均为非传统形态（用户明确否掉老列表/老卡片管理）**：
  - 顶部不再是紧贴 Tab 轨道，而是 **三张横向生命周期阶段场景卡**（`draw_app_stage_card`：渐变图标砖 + label 精确为 `应用卸载`/`应用更新`/`软件市场` 的按钮 + 12px 实时数据副标）。
  - **应用卸载（`views/apps.rs`）**：默认总览是 **2×2「使用频率 × 占用空间」四象限矩阵**（`draw_quadrant_matrix`）：横轴使用频率（最后打开时间是否在近 14 天内）、纵轴体积（256 MB 分界线），左上「大件吃灰」珊瑚色、右上「高频大户」琥珀色、左下「冷宫小件」灰蓝、右下「常用轻骑兵」薄荷绿。每格 2×3 胶囊（前 5 个软件 + 第 6 格「+N 款」聚焦入口），点击象限卡切换下方「明细」列表；明细展示「多久没打开」与按象限定制的按钮（左上「去卸载」、右上「清缓存」，点击均进成分解剖舱）。使用频率真实来自 `fxcore::fsutil::scan_app_usage_info`（批量 `mdls kMDItemLastUsedDate kMDItemUseCount` 63ms/30 个 + Mach-O `atime` 兜底），纯函数 `app_usage_freshness` / `classify_app_quadrant`（阈值常量 `APP_QUADRANT_LARGE_BYTES` / `APP_QUADRANT_FRESH_THRESHOLD`），数据存 `app.app_usage_map` 经 `WorkerMsg::AppUsageLoaded` 回填（**不参与四象限分类的 `is_system` 应用默认排除**）。也可切「泡泡 / 方块 / 列表」。点泡进解剖舱：左侧成分圆环 + 右侧成分筛选胶囊行 + 下方圆环勾选点行（点行切换勾选，后果说明点详情就地展开），底部唯一 `卸载并清理…`。注意：`app.select_app` 会触发真实后台残留扫描，测试 mock `leftovers` 时应直接赋 `app.selected_app`。
  - **应用更新（`views/updates.rs`）**：顶部 **三渠道信号灯圆环泳道**（系统 / App Store / Homebrew）+ 中部渠道动作胶囊行 + 系统更新明细带 + **版本跃迁时间轴**（左贯穿细竖线 + 节点行：旧版本胶囊 `→` 新版本胶囊）+ 默认收起的命令输出日志。保留 `"系统与自带应用更新"`、`"App Store 应用更新"`、`"已是最新版本"`、`"发现 N 项系统更新"`、`"同步升级 macOS 内置应用"`、`"复制终端升级命令"` 等测试默认可见文本。
  - **软件市场 / Brew（`views/brew_market.rs`）**：**探索橱窗模式**——圆润大搜索胶囊 + 散开的来源软胶囊按钮（替代 ui.tabs）+ 彩色小圆点分类胶囊云 + 第一名全宽 **橱窗主咖横幅**（`draw_featured_shelf`）+ 其余 3 列画报橱窗砖（`draw_gallery_tile`）。测试点击的第一个 `安装` 按钮必须仍是 `items[0]`（如 Chrome），第一个 `卸载` 按钮是首个已安装项（Raycast），卸载确认弹窗保留 `取消` / `确认卸载`。
- **全模块统一组件库 `views/kit.rs`**：新改模块行列表优先复用 `kit::info_row` / `kit::RowSpec` / `kit::panel` / `kit::stacked_bar` / `kit::stat_rail` / `kit::clean_row`，跨页行展开状态统一存 `app.expanded_rows`（key 加模块前缀），不再各写各的三行灰字卡片。

## UI 排版与视觉纪律（对照 Cuvii《Typography》审核结论）
- **不用分割线切列表行**：列表项靠 `gap(2~4px)`、组间靠 `24px` 大留白与圆角行底色区分（「内紧外松」），不堆 `.bordered()` 套卡和逐行 `separator` / `hairline`。
- **不用 11px 灰字写安全说明**：`text_sm()` 在 macOS 默认配置下只有 11px，只留给时间戳/辅助角标；安全后果说明用 13~14px 正常正文色，宁可默认收起、点击就地展开，也不要 `truncate()` 截断后塞进 tooltip。
- **字重只走原生打包档（400 / 500 / 700）**：内嵌思源黑体只有 Regular/Medium/Bold 三档，禁止恢复使用 `font_semibold()`（600 会回退到 500 Medium 再加 embolden 轮廓描边假粗，小字发闷）；条目名用 `font_medium()`，页面标题/大数字用 `font_bold()`。
- **状态色不裸当小字字色**：禁止在普通卡片/页面底色上直接写 `text_color(theme.warning / success / danger)`（浅色 warm 主题下对比度低至 2.18:1），一律过 `crate::theme::status_text_on_panels(color, ui.theme())` 校准到 WCAG AA（≥4.5:1）。
- **排版细节**：`format_bytes` 已使用不换行空格 `\u{00A0}` 连接数值与单位，勿改回普通空格；标题末尾不加句号；中西文/数字与汉字之间保留空格。
