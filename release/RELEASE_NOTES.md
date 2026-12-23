## 澄净 fxClear v0.3.0 首个正式版

基于 **Rust + CPUI** 打造的 macOS 原生深度卸载与系统清理工具。

### 下载与安装（Apple Silicon / M 系列芯片）
- **`chengjing-macos-arm64-v0.3.0.zip`**：完整图形界面应用。解压后把里面的 **澄净.app** 拖进 `/Applications` 即可（可在 Spotlight 搜「澄净」打开）。
- **`fxclear-cli-macos-arm64-v0.3.0.zip`**：独立命令行工具 `fxclear`，解压后放到 `~/.local/bin/` 并确保该目录在 `PATH` 中。

> **首次打开提示**：应用采用本地 ad-hoc 签名（未使用付费开发者证书），首次打开如提示「无法验证开发者」，请**右键点击「澄净.app」→ 选择「打开」**，或在「系统设置 → 隐私与安全性」中点击「仍要打开」。

### 核心功能
- **深度卸载与保险箱回滚**：拖入 `.app` 即可分析；覆盖 UUID 隐藏沙盒容器、App Groups、后台守护、软链接、pkg 回执；默认「保险箱暂存」随时一键精确放回原处。
- **AI Coding Agent 缓存**：支持 Claude Code、Codex、OpenCode、Gemini CLI、Cursor、Trae、Qoder、Pi、OMP，支持按保留天数清理历史会话，硬编码保护登录凭证与规则文件。
- **Git 历史大文件（blob 对象）清理**：基于 `fast-export` / `fast-import` 按 blob SHA 精确重写历史，带 `refs/fxclear-backup` 自动备份，支持一键回滚或确认后 GC 物理释放空间。
- **端口网络流量星图**：动态粒子流可视化实时上下行吞吐，点击节点查看占用程序与一键处理；含 CPU/内存 Top 8 图形化进程监控。
- **启动项与系统治理**：启动项禁用/恢复、通知与 TCC 隐私权限残留清理（官方 `tccutil` 安全重置）、Gatekeeper 与系统颜色/隐藏文件等开关管理。
- **外观与字体**：系统字体下拉延迟加载（选中后自动保留当前页面与扫描结果原地热切换）、内置思源黑体、主题色与字号实时可调。

### 参考与鸣谢
技术栈参考 [Winc](https://github.com/DEEIX-AI/winc)，UI 基于 [CPUI](https://github.com/DEEIX-AI/cpui)；清理规则与安全契约的设计思路参考了 [Pearcleaner](https://github.com/alienator88/Pearcleaner) 与 [Mole](https://github.com/tw93/mole)（代码均为 Rust 独立实现）。
