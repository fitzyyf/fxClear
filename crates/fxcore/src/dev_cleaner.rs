use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::fsutil;
use crate::models::{format_bytes, path_exists, DevCleanItem, DevGroup, RiskLevel};
use crate::safety::{home_dir, SafetyGuard};

fn expand(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("~/") {
        home_dir().join(rest).to_string_lossy().into_owned()
    } else {
        p.to_string()
    }
}

fn existing_paths(candidates: &[&str]) -> Vec<String> {
    candidates.iter().map(|p| expand(p)).filter(|p| path_exists(p)).collect()
}

fn owner_root(tool: &str, args: &[&str], fallback: &str) -> Option<String> {
    if fsutil::find_executable(tool).is_some() {
        let res = fsutil::run_process(tool, args, 8);
        if res.ok() {
            let line = res.stdout.trim();
            // 必须是单行绝对路径，且非根目录（Mole 的 owner root 契约）
            if !line.is_empty() && !line.contains('\n') && line.starts_with('/') && line != "/" {
                let std = crate::safety::lexical_standardize(line);
                let s = std.to_string_lossy().into_owned();
                if path_exists(&s) {
                    return Some(s);
                }
            }
        }
    }
    let fb = expand(fallback);
    if path_exists(&fb) { Some(fb) } else { None }
}

fn is_safe_owner_root(path: &str) -> bool {
    let g = SafetyGuard::system_default();
    if !path.starts_with('/') || path == "/" {
        return false;
    }
    !g.is_path_protected(path)
}

pub fn list_dev_items() -> Vec<DevCleanItem> {
    let mut items: Vec<DevCleanItem> = Vec::new();

    // ========== 1. 包管理器缓存 ==========
    if let Some(brew) = fsutil::find_executable("brew") {
        let mut it = DevCleanItem::new(
            "brew-cleanup",
            DevGroup::PackageManager,
            "Homebrew 旧版本与缓存清理",
            "执行官方 brew cleanup --prune=all -s，清理旧版本安装包、缓存与无用下载（立即释放空间）",
            RiskLevel::Safe,
            true,
        )
        .with_command(vec![brew, "cleanup".into(), "--prune=all".into(), "-s".into()], "官方命令立即清理，不进入废纸篓");
        it.use_owner_command = true;
        items.push(it);
    }

    push_paths(
        &mut items,
        "npm-cache",
        DevGroup::PackageManager,
        "npm 下载缓存",
        "npm 包下载缓存与日志，删除后下次 install 重新下载（配置 .npmrc 不受影响）",
        &["~/.npm/_cacache", "~/.npm/_logs"],
        RiskLevel::Safe,
        true,
    );

    if fsutil::find_executable("pnpm").is_some() {
        items.push(
            DevCleanItem::new(
                "pnpm-store-prune",
                DevGroup::PackageManager,
                "pnpm 未引用包清理 (store prune)",
                "执行官方 pnpm store prune，只清理未被任何项目引用的包，不误删当前项目依赖",
                RiskLevel::Safe,
                true,
            )
            .with_command(vec!["pnpm".into(), "store".into(), "prune".into()], "官方命令清理未引用包"),
        );
    }

    push_paths(&mut items, "yarn-classic", DevGroup::PackageManager, "Yarn Classic 缓存", "经典版 Yarn 下载缓存（~/.yarn/berry 由下方单独保护）", &["~/Library/Caches/Yarn"], RiskLevel::Safe, true);
    push_paths(
        &mut items,
        "yarn-berry-cache",
        DevGroup::PackageManager,
        "Yarn Berry (PnP) 缓存",
        "注意：PnP 模式下这里存放的是项目直接读取的依赖本体，删除后相关项目需重新 yarn install（默认不勾选）",
        &["~/.yarn/berry/cache"],
        RiskLevel::Caution,
        false,
    );
    push_paths(&mut items, "bun-cache", DevGroup::PackageManager, "Bun 包缓存", "Bun 下载的 tarball 缓存（清理前建议关闭正在运行的 bun/bunx）", &["~/.bun/install/cache"], RiskLevel::Safe, true);
    push_paths(&mut items, "cocoapods-cache", DevGroup::PackageManager, "CocoaPods 下载缓存", "Pods 下载缓存，删除后 pod install 重新下载", &["~/Library/Caches/CocoaPods"], RiskLevel::Safe, true);
    push_paths(&mut items, "pip-cache", DevGroup::PackageManager, "pip 下载缓存", "pip wheel 与 HTTP 缓存（不影响已安装环境与 pip 配置）", &["~/Library/Caches/pip"], RiskLevel::Safe, true);
    push_paths(&mut items, "uv-cache", DevGroup::PackageManager, "uv 缓存", "uv 包下载与构建缓存（纯缓存，下次 uv sync 自动重建）", &["~/Library/Caches/uv", "~/.cache/uv"], RiskLevel::Safe, true);
    push_paths(&mut items, "poetry-cache", DevGroup::PackageManager, "Poetry 缓存", "Poetry 包与 artifacts 缓存", &["~/Library/Caches/pypoetry"], RiskLevel::Safe, true);

    let conda_pkgs = existing_paths(&["~/opt/anaconda3/pkgs", "~/miniconda3/pkgs", "~/opt/miniconda3/pkgs", "~/anaconda3/pkgs", "~/micromamba/pkgs"]);
    if !conda_pkgs.is_empty() {
        items.push(
            DevCleanItem::new(
                "conda-pkgs",
                DevGroup::PackageManager,
                "Conda 包缓存 (pkgs)",
                "Conda 下载与解压的包缓存，删除后新建环境需重新下载（已存在的环境硬链接不受影响）",
                RiskLevel::Caution,
                false,
            )
            .with_paths(conda_pkgs),
        );
    }

    // ========== 2. 语言与依赖仓库 ==========
    push_paths(
        &mut items,
        "m2-repository",
        DevGroup::LanguageRuntime,
        "Maven 本地依赖仓库 (~/.m2/repository)",
        "Java 项目下载的全部 jar 依赖；删除后下次构建需重新下载（settings.xml 配置不受影响）",
        &["~/.m2/repository"],
        RiskLevel::Caution,
        false,
    );
    push_paths(
        &mut items,
        "gradle-caches",
        DevGroup::LanguageRuntime,
        "Gradle 依赖与构建缓存 (~/.gradle/caches)",
        "Gradle 模块缓存与构建缓存；删除后重新构建需下载依赖（gradle.properties 密码配置不在此目录，绝对安全）",
        &["~/.gradle/caches"],
        RiskLevel::Caution,
        false,
    );
    push_paths(&mut items, "gradle-dists", DevGroup::LanguageRuntime, "Gradle Wrapper 发行版", "各版本 Gradle 发行版本体，下次构建自动按 wrapper 版本重新下载", &["~/.gradle/wrapper/dists"], RiskLevel::Caution, false);
    push_paths(&mut items, "gradle-daemon", DevGroup::LanguageRuntime, "Gradle Daemon 日志", "Gradle 后台守护进程日志与临时文件", &["~/.gradle/daemon"], RiskLevel::Safe, true);

    if let Some(gc) = owner_root("go", &["env", "GOCACHE"], "~/Library/Caches/go-build") {
        if is_safe_owner_root(&gc) {
            items.push(DevCleanItem::new("go-build-cache", DevGroup::LanguageRuntime, "Go 构建缓存 (GOCACHE)", "纯编译缓存，可安全清理（下次 go build 稍慢）", RiskLevel::Safe, true).with_paths(vec![gc]));
        }
    }
    if let Some(gm) = owner_root("go", &["env", "GOMODCACHE"], "~/go/pkg/mod") {
        if is_safe_owner_root(&gm) {
            items.push(DevCleanItem::new("go-mod-cache", DevGroup::LanguageRuntime, "Go 模块源码缓存 (GOMODCACHE)", "包含只读权限文件，删除时会先自动解除只读属性；重下模块需联网", RiskLevel::Caution, false).with_paths(vec![gm]));
        }
    }

    push_paths(&mut items, "cargo-cache", DevGroup::LanguageRuntime, "Cargo 压缩包缓存", "~/.cargo/registry/cache 下载的 .crate 压缩包（不删已安装二进制）", &["~/.cargo/registry/cache"], RiskLevel::Safe, true);
    push_paths(&mut items, "cargo-src", DevGroup::LanguageRuntime, "Cargo 解压源码缓存", "registry/src 与 git 源码缓存，删除后构建需重新解压/拉取（不动 ~/.cargo/bin）", &["~/.cargo/registry/src", "~/.cargo/git/db"], RiskLevel::Caution, false);
    push_paths(&mut items, "node-gyp-cache", DevGroup::LanguageRuntime, "node-gyp 头文件缓存", "Node 原生模块编译用的头文件缓存", &["~/Library/Caches/node-gyp", "~/.node-gyp"], RiskLevel::Safe, true);
    push_paths(&mut items, "electron-cache", DevGroup::LanguageRuntime, "Electron 二进制缓存", "electron 预编译包下载缓存", &["~/Library/Caches/electron"], RiskLevel::Safe, true);

    // ========== 3. IDE 与构建产物 ==========
    push_paths(
        &mut items,
        "xcode-deriveddata",
        DevGroup::IdeBuild,
        "Xcode DerivedData 构建产物",
        "纯构建产物与索引，删除后下次 Build 重新生成（释放空间利器，强烈推荐）",
        &["~/Library/Developer/Xcode/DerivedData"],
        RiskLevel::Safe,
        true,
    );
    push_paths(
        &mut items,
        "xcode-archives",
        DevGroup::IdeBuild,
        "Xcode Archives 与 dSYM 归档",
        "App 提审归档与符号文件（用于崩溃栈符号化），请确认历史版本不需要再勾选",
        &["~/Library/Developer/Xcode/Archives"],
        RiskLevel::Caution,
        false,
    );
    push_paths(
        &mut items,
        "xcode-devicesupport",
        DevGroup::IdeBuild,
        "Xcode iOS DeviceSupport 真机符号",
        "连接 iPhone/iPad 生成的调试符号；重连设备可重新生成但需等待数分钟（默认不勾选）",
        &["~/Library/Developer/Xcode/iOS DeviceSupport"],
        RiskLevel::Standard,
        false,
    );

    if fsutil::find_executable("xcrun").is_some() {
        let sim_dir = expand("~/Library/Developer/CoreSimulator");
        if Path::new(&sim_dir).is_dir() {
            items.push(
                DevCleanItem::new(
                    "simctl-unavailable",
                    DevGroup::IdeBuild,
                    "清理已不可用的 iOS 模拟器设备",
                    "执行官方 xcrun simctl delete unavailable，仅删除系统版本已不支持/不可用的模拟器设备，可用模拟器不动",
                    RiskLevel::Safe,
                    true,
                )
                .with_command(vec!["xcrun".into(), "simctl".into(), "delete".into(), "unavailable".into()], "Apple 官方 simctl 命令"),
            );
        }
    }
    push_paths(&mut items, "coresim-caches", DevGroup::IdeBuild, "CoreSimulator 模拟器缓存", "模拟器运行时缓存（不碰模拟器内已安装的应用数据）", &["~/Library/Developer/CoreSimulator/Caches"], RiskLevel::Safe, true);
    push_paths(&mut items, "swiftpm-cache", DevGroup::IdeBuild, "Swift Package Manager 缓存", "SwiftPM 依赖源码缓存", &["~/Library/Caches/org.swift.swiftpm", "~/.swiftpm/cache"], RiskLevel::Safe, true);

    push_paths(&mut items, "jetbrains-caches", DevGroup::IdeBuild, "JetBrains 全系 IDE 索引缓存", "IDEA/PyCharm/GoLand 等索引与缓存，清理后首次打开项目重建索引稍慢（设置与插件不受影响）", &["~/Library/Caches/JetBrains", "~/.cache/JetBrains"], RiskLevel::Safe, true);
    push_paths(&mut items, "jetbrains-logs", DevGroup::IdeBuild, "JetBrains IDE 日志", "JetBrains 各 IDE 运行日志", &["~/Library/Logs/JetBrains"], RiskLevel::Safe, true);

    let vscode_cache_paths: Vec<String> = [
        "~/Library/Application Support/Code/Cache",
        "~/Library/Application Support/Code/CachedData",
        "~/Library/Application Support/Code/Code Cache",
        "~/Library/Application Support/Code/GPUCache",
        "~/Library/Application Support/Code/logs",
    ]
    .iter()
    .map(|p| expand(p))
    .filter(|p| path_exists(p))
    .collect();
    if !vscode_cache_paths.is_empty() {
        items.push(
            DevCleanItem::new(
                "vscode-caches",
                DevGroup::IdeBuild,
                "VS Code 界面与扩展宿主缓存",
                "仅清理 Cache/Code Cache/logs 等，完整保留 User 设置、快捷键、扩展与登录状态",
                RiskLevel::Safe,
                true,
            )
            .with_paths(vscode_cache_paths),
        );
    }

    // ========== 4. SDK 与运行时版本（逐版本列出，默认不勾选） ==========
    add_version_dirs(&mut items, "~/.nvm/versions/node", "Node.js", "nvm", "~/.nvm/alias/default");
    add_version_dirs(&mut items, "~/.pyenv/versions", "Python", "pyenv", "~/.pyenv/version");
    add_jdks(&mut items);
    add_android_sdk(&mut items);
    add_version_dirs(&mut items, "~/.rustup/toolchains", "Rust 工具链", "rustup", "");

    // ========== 5. 容器与虚拟化 ==========
    add_docker_items(&mut items);
    push_paths(&mut items, "orbstack-logs", DevGroup::ContainerVm, "OrbStack 日志与缓存", "OrbStack 虚拟机日志与应用缓存（不删除虚拟机数据盘）", &["~/.orbstack/log", "~/Library/Caches/dev.orbstack.OrbStack"], RiskLevel::Safe, true);
    push_paths(&mut items, "docker-app-cache", DevGroup::ContainerVm, "Docker Desktop 界面缓存", "Docker Desktop 前端缓存（不是虚拟磁盘数据）", &["~/Library/Caches/com.docker.docker"], RiskLevel::Safe, true);

    // ========== 6. AI 模型与数据缓存 ==========
    push_paths(&mut items, "hf-hub", DevGroup::AiModels, "HuggingFace 模型 Hub 缓存", "下载的大模型权重缓存，删除后再次使用需重新下载（体积大，默认不勾选）", &["~/.cache/huggingface/hub"], RiskLevel::Caution, false);
    push_paths(&mut items, "hf-datasets", DevGroup::AiModels, "HuggingFace 数据集缓存", "datasets 处理缓存，重新运行脚本可重建", &["~/.cache/huggingface/datasets"], RiskLevel::Caution, false);
    push_paths(&mut items, "torch-cache", DevGroup::AiModels, "PyTorch 模型缓存", "torch.hub 预训练权重缓存", &["~/.cache/torch"], RiskLevel::Caution, false);
    push_paths(&mut items, "whisper-cache", DevGroup::AiModels, "Whisper 语音识别模型", "~/.cache/whisper 模型权重", &["~/.cache/whisper"], RiskLevel::Caution, false);
    push_paths(&mut items, "ollama-models", DevGroup::AiModels, "Ollama 本地模型权重", "~/.ollama/models 拉取过的模型，删除后需重新 ollama pull（请先确认 ollama 未运行）", &["~/.ollama/models"], RiskLevel::Caution, false);
    push_paths(&mut items, "lmstudio-models", DevGroup::AiModels, "LM Studio 模型目录", "本地大模型文件（请确认不再使用对应模型）", &["~/.lmstudio/models"], RiskLevel::Caution, false);

    items
}

fn push_paths(
    items: &mut Vec<DevCleanItem>,
    id: &str,
    group: DevGroup,
    title: &str,
    detail: &str,
    candidates: &[&str],
    risk: RiskLevel,
    default_selected: bool,
) {
    let paths = existing_paths(candidates);
    if paths.is_empty() {
        return;
    }
    items.push(DevCleanItem::new(id, group, title, detail, risk, default_selected).with_paths(paths));
}

fn add_version_dirs(items: &mut Vec<DevCleanItem>, pattern_root: &str, label: &str, kind: &str, default_file: &str) {
    let root = expand(pattern_root);
    let entries = fsutil::list_dir(&root);
    let default_val = if default_file.is_empty() {
        String::new()
    } else {
        fs::read_to_string(expand(default_file)).unwrap_or_default().trim().to_string()
    };
    for dir in entries {
        if !fsutil::is_dir_no_follow(&dir.to_string_lossy()) {
            continue;
        }
        let ver = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if ver.starts_with('.') || ver == "shared" {
            continue;
        }
        let ver_clean = ver.trim_start_matches('v');
        let is_default = !default_val.is_empty()
            && (default_val == ver
                || default_val == ver_clean
                || (default_val.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
                    && (ver_clean.starts_with(&default_val) || ver_clean.starts_with(&format!("{default_val}.")))));
        let detail = if is_default {
            format!("当前 {kind} 默认版本（{}）—— 默认不勾选，卸载后需切换默认版本", dir.to_string_lossy())
        } else {
            format!("已安装的 {label} 运行时版本目录：{}（删除后使用该版本的工具需切换版本）", dir.to_string_lossy())
        };
        let id = format!("{kind}-ver-{}", ver);
        items.push(
            DevCleanItem::new(&id, DevGroup::SdkRuntime, &format!("{label} {ver}"), &detail, RiskLevel::Caution, false)
                .with_paths(vec![dir.to_string_lossy().into_owned()]),
        );
    }
}

fn add_jdks(items: &mut Vec<DevCleanItem>) {
    let roots = ["/Library/Java/JavaVirtualMachines".to_string(), expand("~/Library/Java/JavaVirtualMachines")];
    for root in roots {
        for dir in fsutil::list_dir(&root) {
            let p = dir.to_string_lossy().into_owned();
            if !dir.join("Contents/Home").is_dir() {
                continue;
            }
            let name = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            items.push(
                DevCleanItem::new(
                    &format!("jdk-{name}"),
                    DevGroup::SdkRuntime,
                    &format!("JDK 安装：{name}"),
                    &format!("系统 JDK 目录（{p}），删除后 JAVA_HOME 若指向它将失效（可能需管理员授权）"),
                    RiskLevel::Caution,
                    false,
                )
                .with_paths(vec![p]),
            );
        }
    }
}

fn add_android_sdk(items: &mut Vec<DevCleanItem>) {
    let sdk = expand("~/Library/Android/sdk");
    if !Path::new(&sdk).is_dir() {
        return;
    }
    for (sub, label) in [
        ("platforms", "Android SDK 平台"),
        ("system-images", "Android 模拟器系统镜像"),
        ("build-tools", "Android Build Tools"),
    ] {
        let d = Path::new(&sdk).join(sub);
        for dir in fsutil::list_dir(&d.to_string_lossy()) {
            if !fsutil::is_dir_no_follow(&dir.to_string_lossy()) {
                continue;
            }
            let name = dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            items.push(
                DevCleanItem::new(
                    &format!("android-{sub}-{name}"),
                    DevGroup::SdkRuntime,
                    &format!("{label} {name}"),
                    &format!("Android SDK 组件目录（{}），若项目 minSdk/targetSdk 依赖它删除后会自动重新下载", dir.to_string_lossy()),
                    RiskLevel::Caution,
                    false,
                )
                .with_paths(vec![dir.to_string_lossy().into_owned()]),
            );
        }
    }
    push_paths(items, "android-cache", DevGroup::LanguageRuntime, "Android 构建缓存", "Android Gradle 插件缓存（~/.android/cache 与 build-cache）", &["~/.android/cache", "~/.android/build-cache"], RiskLevel::Safe, true);
    push_paths(items, "android-avd", DevGroup::SdkRuntime, "Android 模拟器实例数据 (AVD)", "模拟器内已安装的 App 与用户数据，删除后模拟器恢复出厂（镜像本身保留）", &["~/.android/avd"], RiskLevel::Caution, false);
}

fn docker_is_local_and_running(docker: &str) -> Result<(), String> {
    // 检查 context 端点是否为本机 unix socket（Mole 契约：远程 context 绝不操作）
    let ctx = fsutil::run_process(docker, &["context", "inspect"], 8);
    if ctx.ok() {
        if ctx.stdout.contains("\"unix://") || ctx.stdout.contains("npipe://") || ctx.stdout.contains("host.docker.internal") {
            // host.docker.internal 可能是 VM 内 socket，继续用 docker info 检查是否本地 VM
        } else if !ctx.stdout.contains("unix://") {
            return Err("当前 Docker context 指向远程主机（非本机 unix socket），已保护跳过".into());
        }
    }
    let info = fsutil::run_process(docker, &["info"], 6);
    if !info.ok() {
        return Err("Docker 引擎当前未运行（不会自动启动 Docker Desktop/OrbStack）".into());
    }
    Ok(())
}

fn add_docker_items(items: &mut Vec<DevCleanItem>) {
    let Some(docker) = fsutil::find_executable("docker") else { return };
    match docker_is_local_and_running(&docker) {
        Ok(()) => {
            items.push(
                DevCleanItem::new(
                    "docker-builder-prune",
                    DevGroup::ContainerVm,
                    "Docker 构建缓存清理（24h 前）",
                    "仅对本机引擎执行 docker builder prune --filter until=24h，不碰镜像、容器、卷与正在使用的缓存（不直接删 Docker.raw）",
                    RiskLevel::Safe,
                    true,
                )
                .with_command(vec![docker.clone(), "builder".into(), "prune".into(), "-af".into(), "--filter".into(), "until=24h".into()], "官方 docker builder prune"),
            );
            items.push(
                DevCleanItem::new(
                    "docker-dangling-images",
                    DevGroup::ContainerVm,
                    "Docker 悬空镜像清理 (dangling)",
                    "仅删除无标签且未被任何容器引用的悬空镜像（docker image prune -f），保留有标签镜像与卷",
                    RiskLevel::Safe,
                    false,
                )
                .with_command(vec![docker, "image".into(), "prune".into(), "-f".into()], "官方 docker image prune -f"),
            );
        }
        Err(reason) => {
            let mut it = DevCleanItem::new(
                "docker-builder-prune",
                DevGroup::ContainerVm,
                "Docker 构建缓存清理（引擎不可用）",
                "遵循安全规则：引擎未运行或远程 context 时不执行清理，也绝不直接删除 Docker.raw 虚拟磁盘文件",
                RiskLevel::Safe,
                false,
            );
            it.enabled = false;
            it.disabled_reason = Some(reason);
            items.push(it);
        }
    }
}

/// 并行计算开发清理项体积：对唯一路径去重后并发统计，再汇总到每个 item
pub fn compute_dev_sizes(items: &[DevCleanItem], cancel: Arc<AtomicBool>) -> Vec<(String, u64)> {
    let mut all_paths: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for it in items {
        if !it.enabled {
            continue;
        }
        for p in &it.paths {
            if seen.insert(p.clone()) {
                all_paths.push(p.clone());
            }
        }
    }
    let sizes = fsutil::compute_sizes_parallel(all_paths, cancel, |_, _| {});
    let map: std::collections::HashMap<String, u64> = sizes.into_iter().collect();

    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let sum: u64 = it.paths.iter().map(|p| map.get(p).copied().unwrap_or(0)).sum();
        out.push((it.id.clone(), sum));
    }
    out
}

/// 将 DevCleanItem 转为 RemovalEngine 可执行的计划项列表
pub fn dev_item_to_planned(item: &DevCleanItem) -> Vec<crate::models::PlannedItem> {
    if !item.enabled {
        return Vec::new();
    }
    if let Some(cmd) = &item.command {
        if item.use_owner_command || item.paths.is_empty() {
            return vec![crate::models::PlannedItem {
                label: item.title.clone(),
                action: crate::models::RemovalAction::Command(cmd.clone()),
                size_bytes: item.size_bytes,
            }];
        }
    }
    let mut out = Vec::new();
    for p in &item.paths {
        // 计算单项大小以便准确汇总（UI 已预计算总额时按路径分摊由 removal 内部测量）
        out.push(crate::models::PlannedItem {
            label: format!("{}（{}）", item.title, shorten(p)),
            action: crate::models::RemovalAction::Path(p.clone()),
            size_bytes: 0, // 让执行引擎删前实测，避免把多个 path 总额重复算到每一项
        });
    }
    out
}

fn shorten(p: &str) -> String {
    if let Some(rest) = p.strip_prefix(&home_dir().to_string_lossy().into_owned()) {
        format!("~{rest}")
    } else {
        p.to_string()
    }
}

pub fn dev_overview_text(items: &[DevCleanItem]) -> String {
    let total: u64 = items.iter().map(|i| i.size_bytes).sum();
    format!("已发现 {} 项可清理开发数据，当前已统计合计约 {}", items.len(), format_bytes(total))
}

#[allow(dead_code)]
fn _unused(_p: PathBuf) {}
