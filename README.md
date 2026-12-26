# 澄净 fxClear

> **澄净**（英文名 **fxClear**）—— 一款基于 **Rust + CPUI** 打造的 macOS 原生深度卸载与系统清理工具。
> 极速启动、低内存占用、深度挖掘隐藏残留，集开发环境缓存、AI Coding Agent 缓存、Docker 空间、Git 历史大对象瘦身、端口网络拓扑监控、启动项与隐私权限治理于一体。

[![Language](https://img.shields.io/badge/language-Rust%202024-orange.svg)](https://www.rust-lang.org/)
[![UI Framework](https://img.shields.io/badge/UI-CPUI%200.4-blueviolet)](https://github.com/DEEIX-AI/cpui)
[![Platform](https://img.shields.io/badge/platform-macOS%2013%2B-black.svg)](https://www.apple.com/macos/)
[![License](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)

## 功能亮点

### 1. 深度应用卸载与「保险箱暂存」回滚
- 自动识别 `/Applications`、`~/Applications`、Homebrew Cask / Formula，支持**直接把任意 `.app` 拖进窗口**分析。
- **多路深度残留挖掘**：覆盖 70+ 标准与隐藏目录（`Library` 支持、偏好、缓存、HTTPStorages、WebKit、LaunchAgents/Daemons、PrivilegedHelperTools、软链接溯源、Spotlight 元数据、pkg 安装回执等）。
- **藏得深的也能挖出来**：
  - 读取沙盒容器 `.com.apple.containermanagerd.metadata.plist` 中的 `MCMMetadataIdentifier` 反查 **UUID 命名的隐藏容器**；
  - 解析 `codesign` 提取 `TeamIdentifier` 与 `com.apple.security.application-groups` 定位 App Group 共享容器；
  - 读取 `LaunchAgents` / `LaunchDaemons` 二进制 plist 内部 `Program` / `ProgramArguments` 找出引用应用内部程序的后台守护；
  - 扫描 `/usr/local/bin` 等目录中**指向 `.app` 包内部的命令行符号链接**；
  - 对 `pkgutil` 安装回执走官方 `pkgutil --forget` 注销，不粗暴删账本。
- **保险箱暂存模式（默认推荐）**：用底层原子 `rename()` 把待删文件搬进 fxClear 保险箱并记录原路径，不经过 Finder、不卡死，也不触发 macOS 对沙盒容器的废纸篓 513 拦截。在「清理记录 → 时光机保险箱」可**一键精确放回原处**。

### 2. AI Coding Agent 缓存清理
支持 **Claude Code（CLI + 桌面版）、Codex、OpenCode、Gemini CLI、Cursor、Trae、Qoder、Pi、OMP** 共 9 类 AI 编程生态。
- 纯缓存、运行日志、临时快照默认勾选；**会话历史与文件编辑快照默认不勾选**。
- 会话历史支持按「保留 7 / 14 / 30 / 90 天」筛选，只清理超过天数未修改的 `.jsonl` 会话文件，最近对话仍能正常 `--resume`。
- **硬编码安全红线**：`auth.json`、`.credentials.json`、`config.toml`、`CLAUDE.md`、`AGENTS.md`、`settings.json`、插件目录、用户自定义规则与 Hooks 永不列出。

### 3. Git 历史大文件（blob 对象）清理
支持**直接拖入任意 Git 仓库目录**。扫描按正式引用（本地分支、正式 Tag、origin 远程跟踪引用）精确计算，不会把回滚备份引用里的旧对象当成残留重复扫出；重写历史同步覆盖 `refs/remotes` 本地跟踪引用，支持自动 `git stash` 保护未提交代码现场并在完成后自动恢复，并支持一键清理全部历史遗留备份引用后执行 GC 真正回收空间。
- **真正的 git object 分析**：基于 `git rev-list` + `git cat-file --batch-check` 扫描所有分支与 Tag 可达的 `blob` 对象，按 SHA 去重找出超过阈值（1/5/10/50 MB）的大对象，区分「最新代码仍引用」与「仅历史残留」。
- **双模式清理**：
  - 当前版本提交：执行定向 `git rm`（或 `--cached` 保留磁盘文件并写入 `.gitignore`）+ 独立 `git commit`（绝不把其他未暂存修改带进提交）；
  - 重写历史移除 git 对象：通过字节级流式解析 `git fast-export --show-original-ids` → 按精确 `original-oid` 剔除目标 blob → `git fast-import` 重写所有分支引用。
- **安全可逆闭环**：
  - 改写前严格检查工作区干净、无进行中的 merge/rebase（不满足安全拒绝）；
  - 自动创建 `refs/fxclear-backup/` 备份引用保护原始对象；
  - 改写后默认不立即物理删除，提供**「一键回滚恢复原历史」**与**「确认无误后执行 GC 真正释放磁盘空间」**两个选择，绝不自动执行 `git push`。

### 4. 分渠道更新中心：系统自带应用 / App Store / Homebrew
- **系统与自带应用更新（独立卡片）**：Safari、备忘录、日历、邮件、信息、终端等 macOS 内置应用随官方 `softwareupdate`（macOS 系统版本或 Safari 独立补丁）升级，不随 App Store/Brew 单独更新。一键检测 Apple 服务器最新版本、展示更新体积/是否需重启/最近安装记录，并提供「打开系统更新设置」与复制官方终端升级命令。
- **App Store 渠道独立展示**：安装 `mas`（已收录于软件市场精选）后通过 `mas outdated` 精准比对真实新版本并支持一键升级；未安装时不伪造更新项，提供一键直达 App Store 更新页。
- **Homebrew 与自更新应用**：只列出真实查到有新版本的 Brew 包、Sparkle（SUFeedURL）自更新应用与 App Store 应用；Brew 包串行执行官方 `brew upgrade --cask` / `brew upgrade` 并支持实时命令控制台与进程组取消杀树。与「软件市场」「应用卸载」通过「应用管理」顶部子标签清晰分开展示、互不混淆。

### 4.1 软件市场（Homebrew 官方源安装新软件）
- 独立「软件市场」入口，专门负责发现与安装新软件：**94 款精选软件目录**（精选 Cask 图形应用与 Formula 命令行工具，均经官方源验证存在且未停用），支持按浏览器/编辑开发/社交通讯/效率/影音/运维等分类浏览，自动标记本机「已安装」。
- **全市场在线搜索**：合并 `brew search` 名称匹配与 `brew search --desc` 简介匹配，精确同名优先展示，附带版本号与停用状态检测。
- **一键安装 / 卸载（二次确认）**：后台流式执行 `brew install` / `brew uninstall --cask`，实时滚动输出命令日志，支持随时取消并清理整个进程组不留孤儿下载进程；卸载必须经过二次确认弹窗。自动注入系统代理，避免直连 GitHub 下载缓慢超时。

### 4.2 上传监控（谁在悄悄上传你的文件）
- 独立「上传监控」页面，实时展示每个进程的**上传速率 ↑**（对照下载速率 ↓）与**开启监控以来累计上传量**。
- **抓「刚传完就停 / 传完就跑」的后台程序**：已停止上传但本次监控内传过数据的进程仍保留展示；进程退出后保留留档 60 秒并标记「已退出·留档」。
- 展示每进程上传历史折线走势、峰值速率、当前占总上传百分比进度条，以及当前连接的非本机对端 `IP:端口`（区分公网/局域网徽标）。
- 支持按实时上传 / 累计上传 / 峰值 / 下载排序、只看传过数据的筛选与关键词搜索，可直接优雅退出或强制结束（二次确认保护系统核心进程）。

### 4.2.1 应用管理统一入口（应用卸载 / 应用更新 / 软件市场）
- 侧栏「应用管理」统一收纳三块子模块：顶部子标签「应用卸载」「应用更新」「软件市场」分别对应本地已安装 App 卸载、新版本检查更新与 Homebrew 软件市场（三者数据列表完全分离，互不混淆；可更新项数量仍以角标显示在侧栏「应用管理」上）。
- 兼容旧页面索引跳转：`page=0/1/15` 会自动落到「应用管理」对应子标签。

### 4.3 闲置工程清理（归属「开发清理 → 闲置工程」子模块）
- 扫描代码根目录（自动识别 `~/f-project`、`~/Projects` 等，支持自定义目录）中久未触碰的 `node_modules`、`target`（Cargo / Maven）、`.venv`、`venv`、`.next` 等构建产物，按闲置天数（30/60/90/180 天）与体积排序。
- **占用自动保护**：通过系统打开文件句柄（lsof cwd）实时识别正在被终端、IDE 或构建进程使用的工程目录，自动加保护锁且禁止勾选；源码与 `.git` 仓库永不触碰，下次构建一条命令即可重建。

### 4.4 重复文件清理（内容级精确去重）
- 基于「精确字节数 → 首尾 64KB 指纹 → 全文流式 SHA-256」三阶段比对，找出内容 100% 相同的副本（如 `文档.zip` 与 `文档(1).zip`），不靠文件名瞎猜。
- 自动跳过硬链接（共享 inode 不占双份空间）、软链接、`.app` 签名包、`.git` 与系统 Library 库。
- **每组保底原件保护**：每组的保留原件行不带勾选框，并在提交前执行 `enforce_at_least_one_survivor` 二次兜底过滤，绝不把某份资料的所有副本同时删光；支持原版命名优先 / 最新优先 / 最早优先保留策略即时重选。

### 4.5 进程线程透视与死锁侦探
- 在「进程查看」页新增「线程与死锁」视图，进程行一键点击「线程」直达：
  - **微秒级实时线程表**：通过内核 `proc_pidinfo` 接口采集全部线程 TID、内核线程名、运行状态与实时 CPU 占用，无需 root/开发者模式，不暂停目标进程。
  - **快速调用栈抓取**：调用系统 `sample`（单次快照 + 无临时文件参数，约 0.2 秒）展示每个线程完整调用链及源文件行号。
  - **死锁侦探**：多轮（2~3 轮）抓栈比对「锁争用原语 + 栈签名不变 + CPU 零推进」，精准识别互斥锁/读写锁/公平锁死锁环，严格区分 `pthread_cond_wait`、IO、消息循环等正常等待不误报，区分 `pthread_join` 连带阻塞受害者；Java 进程额外支持官方 `jstack` 死锁锁环检测。支持一键复制 Mermaid 死锁流程图与完整诊断报告。

### 4.6 死锁值守哨兵、今日公网账本与磁盘自洁守护
- **死锁值守哨兵**：一键把目标进程交给后台哨兵，切到其他页面也持续自动多轮抓栈监测；一旦确认死锁，立即将死锁拓扑、源码行号与完整调用栈落盘存档（重启不丢证据）并发送系统通知，支持随时回放历史现场。
- **今日公网上传账本**：自动剔除局域网流量、按程序路径跨 PID 合并累计并持久化保存；展示今日上传排行榜与主要公网对端 IP 归属（本地识别不上传隐私）。
- **磁盘自洁守护与依赖精细瘦身**：磁盘可用空间低于设定阈值（30~120 GB）时自动释放纯下载缓存白名单（绝不执行外部命令或触碰源码/个人数据）；「依赖瘦身」按最后活跃时间只清超过 30/90/180 天未用的旧版本 Maven/Cargo 依赖，保留正在开发的依赖。
- **孤儿残留考古与删除安全加固**：精准挖出已卸载软件 pkg 写入系统深处的隐藏驱动与死安装账本（通过官方 `pkgutil --forget` 注销）、清理 Dock 失效问号图标；修复管理员权限文件在「移废纸篓」模式下被误永久删除的底层隐患，统一删除引擎一次提权并逐条核验。

### 5. Docker 清理
先校验本机 `unix://` context 与引擎状态（远程 context 保护不碰、引擎未运行不自动启动），展示 `docker system df`；支持官方 `builder prune` / `image prune` / `container prune` / `volume prune`（危险项默认不勾选并醒目标红）与逐个镜像查看（在用的禁止勾选，`docker rmi` 不加 `-f`）。

### 6. 孤儿残留与考古挖掘
- **铁证判定**：启动项指向的业务二进制是否还存在于磁盘、空白 plist 空壳检测、同厂商存活保护。
- **时间画像与活跃保护**：自动计算最后写入时间，45 天内仍有写入的非铁证目录自动降级为「不建议动」并默认隐藏，防止误伤非标准位置仍在运行的软件。
- **按软件家族聚合卡片** + **考古点名挖掘**（输入记得卸载过的软件名跨 Library 深挖）。

### 6.0 场景管家产品形态（无左侧菜单栏 · 全宽通透界面）
- **彻底去掉左侧竖向菜单栏**，界面横向空间全部留给内容。导航由两处配合完成：**顶部悬浮磨砂玻璃 Dock 岛**（7 枚手绘渐变宝石图标砖，`管家首页` · `清理空间` · `应用管理` · `运行加速` · `隐私权限` · `保险箱` · `偏好设置`，无文字、悬停 tooltip、底层液态融合——鼠标划过时琥珀液滴弹簧跟随、液珠链拉丝、贝塞尔凹颈液桥真正融合）+ **管家首页里的全屏功能磁贴矩阵**（图标与实时体积/数量数字说话，点任意磁贴直达模块）。
- **管家首页主动替你想**：首屏是一块实时磁盘水位大圆环，点「开始全面体检」原地变身旋转彗星体检环与图标星球动画；扫完圆环变为空间组成彩环，下方浮出 3 张白话建议卡（安心清缓存一键入保险箱 / 卸载残留去核对 / 闲置大件按需挑），无需离开首页即可完成推荐清理。
- **场景内胶囊横跳 + 统一视觉组件**：「清理空间」「运行加速」等场景顶部有子模块分段胶囊，一键直达对应专页；全软件列表统一采用无框单行 + 彩色图标块 +「详情」就地展开亮色正文（共享组件库 `views/kit.rs`）。

### 6.1 统一扫描清理中心（「清理空间 → 智能扫描」：一次扫描、统一清理）
- **动画与图形优先，告别文字墙**：从侧栏「清理空间」默认进入的「智能扫描」标签即统一扫描页。扫描时是**呼吸光环 + 6 个图标星球依次点亮 + 彗星旋转弧 + 弹簧滚动大数字**；扫完只呈现**彩色分段圆环 + 已选体积大数字 + 7 个图文筛选胶囊 + 无框单行推荐列表**，后果说明点击「详情」就地舒展（不藏 tooltip、不用 11px 灰字）。扫描 6 大安全来源（AI 助手缓存与日志、社交纯缓存、开发工具链缓存、卸载残留与失效项、闲置工程构建产物、闲置旧依赖版本）流式完成，可随时停止并保留已扫结果。
- **严格分级保护**：默认只自动勾选纯缓存与运行日志；聊天数据库、聊天图片、接收文件、Agent 会话历史/文件快照不进入一键清理，仍由对应专页精细处理，底部提供各专页一键直达。
- **共用同一清理引擎**：所有勾选条目汇总去重后复用统一 `execute_removal`（支持保险箱暂存/废纸篓/彻底删除三档，系统提权项合并为最多 1 次密码框）；清理后与各专页**双向同步**（统一页清理后各专页自动重扫，其他页面清理后统一页自动剔除已消失项）。
- **单页扫描逻辑共用**：`fxcore::orphan_scanner::scan_all_orphan_items` 统一聚合无主残留、pkg 考古、引擎卸载残留与 Dock 失效图标，供「孤儿残留」专页与「扫描清理」共同调用，零重复逻辑。

### 7. 全球地图端口视图与网络连接监控
- **动态流量画布**：30fps 平滑渲染粒子流光效果——绿色粒子流代表数据流入（下行），蓝紫色粒子流代表数据发出（上行），粒子速度与密度随实时网卡吞吐量动态变化；节点呼吸波纹光圈、中心 Mac 旋转能量环；右侧同步绘制最近 60 秒实时吞吐面积波形图。
- **排查占用与外部访问监控**：每个端口直接展示占用进程的工作目录（cwd，可一键在 Finder 打开或复制）、可换行完整启动命令（一键复制）、实时上下行流量速率（差分采样）以及对端连接明细（自动区分本机内部互访、局域网外部设备连入与公网远程地址，有外部设备连入时星图标红警示），识别对局域网开放端口（`0.0.0.0`），支持优雅退出、强杀（二次确认）或跳转卸载对应软件。
- **进程可视化**：CPU / 内存 Top 8 横向条形图 + 列表内嵌占用迷你进度条，系统关键进程加锁保护。

### 8. 启动项、隐私权限残留与隐藏系统开关
- **启动项管理**：查看并禁用/恢复用户与系统级 `LaunchAgents` / `LaunchDaemons`，禁用后 plist 备份保存可随时还原。
- **过期权限残留清理**：
  - 自动扫描「系统设置 → 通知」里已卸载软件残留的通知条目，备份后无损清除；
  - 隐私权限授权库（TCC）残留记录扫描与精确清理（开启「完全磁盘访问」后自动读取比对），或使用苹果官方 `tccutil` 按 Bundle ID 手动点名重置权限记录，无需特殊权限。
- **隐藏系统开关**：Gatekeeper「允许任何来源」（含风险确认与单次提权）、系统强调色切换、深浅色模式、Finder 隐藏文件/扩展名/磁盘图标、Dock 自动隐藏与最近应用、Safari 开发菜单、截图去阴影、隐藏「系统与 App 保护覆盖」（AXVisualSupportAgent）菜单栏实时活动与图标等。

### 9. 外观与字体自由配置
- 主题预设（暖光暖纸 / 深岩蓝灰 / 浅岩灰 / 石墨黑，默认暖色温馨风格）、自定义强调色、浅色/深色/跟随系统实时生效。
- **系统字体下拉选择（按需延迟加载系统字体目录）**：支持搜索过滤系统已安装字体族，点「应用字体」后**自动保存并原地恢复当前页面与扫描结果完成字体切换**，无需用户手动重启或重新扫描；支持字号缩放（85%~120%）与基准字号实时调节。

## 界面预览

| 深度应用卸载 | 端口网络流量星图 |
| --- | --- |
| ![深度卸载](docs/screenshots/uninstall.png) | ![端口流量星图](docs/screenshots/ports-flow.png) |
| **Coding Agent 缓存** | **Git 历史大文件清理** |
| ![Agent 缓存](docs/screenshots/agents.png) | ![Git 清理](docs/screenshots/git-cleaner.png) |

## 安装

### 方式一：下载 Release 安装包（推荐）
前往 [Releases](https://github.com/fitzyyf/fxClear/releases) 下载最新版本的 `chengjing-macos-arm64.zip`（Apple Silicon），解压后把 **澄净.app** 拖入 `/Applications` 即可。

> 由于未使用付费 Apple Developer 证书签名（采用本地 ad-hoc 签名），首次打开如果提示「无法验证开发者」，请右键点击 App 图标选择「打开」，或到「系统设置 → 隐私与安全性」中点击「仍要打开」。

### 方式二：命令行与源码编译
需要 macOS 13+、Rust 1.89+（edition 2024）、Python 3（仅打包图标时使用，只用标准库）。

```bash
git clone https://github.com/fitzyyf/fxClear.git
cd fxClear

# 一键编译 release、生成 AppIcon.icns、打包本地签名并安装「澄净.app」与 CLI fxclear
./Scripts/build-app.sh --install
```

安装产物：
- 图形界面：`/Applications/澄净.app`（可在启动台或 Spotlight 搜「澄净」打开）
- 命令行：`~/.local/bin/fxclear`（或 `/usr/local/bin/fxclear`，`dist/fxclear` 下也有独立副本）

开发调试模式：
```bash
cargo run -p fxapp          # 启动 CPUI 桌面界面
cargo test -p fxcore        # 运行全部核心单元测试与集成测试（含 Git 对象真实仓库往返测试）
```



## 唯一升级渠道：下载增量补丁包（v0.4.4 起）

从 v0.4.4 起，软件的在线升级**只保留一种方式：下载增量补丁包（`.cxdelta`）打补丁升级**。原先的「源码 Git 拉取 + Cargo 本地编译」与「下载全量 zip 安装包」渠道已移除，避免用户面对多种选择或本机编译失败。

- **增量包来源**：每次发布新版本时，基于上一个正式版本（官方 Release 二进制）与新版本原始编译二进制通过二进制差分生成 `chengjing-{from}-to-{to}.cxdelta`（内部包含 GUI 主程序与 CLI 工具的双份差分，分离流压缩）。通常仅几百 KB ~ 2 MB 左右（约为完整安装包的 10%~20%）。
- **升级流程**（在「设置 → 版本与增量升级」点击「下载增量包并升级」）：
  1. 校验 GitHub Release API 给出的下载包 `sha256` 摘要（防止传输损坏）；
  2. 校验增量包头部 `from_version` 与本地旧二进制大小匹配；
  3. 在内存中执行字节补丁，严格校验重建出的新主程序（及新 CLI）`SHA-256` 必须与官方发布值 100% 一致——**任何字节不匹配立即中止，绝不触碰磁盘原文件**；
  4. 校验通过后原子替换主程序（自动备份为 `fxClear.prev`）、同时更新 App 内 `Resources/fxclear` 与 `~/.local/bin/fxclear`；
  5. 全部文件替换完毕后统一执行一次 `codesign --force --deep --sign -` 并进行 `codesign --verify --deep --strict` 严格签名验证；
  6. 点击「重启为新版本」保留当前界面状态立即生效。

## 版本号与增量在线升级（v0.4.0 起）

从 v0.4.0 开始，「澄净」引入正式版本号与两种在线升级方式（入口：「设置 → 版本与软件升级」，或侧栏「设置 · 有新版」提示）：

1. **方式一：Git 增量源码升级（推荐，下载量最小）**
   - 通过 `git fetch --depth=50` 在独立的升级缓存目录（`~/Library/Application Support/fxClear/UpdaterRepo`，与你的开发工作区完全隔离）拉取目标版本 Tag 的代码差异——**只下载几十~几百 KB 的增量 commit**；
   - 使用持久 Cargo 编译缓存（`~/Library/Caches/fxClear/TargetCache`）增量编译 `fxapp` 与 `fxcli`，仅重编译改动的 crate；
   - 自动备份旧二进制（`fxClear.prev`）并通过临时文件 rename 原子替换二进制，一键「重启为新版本」保留当前页面状态立即生效。
2. **方式二：下载 Release 安装包升级**
   - 无需 Rust 编译环境的用户直接从 GitHub Release 下载最新 zip 包，解压、本地重签并原子替换 `/Applications/澄净.app`。
   - 网络请求自动先尝试直连，超时时自动读取 macOS 系统代理（`scutil --proxy`）重试。

## 命令行工具（`fxclear`）

所有删除类命令**默认只读预览（dry-run）**，加 `--apply` 才会真正执行；非交互管道环境必须显式指定 `--yes`，防止把 EOF 误当确认。

```bash
fxclear list [--sizes] [--json]          # 列出已安装应用
fxclear scan Shottr                      # 只读深度残留扫描预览
fxclear uninstall "Shottr"               # 预览卸载计划（不删除）
fxclear uninstall "Shottr" --apply --yes # 确认执行卸载（默认进保险箱可还原）

fxclear dev                              # 开发包缓存与运行时预览
fxclear social-cache                    # 社交缓存与聊天数据分级预览（默认只读，--apply 仅清 L1 纯缓存）
fxclear agent-cache                      # AI Coding Agent 缓存预览
fxclear social-cache                    # 社交缓存与聊天数据分级预览（默认只读，--apply 仅清 L1 纯缓存）
fxclear agent-cache --apply --yes        # 执行默认勾选的纯缓存/日志清理

fxclear git-blobs <仓库目录> --min-mb 10  # 扫描 Git 历史中 >=10MB 的 blob 对象
fxclear outdated                         # brew outdated 检查可升级包
fxclear docker                           # Docker 引擎状态与镜像列表
fxclear port [端口号]                     # 查看端口占用（如 fxclear port 8080）
fxclear orphans                          # 无主残留只读扫描
fxclear vault                            # 查看保险箱暂存批次与还原
fxclear history                          # 查看历史清理记录
```

## 架构设计

采用 Cargo Workspace 三 crate 分层，核心引擎与 UI 完全解耦：

```mermaid
flowchart LR
    subgraph Apps["应用层"]
        UI["crates/fxapp<br/>CPUI immediate-mode 桌面界面"]
        CLI["crates/fxcli<br/>fxclear 命令行"]
    end

    subgraph Core["crates/fxcore 纯 Rust 核心引擎"]
        INV["AppInventory / LeftoverScanner"]
        DEV["DevCleaner / AgentCleaner"]
        GIT["GitCleaner (blob 流式重写)"]
        NET["PortMgr / NetworkFlow / ProcessMgr"]
        SYS["LaunchTweaks / TccCleaner"]
        SAFE["SafetyGuard / RemovalEngine / Vault"]
    end

    UI <-->|"crossbeam-channel 消息流<br/>+ CPUI Waker 异步唤醒"| Core
    CLI --> Core
    Core --> MacOS["macOS 原生接口<br/>AppKit / CoreText / NSFileManager<br/>launchctl / tccutil / spctl / pkgutil<br/>Homebrew / Docker CLI"]
```

### 为什么历史清理能安全反悔

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Scanning: 拖入/选择 Git 目录
    Scanning --> Ready: 返回大 blob 列表
    Ready --> Precheck: 用户确认「重写历史」
    Precheck --> Idle: 工作区脏 / merge 中（拒绝执行）
    Precheck --> BackupRefs: 检查通过，事务创建备份引用
    BackupRefs --> FastImport: fast-export 流过滤目标 blob
    FastImport --> Rollback: 导入异常或取消 → 自动恢复原 refs
    FastImport --> VerifiedPending: 导入成功并同步工作区（暂不 GC）
    VerifiedPending --> Idle: 用户点「回滚」恢复全部原分支 SHA
    VerifiedPending --> GCPrune: 用户确认无误 → 删除备份引用并 git gc
    GCPrune --> [*]: .git 物理空间释放完成
```

## 完全磁盘访问与界面使用小贴士

### 完全磁盘访问权限（Full Disk Access）
在「权限与开关」页顶部有专属的权限管理卡（每 2 秒自动检测权限是否真实生效）：
1. **打开系统权限面板**：一键直达「系统设置 → 隐私与安全性 → 完全磁盘访问」。
2. **Finder 定位「澄净.app」**：自动在 Finder 中选中「澄净.app」，直接拖进权限列表（或点列表「+」添加）并勾选开关。
3. **授权后立即生效**：由于 macOS 系统安全机制要求新授权在进程重载后才生效，点「授权后立即生效」会自动保留当前页面和扫描结果原地重载进程，无需手动重开。权限一旦生效，工具会自动开始扫描 TCC 隐私权限库残留。
4. **修复假授权/清理旧项**：当软件重新编译或更新（ad-hoc 签名哈希变化）导致「系统设置里显示已勾选，但实际读不到文件」时，点击该按钮可通过 `tccutil reset SystemPolicyAllFiles` 只清理本工具名下的旧签名残留记录（不影响其他软件），随后重新添加一次即可。

### 布局拖拽调宽与记录移除
- 左侧导航栏右缘、应用卸载页列表右缘的分割条均支持鼠标拖拽调宽，松手自动保存到 `config.json`（下次启动保持你的习惯宽度）。
- 「清理记录」页支持单条「移除」日志记录（只删记录文字，不影响已清理的文件）和一键「清空历史日志」；保险箱物品则在上方单独「还原」或「彻底清空」。

---


## v0.4.1：多容器引擎（Kiri / OrbStack / Docker Desktop）支持与权限开关机制修复

### 容器引擎与 Context 深度适配（Kiri 等）
- **多引擎 Context 识别**：自动列出本机所有 `docker context`（Docker Desktop、OrbStack、**Kiri**、Podman 等），标注默认项、Socket 就绪状态与关联 App 是否还在。
- **按 Context 独立清理**：Docker 页可随时切换查看与清理某个指定引擎 Context（自动在 docker 子命令上注入 `--context`，**绝不修改你的全局默认 context**）。CLI 同步支持 `fxclear docker --context orbstack` 与 `fxclear contexts`。
- **卸载引擎残留专项挖掘**：像 Kiri 卸载后留下的三类隐蔽残留——家目录隐藏目录 `~/.kiri`（含失效软链接）、`~/.docker/contexts/meta/` 里的失效 context 条目（`docker context ls` 仍能看到）、以及 `/etc/resolver/kiri.local` 系统本地域名解析配置——现在在「Docker 清理」和「孤儿残留」页都能自动检出并一键清理（默认进保险箱可还原，`/etc/resolver` 文件经严格内容格式校验后才允许单次管理员提权删除）。卸载对应软件时也会把 `~/.<同名>` 目录与 context 一并列入深度残留候选。

### 权限与开关机制修复
- **修复普通开关状态回弹 bug**：Finder/Dock/其他隐藏开关现在直接原地更新内存状态并异步回读真实系统值，不再拨动后又弹回原位。
- **修复系统设置跳转锚点丢失**：所有隐私权限面板跳转改用 macOS 官方新版前缀 `com.apple.settings.PrivacySecurity.extension?Privacy_*`（旧前缀在新系统会丢失子页面定位只跳首页），新增「系统隐私权限开关直达」（完全磁盘访问、App 管理、辅助功能、屏幕录制、自动化、麦克风、摄像头等 10 项一键直达对应开关列表）。
- **Gatekeeper 机制适配 macOS 15+（含 macOS 26/27）**：Apple 自 macOS 15 起已正式移除全局「任何来源」开关（`spctl --master-disable` / `--global-disable` 均返回不再支持）。界面现在按系统版本自适应：旧系统保留全局开关，macOS 15+ 自动切换为**「为指定 App 解除隔离放行」**（`xattr -dr com.apple.quarantine`，等效于右键打开或点「仍要打开」，自动扫描下载目录带隔离标记的 App 并支持手动选择，CLI 对应 `fxclear dequarantine <App路径>`）。


## v0.4.2：社交聊天与缓存分级清理（支持微信 / 企业微信 / Telegram 等）

新增侧栏「社交聊天缓存」页与 `fxclear social-cache` 命令，专门处理「普通清理工具不敢碰、乱碰会丢聊天记录」的社交数据：

- **四级风险分离（诚实告知后果，不拿「缓存」两个字糊弄用户）**：
  - **L1 纯缓存·安全（默认勾选）**：内嵌浏览器网页/界面缓存（`Cache`、`Code Cache`、`Service Worker/CacheStorage` 等），**硬编码排除** `Cookies`、`Local Storage`、`IndexedDB` 等登录态与离线数据目录，清理不掉登录；另含运行日志、企业微信 `Publishsys` 前端离线资源包、Telegram 卸载遗留容器。
  - **L2 云端可重下（默认不勾）**：如 Telegram 媒体缓存——云端永久保存，删除本地后随时重下。
  - **L3 聊天图片/视频缓存（默认不勾，明确警示）**：**文字聊天记录保留**，但微信/企微服务器不永久保存旧图，服务端过期后删除本地缓存将无法再看到原图。
  - **L4 接收文件原件（默认不勾，高危提示）**：如 `msg/file`、`Caches/Files`——可能是唯一留存在电脑上的文件副本，提示先另存，默认走保险箱可还原。
- **聊天文字数据库的「三条铁律」保护**：
  1. **绝不单文件拆删**：`.db`、`.db-wal`、`.db-shm` 是配套工作的 SQLite 三件套，拆开删任何一个都会损坏数据库。底层 `removal.rs` 写入最高硬红线：**任何模式（含永久删除与保险箱）都拒绝单独处理单个 `.db` / `.sqlite` / `-wal` 文件**。
  2. **首选官方入口引导**：一键唤起软件（URL Scheme）并精确展示官方存储空间清理菜单路径，由官方程序自己维护数据库索引。
  3. **可选「整组打包入保险箱」（多重安全门）**：仅在软件进程**已完全退出**（精确 PID 匹配，规避 `pgrep -x` 15 字符截断坑）时可操作；先把整个数据库目录（含全部 db/wal/shm）**原子 rename 整体搬进保险箱**（顺带绕过 macOS 对沙盒容器移入废纸篓的 513 限制），需输入确认词 `确认清空聊天`；下次打开软件会重建空白库，后悔随时去「清理记录 → 时光机保险箱」一键精确还原。从不读取或解密任何聊天内容。


## 质量与自动化测试（v0.4.3 全功能实测回归）

本版本新增了**无头内存界面自动化测试**（使用 CPUI Offscreen 离屏渲染与 Accessibility 树真实模拟鼠标点击，不弹窗、不占用用户鼠标）与**沙盒真实文件执行测试**（在隔离临时 HOME 下运行真实删除/保险箱引擎，并施加跨进程 `flock` 锁防止测试串台）：

- **14 个页面全部侧栏导航点击、全选/全不选、开关翻转、Tab 切换无 panic**；
- **所有确认弹窗（卸载、聊天库整组入箱、Git 历史清理、历史日志清空）点击即弹、点击取消不触发任何后台任务**；
- **清理主链路端到端真执行**：从界面点击「清理」→「确认执行」→ 后台移入保险箱 → 历史记录生成 → 切到「清理记录」页点击「一键全部放回原处」→ 文件完整还原；
- **应用卸载完整链路（App 目录打包入箱 → 卸载状态清场 → 一键还原）**；
- **端口「强制结束」二次确认**：使用真实子进程验证——弹出确认框时点「取消」进程保持存活，点「确认强制结束」进程才真正终止；
- **底层功能沙盒实测**：保险箱普通文件往返、聊天数据库 `.db`/`.db-wal`/`.db-shm` 三件套整组入箱与字节级还原、软链接删除不伤害目标目录、启动项禁用/恢复落盘与 `launchd` 装卸载、增量升级指定 Tag（含 annotated tag）浅克隆与跨版本/重复切换、9 项系统隐藏开关真实读写一致性（幂等写回不改变用户设置）。

同时修复了本轮测试发现的真实问题：
- 增量升级 `cargo build` 管道未读取可能导致死锁、首次浅克隆未拉到指定 Tag 导致 checkout 失败；
- 社交聊天库确认弹窗 `open_dialog` 顺序写在 `ui.dialog` 之后导致首次点击不弹出；
- 端口页「强制结束」缺少二次确认直接杀进程；
- Agent 与社交缓存页在后台重扫完成时覆盖用户手动修改的勾选状态；
- 社交页面每帧重复启动多次 `ps` 子进程导致界面卡顿，改为后台每 3 秒缓存一次；
- 启动项恢复启用命令拼接残留与 bootstrap 失败回滚保护。

## 参考项目与鸣谢

「澄净」的代码由 Rust 独立编写，在实现过程中参考了以下优秀开源项目的设计思想、架构理念与安全契约，在此特别感谢：

1. **[Winc](https://github.com/DEEIX-AI/winc)**（DEEIX-AI）—— 桌面代码编辑器。
   - 参考内容：技术栈选型（**Rust + CPUI**）、Cargo 多 crate 分层架构（核心库 / 桌面端 / CLI 分离）、启动速度与界面响应理念。
2. **[CPUI](https://github.com/DEEIX-AI/cpui)**（DEEIX-AI）—— 用 Rust 编写的 immediate-mode CPU 渲染原生 UI 框架（Apache-2.0）。
   - 使用方式：本项目的全部桌面界面直接基于 `cpui 0.4` 构建。
3. **[Pearcleaner](https://github.com/alienator88/Pearcleaner)**（alienator88）—— macOS 开源卸载清理工具。
   - 参考内容：macOS Library 各残留子目录位置清单、二层厂商子目录搜索策略、UUID 容器 `MCMMetadataIdentifier` 元数据反查思路、`codesign` 提取 TeamID/App Groups、名称边界匹配与系统排除规则思路。**未复制其 Swift 源码**。
4. **[Mole](https://github.com/tw93/mole)**（tw93）—— 命令行系统清理工具。
   - 参考内容：开发缓存分级保护策略、密钥与凭证保护边界（如 `~/.npmrc`、gradle 签名配置等）、非交互终端 TTY 确认安全门、Docker 仅操作本机 Unix Socket 引擎且不直接删虚拟磁盘的安全契约、owner 命令清理原则。**未复制其 Shell 源码**。
5. **字体与许可**：
   - 内嵌子集字体：**思源黑体 Source Han Sans SC**（Adobe 与 Google 开源，遵循 [SIL Open Font License 1.1](crates/fxapp/assets/fonts/OFL.txt)）。

## 开源协议

本项目代码基于 [MIT License](LICENSE) 开源。内嵌思源黑体字体文件遵循 SIL OFL 1.1 许可，界面框架 CPUI 遵循 Apache-2.0 许可。

---

⚠️ **使用提示**：删除操作不可逆（除非使用默认的「保险箱暂存」模式）。清理个人数据、Git 重写历史或修改系统开关前，请仔细核对勾选项与提示说明。


## 开发者一键发布脚本

本项目提供一键构建、增量打包与发布脚本 [`Scripts/release.sh`](Scripts/release.sh)。**对使用者（或 AI 助手）：当用户对 AI 助手说「发包 / 发版」时，由 AI 助手自动运行此脚本完成全部流程**（脚本本身亦可直接执行）：

```bash
# 一键发布指定版本（升版本号 → 全量测试 → Release 编译打包 → 生成 .cxdelta 增量包
# → 老客户端打补丁字节一致性演练 → 推送 main/tag → 创建 GitHub Release → 安装本机）
./Scripts/release.sh 0.5.1 "版本标题或更新摘要"

# 版本号末位自动 +1（如 0.5.0 → 0.5.1），基线自动取线上最新 Release
./Scripts/release.sh --bump-patch "修复若干细节"

# 全流程预演：测试编译与打补丁字节一致性都真实执行，但不 push、不发 Release、不改 /Applications
./Scripts/release.sh 0.5.1 --dry-run

# 网络中断后续传上传（跳过编译与测试，复用现有 dist 与 release 产物）
./Scripts/release.sh 0.5.1 --publish-only
```

脚本内置的安全机制：
- **唯一升级渠道 `.cxdelta`**：自动从 GitHub 拉取上一版官方 zip 作为基线，生成 GUI 增量 + 内嵌完整 CLI 的一体化增量包；升级后自动同步 `Info.plist` 版本号、将旧版备份放到 App 包外，并在启动时幂等自举兼容旧客户端。
- **发布前字节级对账**：发布前在隔离 `HOME` 的沙盒里真实执行打补丁与重签，校验生成的主程序与 CLI 的 SHA-256 与全新 Release 包完全一致，不一致拒绝发布。
- **网络韧性**：git push / 资产下载直连超时会自动切换系统代理；若 HTTPS push 仍被阻断，自动创建一次性 SSH deploy key 经 `ssh.github.com:443` 推送并在完成后立即销毁。
