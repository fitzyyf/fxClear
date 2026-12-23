## 澄净 fxClear v0.4.1

### 下载与安装（Apple Silicon）
- `chengjing-macos-arm64-v0.4.1.zip`：解压后把「澄净.app」拖入 `/Applications`（首次请右键「打开」）。
- `fxclear-cli-macos-arm64-v0.4.1.zip`：命令行工具 `fxclear`。

> 已安装 v0.4.0 的用户也可打开「设置 → 版本与软件升级」使用新增的在线升级功能升级到本版。

### 本版更新
1. **支持 Kiri、OrbStack、Docker Desktop 多容器引擎 Context**
   - Docker 页新增「本机 Docker 引擎与 Context」列表，支持 Kiri 等 Docker API 兼容引擎；可指定查看和清理任意引擎的镜像与缓存，自动给命令加 `--context` 参数，绝不篡改系统默认 context。
   - 自动识别并清理**引擎卸载后的残留**（例如 Kiri 卸载后留下的 `~/.kiri` 隐藏目录、失效的 `kiri` Docker context、`/etc/resolver/kiri.local` 本地域名配置），集成在 Docker 页与孤儿残留页，支持保险箱还原。
   - CLI 新增 `fxclear contexts`、`fxclear docker --context <名称>`。
2. **权限与系统开关机制修复**
   - 修复 Finder / Dock 等隐藏开关点击后因界面未更新内部状态而自动回弹的问题，改为后台执行并回读真实系统状态。
   - 修复「权限设置」跳转链接在 macOS 新版本丢失子页面锚点的问题（改用官方新版 `PrivacySecurity.extension` 前缀），新增 10 个常用系统隐私权限开关面板一键直达按钮。
   - **适配 macOS 15+ 废弃全局「任何来源」开关的变化**：系统版本为 macOS 15 及以上时，Gatekeeper 卡片自动改为「为指定 App 解除隔离放行」（基于 `xattr -dr com.apple.quarantine`，自动扫描下载目录带隔离属性的应用，等效于右键「打开」），不再提供无效的全局关闭按钮。
