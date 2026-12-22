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
        ..Theme::dark().with_font_size(font_size)
    }
}

/// Alma Tundra 同源的浅色混凝土配色（冷调混凝土灰白 + Indigo 结构钢蓝）
pub fn tundra_light_theme(font_size: f32) -> Theme {
    let accent = Color::hex(0x6366F1);
    Theme {
        background: Color::hex(0xF6F7FA),
        foreground: Color::hex(0x1E293B),
        surface: Color::hex(0xFFFFFF),
        muted: Color::hex(0xEEF1F6),
        muted_foreground: Color::hex(0x64748B),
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

pub fn build_theme_pair(cfg: &AppConfig) -> (Theme, Theme) {
    let fs = cfg.font_base_size.clamp(11, 18) as f32;
    match cfg.theme_preset.as_str() {
        "tundra_light" => (tundra_light_theme(fs), tundra_light_theme(fs)),
        "concrete" => (tundra_light_theme(fs), concrete_dark_theme(fs)),
        _ => (tundra_light_theme(fs), tundra_theme(fs)),
    }
}

/// 获取指定预设的默认强调色 hex（用于设置页色卡高亮展示）
#[allow(dead_code)]
pub fn preset_default_accent(preset: &str) -> u32 {
    match preset {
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
        _ => {
            // theme_preset 为 tundra 时默认深色的倾向通过 theme_mode 控制
            ui.set_appearance(cpui::Appearance::Dark);
        }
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
    fonts.cjk_language = Some("zh-CN".to_string());
    fonts
}
