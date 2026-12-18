use cm_types::{
    classify_delay, format_bytes, AppLanguage, AppTheme, DelayTestMethod, DelayTier, LogLevel,
    NoticeTone, OutboundMode, PerAppProxyMode, SubscriptionUserInfo, VpnRuntimeState,
};

pub fn parse_initial_locale(tag: &str) -> AppLanguage {
    let lower = tag.trim().to_ascii_lowercase();
    if lower.starts_with("ja") {
        AppLanguage::Ja
    } else if lower.starts_with("en") {
        AppLanguage::En
    } else {
        AppLanguage::ZhCn
    }
}

pub fn parse_language_code(code: &str) -> AppLanguage {
    parse_initial_locale(code)
}

pub fn next_language(lang: AppLanguage) -> AppLanguage {
    match lang {
        AppLanguage::ZhCn => AppLanguage::En,
        AppLanguage::En => AppLanguage::Ja,
        AppLanguage::Ja => AppLanguage::ZhCn,
    }
}

pub fn theme_to_int(theme: AppTheme) -> i32 {
    match theme {
        AppTheme::System => 0,
        AppTheme::Light => 1,
        AppTheme::Dark => 2,
    }
}

pub fn int_to_theme(code: i32) -> AppTheme {
    match code {
        1 => AppTheme::Light,
        2 => AppTheme::Dark,
        _ => AppTheme::System,
    }
}

pub fn mode_to_int(mode: OutboundMode) -> i32 {
    match mode {
        OutboundMode::Rule => 0,
        OutboundMode::Global => 1,
        OutboundMode::Direct => 2,
    }
}

pub fn int_to_mode(code: i32) -> OutboundMode {
    match code {
        1 => OutboundMode::Global,
        2 => OutboundMode::Direct,
        _ => OutboundMode::Rule,
    }
}

pub fn per_app_mode_to_int(mode: PerAppProxyMode) -> i32 {
    match mode {
        PerAppProxyMode::All => 0,
        PerAppProxyMode::Allowlist => 1,
        PerAppProxyMode::Disallowlist => 2,
    }
}

pub fn int_to_per_app_mode(code: i32) -> PerAppProxyMode {
    match code {
        1 => PerAppProxyMode::Allowlist,
        2 => PerAppProxyMode::Disallowlist,
        _ => PerAppProxyMode::All,
    }
}

pub fn delay_test_method_to_int(method: DelayTestMethod) -> i32 {
    match method {
        DelayTestMethod::UrlTest => 0,
        DelayTestMethod::Tcping => 1,
        DelayTestMethod::Ping => 2,
    }
}

pub fn int_to_delay_test_method(code: i32) -> DelayTestMethod {
    match code {
        1 => DelayTestMethod::Tcping,
        2 => DelayTestMethod::Ping,
        _ => DelayTestMethod::UrlTest,
    }
}

pub fn normalize_delay_concurrency(v: i32) -> u16 {
    v.clamp(1, 32) as u16
}

pub fn vpn_state_to_int_and_label(state: &VpnRuntimeState) -> (i32, &'static str, String) {
    match state {
        VpnRuntimeState::Stopped => (0, "stopped", String::new()),
        VpnRuntimeState::Connecting => (1, "connecting", String::new()),
        VpnRuntimeState::Running => (2, "running", String::new()),
        VpnRuntimeState::Error(msg) => (3, "error", msg.clone()),
    }
}

pub fn notice_tone_to_int(tone: NoticeTone) -> i32 {
    match tone {
        NoticeTone::Info => 0,
        NoticeTone::Success => 1,
        NoticeTone::Warning => 2,
        NoticeTone::Error => 3,
    }
}

pub fn notice_duration_ms(tone: NoticeTone) -> i32 {
    match tone {
        NoticeTone::Error => 12_000,
        NoticeTone::Info | NoticeTone::Success | NoticeTone::Warning => 6_000,
    }
}

pub fn format_uptime(total_secs: u64) -> String {
    let days = total_secs / 86_400;
    let hours = (total_secs % 86_400) / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if days > 0 {
        format!("{days}d {hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{hours:02}:{mins:02}:{secs:02}")
    }
}

pub fn format_delay_ms(delay_ms: Option<u32>, alive: bool) -> (String, i32) {
    if !alive {
        return ("Timeout".to_string(), 3);
    }
    match delay_ms {
        None => ("--".to_string(), 3),
        Some(0) => ("Timeout".to_string(), 3),
        Some(ms) => {
            let tier = match classify_delay(Some(ms)) {
                DelayTier::Fast => 0,
                DelayTier::Medium => 1,
                DelayTier::Slow => 2,
                DelayTier::Timeout => 3,
            };
            (format!("{ms} ms"), tier)
        }
    }
}

pub fn format_profile_meta(node_count: usize, rule_count: usize, lang: AppLanguage) -> String {
    match lang {
        AppLanguage::ZhCn => format!("{node_count} 节点 · {rule_count} 规则"),
        AppLanguage::Ja => format!("{node_count} ノード · {rule_count} ルール"),
        AppLanguage::En => format!("{node_count} nodes · {rule_count} rules"),
    }
}

pub fn format_profile_quota(sub_info: Option<&SubscriptionUserInfo>) -> (String, f32) {
    let Some(info) = sub_info else {
        return (String::new(), -1.0);
    };
    if info.total == 0 && info.used_bytes() == 0 {
        return (String::new(), -1.0);
    }
    let used = format_bytes(info.used_bytes());
    if info.total > 0 {
        let total = format_bytes(info.total);
        let ratio = info.usage_ratio().unwrap_or(0.0);
        (format!("{used} / {total}"), ratio)
    } else {
        (used, -1.0)
    }
}

pub fn rule_type_hue(rule_type: &str) -> i32 {
    let upper = rule_type.to_ascii_uppercase();
    if upper.contains("DOMAIN") {
        1 // Sky
    } else if upper.contains("GEO") || upper.contains("IP-CIDR") || upper.contains("IP") {
        4 // Lavender
    } else if upper.contains("PROCESS") || upper.contains("PORT") {
        2 // Peach
    } else if upper.contains("MATCH") || upper.contains("FINAL") {
        0 // Mint
    } else {
        5 // Muted
    }
}

pub fn log_level_to_code(level: LogLevel) -> i32 {
    match level {
        LogLevel::Debug => 0,
        LogLevel::Info => 1,
        LogLevel::Warning => 2,
        LogLevel::Error => 3,
    }
}

/// Strips Unicode Regional Indicator flag pairs and formats as `"HK · Name"` so no raw flag emoji
/// ever renders as tofu in subsetted CJK/Latin fonts.
pub fn format_display_with_iso(raw: &str) -> String {
    let (badge, cleaned) = cm_types::extract_flag_iso_badge(raw);
    match (badge, cleaned.is_empty()) {
        (Some(iso), false) => format!("{iso} · {cleaned}"),
        (Some(iso), true) => iso,
        (None, false) => cleaned,
        (None, true) => raw.trim().to_string(),
    }
}
