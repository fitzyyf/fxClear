use cpui::{IconName, Ui};
use fxcore::models::RiskLevel;

pub fn risk_tag(risk: RiskLevel) -> (&'static str, u8) {
    match risk {
        RiskLevel::Safe => (risk.label(), 0),
        RiskLevel::Standard => (risk.label(), 1),
        RiskLevel::Caution => (risk.label(), 2),
        RiskLevel::Sensitive => (risk.label(), 3),
    }
}

pub fn draw_risk_badge(ui: &mut Ui<'_>, risk: RiskLevel) {
    let (label, tone) = risk_tag(risk);
    match tone {
        0 => ui.badge(label).success(),
        1 => ui.badge(label).primary(),
        2 => ui.badge(label).warning(),
        _ => ui.badge(label).danger(),
    };
}

pub fn shorten_home(p: &str) -> String {
    if let Some(h) = std::env::home_dir() {
        let hs = h.to_string_lossy();
        if let Some(rest) = p.strip_prefix(hs.as_ref()) {
            return format!("~{rest}");
        }
    }
    p.to_string()
}

pub fn fallback_icon_name(is_formula: bool) -> IconName {
    if is_formula { IconName::Terminal } else { IconName::Package }
}

pub fn mode_from_index(idx: usize) -> fxcore::models::RemovalMode {
    match idx {
        0 => fxcore::models::RemovalMode::Vault,
        1 => fxcore::models::RemovalMode::Trash,
        _ => fxcore::models::RemovalMode::Permanent,
    }
}

pub fn fmt_time_ago(ts: i64) -> String {
    if ts <= 0 {
        return "时间未知".to_string();
    }
    let now = fxcore::fsutil::now_timestamp();
    let diff = (now - ts).max(0);
    let days = diff / 86400;
    if days == 0 {
        "今天刚动过".to_string()
    } else if days == 1 {
        "昨天动过".to_string()
    } else if days < 30 {
        format!("{days} 天前")
    } else if days < 365 {
        format!("{} 个月前", days / 30)
    } else {
        let years = days / 365;
        format!("{years} 年前")
    }
}
