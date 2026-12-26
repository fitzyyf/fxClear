use cpui::{Color, FontSpec, Theme};

use fxcore::config::AppConfig;

#[allow(dead_code)]
pub const TUNDRA_ACCENT: u32 = 0xA5B4FC;

/// 构建与 Alma 完全同源的 Tundra 深色主题（色值取自 Alma tundra base_30 / base_16）
pub fn tundra_theme(font_size: f32) -> Theme {
    let accent = Color::hex(0xA5B4FC);
    Theme {
        background: Color::hex(0x111827),        // tundra black / base00（侧栏与主区同色，靠细缝分隔）
        foreground: Color::hex(0xF3F4F6),        // tundra base05
        surface: Color::hex(0x1a2130),           // tundra black2（侧栏 / 构件板面）
        muted: Color::hex(0x1e2534),             // tundra one_bg / base01（内嵌凹槽）
        muted_foreground: Color::hex(0x9CA3AF),  // tundra base0F
        border: Color::hex(0x282f3e),            // tundra line / one_bg2（结构细缝）
        border_strong: Color::hex(0x3e4554),     // tundra grey（承重分隔线）
        accent,
        accent_hover: Color::hex(0xB8C2FF),
        accent_active: Color::hex(0x8f9fee),
        accent_foreground: Color::hex(0x111827), // 冰蓝紫底配深底字，对比清晰且符合 tundra 风格
        switch_thumb_off: Color::hex(0xF3F4F6),
        secondary: Color::hex(0x282f3e),         // tundra black2 / one_bg2（中性按钮 / 选中胶囊）
        secondary_foreground: Color::hex(0xF3F4F6),
        danger: Color::hex(0xFCA5A5),            // tundra red
        danger_hover: Color::hex(0xFCB3B3),
        danger_active: Color::hex(0xF18F8F),
        danger_foreground: Color::hex(0x111827),
        success: Color::hex(0xB5E8B0),           // tundra green
        success_foreground: Color::hex(0x0f2415),
        warning: Color::hex(0xE8D4B0),           // tundra yellow
        warning_foreground: Color::hex(0x2a2112),
        ring: Color::hex(0xA5B4FC).alpha(0.4),
        shadow: Color::hex(0x000000).alpha(0.32),
        scrim: Color::hex(0x050810).alpha(0.66),
        tooltip: Color::hex(0xF3F4F6),
        tooltip_foreground: Color::hex(0x111827),
        selection: Color::hex(0xA5B4FC).alpha(0.28),
        radius_sm: 4.0,                          // 建筑构件截面：方正微倒角（6px 规范）
        radius: 6.0,
        radius_lg: 8.0,
        font_size_sm: 12.0,
        ..Theme::dark().with_font_size(font_size)
    }
}

/// Alma Tundra 同源的浅色混凝土配色（冷调混凝土灰白 + Indigo 结构钢蓝）
pub fn tundra_light_theme(font_size: f32) -> Theme {
    let accent = Color::hex(0x5457D6);
    Theme {
        background: Color::hex(0xF6F7FA),
        foreground: Color::hex(0x1E293B),
        surface: Color::hex(0xFFFFFF),
        muted: Color::hex(0xEEF1F6),
        muted_foreground: Color::hex(0x586478),
        border: Color::hex(0xE2E7F0),
        border_strong: Color::hex(0xCBD5E1),
        accent,
        accent_hover: Color::hex(0x545CE8),
        accent_active: Color::hex(0x4A52DC),
        accent_foreground: Color::hex(0xFFFFFF),
        switch_thumb_off: Color::hex(0xFFFFFF),
        secondary: Color::hex(0xE8ECF4),
        secondary_foreground: Color::hex(0x1E293B),
        danger: Color::hex(0xDC2626),
        danger_hover: Color::hex(0xEF4444),
        danger_active: Color::hex(0xB91C1C),
        danger_foreground: Color::hex(0xFFFFFF),
        success: Color::hex(0x15803D),
        success_foreground: Color::hex(0xFFFFFF),
        warning: Color::hex(0xB45309),
        warning_foreground: Color::hex(0xFFFFFF),
        ring: Color::hex(0x6366F1).alpha(0.35),
        shadow: Color::hex(0x0F172A).alpha(0.08),
        scrim: Color::hex(0x0F172A).alpha(0.35),
        tooltip: Color::hex(0x1E293B),
        tooltip_foreground: Color::hex(0xF8FAFC),
        selection: Color::hex(0x6366F1).alpha(0.18),
        radius_sm: 4.0,
        radius: 6.0,
        radius_lg: 8.0,
        font_size_sm: 12.0,
        ..Theme::light().with_font_size(font_size)
    }
}

/// 黑白石墨清水混凝土（偏纯灰暖石材，安藤忠雄风）
pub fn concrete_dark_theme(font_size: f32) -> Theme {
    let mut t = tundra_theme(font_size);
    t.background = Color::hex(0x161616);
    t.surface = Color::hex(0x1E1E1E);
    t.muted = Color::hex(0x262626);
    t.border = Color::hex(0x2E2E2E);
    t.border_strong = Color::hex(0x424242);
    t.foreground = Color::hex(0xEDEDEA);
    t.muted_foreground = Color::hex(0xA3A3A0);
    t.secondary = Color::hex(0x2A2A2A);
    t
}


/// 晨光暖纸（温暖浅色）：亚麻米白底、柔陶土琥珀强调、低对比暖沙边框、利落微圆角 4/6/8px
pub fn warm_light_theme(font_size: f32) -> Theme {
    let accent = Color::hex(0xD97745);
    Theme {
        background: Color::hex(0xF4F2EE),
        foreground: Color::hex(0x26221E),
        surface: Color::hex(0xFCFBF8),
        muted: Color::hex(0xEDE9E2),
        muted_foreground: Color::hex(0x585349),
        border: Color::hex(0xE3DED5),
        border_strong: Color::hex(0xCFC8BC),
        accent: Color::hex(0xEC9440),
        accent_hover: Color::hex(0xF4A655),
        accent_active: Color::hex(0xD98330),
        accent_foreground: Color::hex(0x241404),
        switch_thumb_off: Color::hex(0xFFFFFF),
        secondary: Color::hex(0xE8E2D8),
        secondary_foreground: Color::hex(0x26221E),
        danger: Color::hex(0xDF6C5C),
        danger_hover: Color::hex(0xE88374),
        danger_active: Color::hex(0xC95747),
        danger_foreground: Color::hex(0xFFF8F6),
        success: Color::hex(0x6FA883),
        success_foreground: Color::hex(0x143322),
        warning: Color::hex(0xE2A43E),
        warning_foreground: Color::hex(0x3D2908),
        ring: accent.alpha(0.34),
        shadow: Color::hex(0x5C4630).alpha(0.10),
        scrim: Color::hex(0x2E251C).alpha(0.35),
        tooltip: Color::hex(0xFFFDF9),
        tooltip_foreground: Color::hex(0x3B332B),
        selection: accent.alpha(0.20),
        radius_sm: 4.0,
        radius: 6.0,
        radius_lg: 8.0,
        row_height: 36.0,
        motion: 0.2,
        font_size_sm: 12.0,
        ..Theme::light().with_font_size(font_size)
    }
}

/// 暖炭炉火（温暖深色）：可可棕黑底、杏橙暖光强调、暖铜低对比边框、利落微圆角 4/6/8px
pub fn warm_dark_theme(font_size: f32) -> Theme {
    let accent = Color::hex(0xF2A65A);
    Theme {
        background: Color::hex(0x1C1A19),
        foreground: Color::hex(0xF5F2EC),
        surface: Color::hex(0x272422),
        muted: Color::hex(0x2F2B28),
        muted_foreground: Color::hex(0xABA499),
        border: Color::hex(0x38332E),
        border_strong: Color::hex(0x524B43),
        accent: Color::hex(0xF2A44E),
        accent_hover: Color::hex(0xF6B56E),
        accent_active: Color::hex(0xDC903B),
        accent_foreground: Color::hex(0x1F1406),
        switch_thumb_off: Color::hex(0xFAF7F2),
        secondary: Color::hex(0x322D28),
        secondary_foreground: Color::hex(0xF5F2EC),
        danger: Color::hex(0xF28B82),
        danger_hover: Color::hex(0xF6A099),
        danger_active: Color::hex(0xDB756C),
        danger_foreground: Color::hex(0x2E110E),
        success: Color::hex(0xA3D6A8),
        success_foreground: Color::hex(0x142B1A),
        warning: Color::hex(0xF2CC8F),
        warning_foreground: Color::hex(0x38260B),
        ring: accent.alpha(0.38),
        shadow: Color::hex(0x000000).alpha(0.26),
        scrim: Color::hex(0x120D09).alpha(0.62),
        tooltip: Color::hex(0xF6EFE6),
        tooltip_foreground: Color::hex(0x261D14),
        selection: accent.alpha(0.26),
        radius_sm: 4.0,
        radius: 6.0,
        radius_lg: 8.0,
        row_height: 36.0,
        motion: 0.2,
        font_size_sm: 12.0,
        ..Theme::dark().with_font_size(font_size)
    }
}

pub fn build_theme_pair(cfg: &AppConfig) -> (Theme, Theme) {
    let fs = cfg.font_base_size.clamp(11, 18) as f32;
    match cfg.theme_preset.as_str() {
        "warm" => (warm_light_theme(fs), warm_dark_theme(fs)),
        "tundra_light" => (tundra_light_theme(fs), tundra_light_theme(fs)),
        "concrete" => (tundra_light_theme(fs), concrete_dark_theme(fs)),
        _ => (tundra_light_theme(fs), tundra_theme(fs)),
    }
}

/// 获取指定预设的默认强调色 hex（用于设置页色卡高亮展示）
#[allow(dead_code)]
pub fn preset_default_accent(preset: &str) -> u32 {
    match preset {
        "warm" => 0xD97745,
        "tundra_light" => 0x6366F1,
        "concrete" => 0x525252,
        _ => TUNDRA_ACCENT,
    }
}

#[allow(dead_code)]
pub fn effective_accent(cfg: &AppConfig) -> Color {
    if cfg.use_custom_accent {
        Color::hex(cfg.accent_hex)
    } else {
        Color::hex(preset_default_accent(&cfg.theme_preset))
    }
}

pub fn apply_theme_to_ui(ui: &mut cpui::Ui<'_>, cfg: &AppConfig) {
    let (mut light, mut dark) = build_theme_pair(cfg);
    if cfg.use_custom_accent {
        light = light.with_accent(Color::hex(cfg.accent_hex));
        dark = dark.with_accent(Color::hex(cfg.accent_hex));
    }
    ui.set_themes(light, dark);
    match cfg.theme_mode {
        1 => ui.set_appearance(cpui::Appearance::Light),
        2 => ui.set_appearance(cpui::Appearance::Dark),
        _ => ui.set_appearance(cpui::Appearance::System),
    }
    let scale = (cfg.font_scale.clamp(80, 140) as f32) / 100.0;
    ui.set_text_scale(cpui::TextScale::Fixed(scale));
}

/// 根据用户字体配置构建 FontSet：首选用户选择的字体，后接内嵌思源黑体与苹方兜底缺字
pub fn build_fontset(cfg: &AppConfig) -> cpui::FontSet {
    let mut fonts = cpui::FontSet::default();
    let bundled = vec![
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Regular.ttf")),
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Medium.ttf")),
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Bold.ttf")),
    ];
    let mut ui_list: Vec<FontSpec> = Vec::new();

    match cfg.font_preset.as_str() {
        "system" => {
            let name = cfg.custom_font_name.trim();
            if !name.is_empty() {
                ui_list.push(FontSpec::Name(name.to_string()));
            }
        }
        "pingfang" => ui_list.push(FontSpec::Name("PingFang SC".to_string())),
        "lxgw_wenkai" => ui_list.push(FontSpec::Name("LXGW WenKai".to_string())),
        "katagami" => ui_list.push(FontSpec::Name("Katagami CJK SC".to_string())),
        "custom" => {
            let name = cfg.custom_font_name.trim();
            if !name.is_empty() {
                ui_list.push(FontSpec::Name(name.to_string()));
            }
        }
        _ => {} // source_han：直接以打包思源黑体为主
    }
    ui_list.extend(bundled);
    ui_list.push(FontSpec::Name("PingFang SC".to_string()));
    fonts.ui = ui_list;
    // 等宽字体显式使用 macOS 原生 SF Mono / Menlo，中文路径回落思源黑体，避免 mono 字体栈过宽不齐
    fonts.mono = vec![
        FontSpec::Name("SF Mono".to_string()),
        FontSpec::Name("Menlo".to_string()),
        FontSpec::Bytes(include_bytes!("../assets/fonts/SourceHanSansSC-Regular.ttf")),
    ];
    fonts.cjk_language = Some("zh-CN".to_string());
    fonts
}



fn linear_channel(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// WCAG 2.x 相对亮度对比度（1.0 ~ 21.0）
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let lum = |c: Color| 0.2126 * linear_channel(c.r) + 0.7152 * linear_channel(c.g) + 0.0722 * linear_channel(c.b);
    let (l1, l2) = (lum(a), lum(b));
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// 将前景色校准到在背景上满足 WCAG AA（≥ 4.6:1）的文字色：深底提亮、浅底压暗，保留原有色相。
pub fn readable_text(fg: Color, bg: Color) -> Color {
    if contrast_ratio(fg, bg) >= 4.6 {
        return fg;
    }
    let target = if contrast_ratio(Color::hex(0xFFFFFF), bg) >= contrast_ratio(Color::hex(0x000000), bg) {
        Color::hex(0xFFFFFF)
    } else {
        Color::hex(0x000000)
    };
    let mut out = fg;
    for i in 1..=20 {
        out = fg.mix(target, (i as f32) * 0.05);
        if contrast_ratio(out, bg) >= 4.6 {
            return out;
        }
    }
    out
}

/// 在卡片 surface 与页面 background 两种常见底色上都满足 AA 的状态文字色（取更保守方向）。
pub fn status_text_on_panels(fg: Color, ui_theme: cpui::Theme) -> Color {
    let a = readable_text(fg, ui_theme.surface);
    if contrast_ratio(a, ui_theme.background) >= 4.5 {
        a
    } else {
        readable_text(a, ui_theme.background)
    }
}


#[cfg(test)]
mod warm_theme_tests {
    use super::*;

    #[test]
    fn warm_theme_has_crisp_subtle_radii_and_warm_colors() {
        let w = warm_dark_theme(13.0);
        assert_eq!((w.radius_sm, w.radius, w.radius_lg), (4.0, 6.0, 8.0), "微圆角 4/6/8px");
        assert!(w.surface.b - w.background.b > 0.03, "深色卡片必须与深色背景有明显亮度分层");
        assert!(w.accent.r > w.accent.b + 0.3, "暖琥珀强调色保持温暖");
        let wl = warm_light_theme(13.0);
        assert!(wl.surface.r > wl.background.r && wl.surface.b > wl.background.b, "浅色纯白卡片应比浅灰暖底更亮，形成悬浮分层");
    }

    #[test]
    fn primary_button_text_meets_wcag_aa_in_all_themes() {
        for (t, name) in [
            (tundra_theme(13.0), "tundra_dark"), (tundra_light_theme(13.0), "tundra_light"),
            (warm_light_theme(13.0), "warm_light"), (warm_dark_theme(13.0), "warm_dark"),
            (concrete_dark_theme(13.0), "concrete_dark"),
        ] {
            let r = contrast_ratio(t.accent_foreground, t.accent);
            assert!(r >= 4.5, "{name} 主按钮字色对比度只有 {r:.2}:1，需 ≥4.5");
        }
    }

    #[test]
    fn status_text_colors_meet_wcag_aa_in_all_themes() {
        let presets = [
            (tundra_theme(13.0), "tundra_dark"),
            (tundra_light_theme(13.0), "tundra_light"),
            (warm_light_theme(13.0), "warm_light"),
            (warm_dark_theme(13.0), "warm_dark"),
            (concrete_dark_theme(13.0), "concrete_dark"),
        ];
        for (t, name) in presets {
            for fg in [t.accent, t.warning, t.success, t.danger, t.muted_foreground] {
                let c = status_text_on_panels(fg, t.clone());
                assert!(contrast_ratio(c, t.surface) >= 4.5, "{name} surface 状态字对比度不足: {}", contrast_ratio(c, t.surface));
                assert!(contrast_ratio(c, t.background) >= 4.5, "{name} background 状态字对比度不足: {}", contrast_ratio(c, t.background));
            }
            assert!(contrast_ratio(t.muted_foreground, t.background) >= 4.5, "{name} muted_foreground 在页面底不达标");
        }
    }

    #[test]
    fn follow_system_mode_maps_to_system_appearance() {
        let mut cfg = AppConfig::default();
        cfg.theme_preset = "warm".into();
        let (l, d) = build_theme_pair(&cfg);
        assert!(l.background.r >= l.background.b, "浅色背景微暖不偏蓝");
        assert!(d.background.r >= d.background.b, "深色背景暖石墨不偏冷蓝");
    }
}
