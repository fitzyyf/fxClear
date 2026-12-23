#![allow(non_snake_case)]

use std::collections::HashSet;
use std::process::Command;
use std::time::Duration;

use objc2::rc::Retained;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSRunningApplication, NSWorkspace};
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSString};

use crate::fsutil;

pub fn is_bundle_installed(bundle_id: &str) -> bool {
    if bundle_id.trim().is_empty() {
        return false;
    }
    let ws = NSWorkspace::sharedWorkspace();
    let s = NSString::from_str(bundle_id);
    ws.URLForApplicationWithBundleIdentifier(&s).is_some()
}

pub fn installed_bundle_ids_map(bundle_ids: &[String]) -> HashSet<String> {
    let ws = NSWorkspace::sharedWorkspace();
    let mut out = HashSet::new();
    for b in bundle_ids {
        let s = NSString::from_str(b);
        if ws.URLForApplicationWithBundleIdentifier(&s).is_some() {
            out.insert(b.clone());
        }
    }
    out
}

pub fn running_bundle_ids() -> HashSet<String> {
    let ws = NSWorkspace::sharedWorkspace();
    let apps = ws.runningApplications();
    let mut out = HashSet::new();
    for app in apps.iter() {
        if let Some(bid) = app.bundleIdentifier() {
            out.insert(bid.to_string());
        }
    }
    out
}

pub fn terminate_running_app(bundle_id: &str, app_path: &str) {
    let mut pids = HashSet::new();
    if !bundle_id.is_empty() {
        let apps: Retained<objc2_foundation::NSArray<NSRunningApplication>> =
            NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(bundle_id));
        for app in apps.iter() {
            let pid = app.processIdentifier();
            if pid > 0 && pid != std::process::id() as i32 {
                app.terminate();
                pids.insert(pid);
            }
        }
    }

    // 对命令行中包含该 .app 内部路径的 Helper 进程也发 SIGTERM
    if app_path.ends_with(".app") {
        let pattern = format!("{}/", app_path);
        let res = fsutil::run_process("/usr/bin/pgrep", &["-f", &pattern], 5);
        if res.ok() {
            for line in res.stdout.lines() {
                if let Ok(pid) = line.trim().parse::<i32>() {
                    if pid > 0 && pid != std::process::id() as i32 {
                        unsafe { libc::kill(pid, libc::SIGTERM) };
                        pids.insert(pid);
                    }
                }
            }
        }
    }

    if pids.is_empty() {
        return;
    }

    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(2500) {
        let alive = pids.iter().any(|&pid| unsafe { libc::kill(pid, 0) } == 0);
        if !alive {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    for &pid in &pids {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    std::thread::sleep(Duration::from_millis(150));
}

pub fn app_icon_png(path: &str) -> Option<Vec<u8>> {
    let ws = NSWorkspace::sharedWorkspace();
    let icon: Retained<NSImage> = ws.iconForFile(&NSString::from_str(path));
    let tiff = icon.TIFFRepresentation()?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::<_, AnyObject>::new())
    }?;
    Some(png.to_vec())
}

/// 直接离屏绘制为 64×64 RGBA 字节（供 CPUI Bitmap::from_rgba 使用，不依赖 PNG 编解码）
pub fn app_icon_rgba(path: &str) -> Option<(u32, u32, Vec<u8>)> {
    use objc2::{class, msg_send};
    use objc2_app_kit::{NSCalibratedRGBColorSpace, NSWorkspace};

    const S: isize = 64;
    let ws = NSWorkspace::sharedWorkspace();
    let icon = ws.iconForFile(&NSString::from_str(path));
    unsafe {
        let rep: objc2::rc::Retained<AnyObject> = msg_send![
            msg_send![class!(NSBitmapImageRep), alloc],
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
            pixelsWide: S,
            pixelsHigh: S,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: NSCalibratedRGBColorSpace,
            bytesPerRow: 0isize,
            bitsPerPixel: 0isize
        ];
        let ctx: *mut AnyObject = msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: &*rep];
        if ctx.is_null() {
            return None;
        }
        let prev: *mut AnyObject = msg_send![class!(NSGraphicsContext), currentContext];
        let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: ctx];
        let rect = objc2_foundation::NSRect {
            origin: objc2_foundation::NSPoint { x: 0.0, y: 0.0 },
            size: objc2_foundation::NSSize { width: S as f64, height: S as f64 },
        };
        let _: () = msg_send![&*icon, drawInRect: rect];
        let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: prev];

        let data: *mut u8 = msg_send![&*rep, bitmapData];
        if data.is_null() {
            return None;
        }
        let bpr: isize = msg_send![&*rep, bytesPerRow];
        let mut out = vec![0u8; (S * S * 4) as usize];
        for y in 0..S {
            let src_row = data.offset(y * bpr);
            for x in 0..S {
                let px = src_row.offset(x * 4);
                let r = *px;
                let g = *px.add(1);
                let b = *px.add(2);
                let a = *px.add(3);
                let (or, og, ob) = if a > 0 && a < 255 {
                    let af = a as u32;
                    (
                        ((r as u32 * 255 + af / 2) / af).min(255) as u8,
                        ((g as u32 * 255 + af / 2) / af).min(255) as u8,
                        ((b as u32 * 255 + af / 2) / af).min(255) as u8,
                    )
                } else {
                    (r, g, b)
                };
                let dst = (y * S * 4 + x * 4) as usize;
                out[dst] = or;
                out[dst + 1] = og;
                out[dst + 2] = ob;
                out[dst + 3] = a;
            }
        }
        Some((64, 64, out))
    }
}

pub fn reveal_in_finder(path: &str) {
    let _ = Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
}

pub fn open_in_finder(path: &str) {
    let _ = Command::new("/usr/bin/open").arg(path).spawn();
}

/// 苹果官方 System Settings 隐私面板准确跳转前缀（在 macOS 13+ ~ 27 实测有效，旧前缀 com.apple.preference.security 会丢失子页面锚点只跳首页）
pub fn open_privacy_pane(anchor: &str) -> Result<(), String> {
    // 严格校验 anchor 只允许字母数字与下划线，防止命令参数注入
    if anchor.is_empty() || !anchor.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("非法的权限面板标识".into());
    }
    let url = format!("x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?{anchor}");
    let r = fsutil::run_process("/usr/bin/open", &[url.as_str()], 8);
    if r.ok() {
        Ok(())
    } else {
        // 兜底尝试老前缀
        let fallback = format!("x-apple.systempreferences:com.apple.preference.security?{anchor}");
        let r2 = fsutil::run_process("/usr/bin/open", &[fallback.as_str()], 8);
        if r2.ok() { Ok(()) } else { Err(format!("无法打开系统设置面板: {}", r.stderr.trim())) }
    }
}

pub fn open_app_management_settings() {
    let _ = open_privacy_pane("Privacy_AppBundles");
}

pub fn open_full_disk_access_settings() {
    let _ = open_privacy_pane("Privacy_AllFiles");
}

/// 常用系统隐私权限面板直达列表（锚点全部来自 macOS SecurityPrivacyIntentsExtension 官方字符串）
pub fn privacy_quick_links() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("完全磁盘访问", "Privacy_AllFiles", "扫描系统保护目录与隐私库所需"),
        ("App 管理", "Privacy_AppBundles", "允许卸载器移动/删除其他应用本体"),
        ("辅助功能", "Privacy_Accessibility", "模拟键盘鼠标与窗口辅助控制"),
        ("屏幕录制", "Privacy_ScreenCapture", "屏幕截图与录屏权限"),
        ("自动化", "Privacy_Automation", "控制其他 App（AppleScript 自动化）"),
        ("麦克风", "Privacy_Microphone", "语音输入与录音权限"),
        ("摄像头", "Privacy_Camera", "相机访问权限"),
        ("输入监听", "Privacy_ListenEvent", "全局键盘快捷键监听"),
        ("文件与文件夹", "Privacy_FilesAndFolders", "桌面/文稿/下载目录单独授权"),
        ("开发者工具", "Privacy_DevTools", "终端与开发工具附加权限"),
    ]
}
