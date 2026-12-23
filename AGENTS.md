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
