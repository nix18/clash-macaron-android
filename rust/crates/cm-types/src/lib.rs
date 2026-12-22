pub mod config;
pub mod palette;
pub mod snapshot;

pub use config::{
    clamp_log_max_entries, normalize_log_level, AppConfig, AppLanguage, AppTheme,
    ControledMihomoConfig, DelayTestMethod, OutboundMode, PerAppProxyMode, ProfileConfig,
    ProfileItem, SubscriptionUserInfo, DEFAULT_DELAY_TEST_URL, DEFAULT_LOG_MAX_ENTRIES,
    DEFAULT_UPDATE_CHECK_INTERVAL_HOURS, MAX_LOG_MAX_ENTRIES, MIN_LOG_MAX_ENTRIES,
};
pub use palette::{wcag_contrast_ratio, MacaronAccent, MacaronColor, MacaronPalette};
pub use snapshot::{
    ConnectionView, CoreCommand, DelayTier, InstalledAppInfo, LogEntry, LogLevel, NoticeBanner,
    NoticeTone, ProxyGroupView, ProxyNodeView, RouteHop, RoutePreviewResult, RuleView,
    TrafficPoint, UiSnapshot, UpdateStateView, UpdateStatus, VpnRuntimeState,
};

const REGIONAL_INDICATOR_START: u32 = 0x1F1E6;
const REGIONAL_INDICATOR_END: u32 = 0x1F1FF;

fn regional_indicator_to_ascii(ch: char) -> Option<char> {
    let code = ch as u32;
    if (REGIONAL_INDICATOR_START..=REGIONAL_INDICATOR_END).contains(&code) {
        let offset = (code - REGIONAL_INDICATOR_START) as u8;
        Some((b'A' + offset) as char)
    } else {
        None
    }
}

/// Detects Unicode Regional Indicator flag pairs (`U+1F1E6..=U+1F1FF`), converts the first pair
/// into a 2-letter uppercase ISO badge (e.g. `"🇭🇰 Hong Kong 01"` -> `(Some("HK"), "Hong Kong 01")`),
/// strips flag sequences cleanly without panicking on UTF-8 boundaries, and tidies leftover spaces.
pub fn extract_flag_iso_badge(raw: &str) -> (Option<String>, String) {
    let mut first_badge: Option<String> = None;
    let mut cleaned = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut removed_any = false;

    while let Some(ch) = chars.next() {
        if let Some(a) = regional_indicator_to_ascii(ch) {
            if let Some(&next_ch) = chars.peek() {
                if let Some(b) = regional_indicator_to_ascii(next_ch) {
                    chars.next();
                    if chars.peek() == Some(&'\u{FE0F}') {
                        chars.next();
                    }
                    if first_badge.is_none() {
                        let mut iso = String::with_capacity(2);
                        iso.push(a);
                        iso.push(b);
                        first_badge = Some(iso);
                    }
                    removed_any = true;
                    continue;
                }
            }
        }
        cleaned.push(ch);
    }

    if !removed_any {
        return (None, raw.trim().to_string());
    }

    let mut normalized = String::with_capacity(cleaned.len());
    let mut prev_space = false;
    for ch in cleaned.trim().chars() {
        if ch == ' ' {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
    }
    (first_badge, normalized)
}

/// Human-readable byte formatter (`1.25 GB`, `42.3 MB`, `842.0 KB`, `512 B`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Human-readable throughput formatter (`12.4 MB/s`, `0 B/s`).
pub fn format_speed(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

/// Classifies proxy node latency into semantic tiers for Soft Macaron badges.
pub const fn classify_delay(delay_ms: Option<u32>) -> DelayTier {
    match delay_ms {
        None | Some(0) => DelayTier::Timeout,
        Some(1..=150) => DelayTier::Fast,
        Some(151..=350) => DelayTier::Medium,
        Some(_) => DelayTier::Slow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossless_app_config_and_profile_yaml_round_trip() {
        let raw_app = r#"
theme: dark
language: ja
reduceAnimations: true
perAppMode: allowlist
perAppPackages:
  - com.example.browser
  - com.example.chat
bypassLan: false
ipv6: true
autoConnectOnBoot: true
mixedPort: "7899"
allowLan: true
delayTestUrl: ""
delayTimeoutMs: null
desktopOnlyFlag: true
customNested:
  alpha: 42
"#;
        let cfg: AppConfig = serde_yaml_ng::from_str(raw_app).expect("deserialize AppConfig");
        assert_eq!(cfg.theme, AppTheme::Dark);
        assert_eq!(cfg.language, AppLanguage::Ja);
        assert!(cfg.reduce_animations);
        assert_eq!(cfg.per_app_mode, PerAppProxyMode::Allowlist);
        assert_eq!(cfg.per_app_packages.len(), 2);
        assert!(!cfg.bypass_lan);
        assert!(!cfg.allow_bypass);
        assert_eq!(cfg.update_check_interval_hours, 12);
        assert_eq!(cfg.effective_update_check_interval_hours(), 12);
        assert!(cfg.ignored_update_version.is_empty());
        assert!(cfg.ipv6);
        assert!(cfg.auto_connect_on_boot);
        assert_eq!(cfg.mixed_port, 7899);
        assert!(cfg.allow_lan);
        assert_eq!(cfg.delay_test_url, DEFAULT_DELAY_TEST_URL);

        let trimmed_cfg: AppConfig = serde_yaml_ng::from_str(
            "delayTestUrl: \"  https://cp.cloudflare.com/generate_204  \"\n",
        )
        .expect("deserialize trimmed delayTestUrl");
        assert_eq!(
            trimmed_cfg.delay_test_url,
            "https://cp.cloudflare.com/generate_204"
        );
        assert_eq!(cfg.delay_timeout_ms, 5000);
        assert_eq!(
            cfg.extra.get("desktopOnlyFlag"),
            Some(&serde_yaml_ng::Value::Bool(true))
        );

        let dumped = serde_yaml_ng::to_string(&cfg).expect("serialize AppConfig");
        let reparsed: AppConfig = serde_yaml_ng::from_str(&dumped).expect("reparse AppConfig");
        assert_eq!(cfg, reparsed);

        let raw_profiles = r#"
current: 123456
items:
  - id: 123456
    name: "Airport Main"
    type: remote
    url: "https://example.com/sub"
    updated: "1735000000000"
    extra:
      upload: "1024"
      download: 2048
      total: 10240
      expire: 1893456000
    autoUpdate: true
    customField: "keep-me"
customRootMeta: 99
"#;
        let profiles: ProfileConfig =
            serde_yaml_ng::from_str(raw_profiles).expect("deserialize ProfileConfig");
        assert_eq!(profiles.current.as_deref(), Some("123456"));
        assert_eq!(profiles.items.len(), 1);
        let item = &profiles.items[0];
        assert_eq!(item.id, "123456");
        assert_eq!(item.sub_info.as_ref().map(|s| s.used_bytes()), Some(3072));
        assert_eq!(
            item.extra.get("customField"),
            Some(&serde_yaml_ng::Value::String("keep-me".to_string()))
        );
        let dumped_prof = serde_yaml_ng::to_string(&profiles).expect("serialize ProfileConfig");
        let reparsed_prof: ProfileConfig =
            serde_yaml_ng::from_str(&dumped_prof).expect("reparse ProfileConfig");
        assert_eq!(profiles, reparsed_prof);
    }

    #[test]
    fn desktop_clash_party_app_config_aliases_deserialize_cleanly() {
        let desktop_yaml = r#"
appTheme: light
language: en-US
disableAnimations: true
delayTestTimeout: 3500
siderWidth: 240
"#;
        let cfg: AppConfig = serde_yaml_ng::from_str(desktop_yaml).expect("parse desktop yaml");
        assert_eq!(cfg.theme, AppTheme::Light);
        assert_eq!(cfg.language, AppLanguage::En);
        assert!(cfg.reduce_animations);
        assert_eq!(cfg.delay_timeout_ms, 3500);
        assert!(cfg.extra.contains_key("siderWidth"));
    }

    #[test]
    fn subscription_user_info_header_parsing() {
        let info = SubscriptionUserInfo::parse_header(
            "upload=1048576; download=2097152; total=10485760; expire=1800000000",
        )
        .expect("parse standard header");
        assert_eq!(info.upload, 1_048_576);
        assert_eq!(info.download, 2_097_152);
        assert_eq!(info.total, 10_485_760);
        assert_eq!(info.expire, Some(1_800_000_000));
        assert_eq!(info.used_bytes(), 3_145_728);
        assert!((info.usage_ratio().unwrap() - 0.3).abs() < 1e-4);

        let no_expire = SubscriptionUserInfo::parse_header("UPLOAD=10; DOWNLOAD=20; EXPIRE=0")
            .expect("zero expire maps to None");
        assert_eq!(no_expire.expire, None);
        assert!(SubscriptionUserInfo::parse_header("invalid-garbage").is_none());
    }

    #[test]
    fn flag_iso_badge_extraction_is_utf8_safe() {
        assert_eq!(
            extract_flag_iso_badge("🇭🇰 Hong Kong 01"),
            (Some("HK".to_string()), "Hong Kong 01".to_string())
        );
        assert_eq!(
            extract_flag_iso_badge("  🇯🇵  日本 东京 IEPL  "),
            (Some("JP".to_string()), "日本 东京 IEPL".to_string())
        );
        assert_eq!(
            extract_flag_iso_badge("🇺🇸🇸🇬 Dual Route"),
            (Some("US".to_string()), "Dual Route".to_string())
        );
        assert_eq!(
            extract_flag_iso_badge("Direct Node 🚀"),
            (None, "Direct Node 🚀".to_string())
        );
        assert_eq!(
            extract_flag_iso_badge("🇭🇰"),
            (Some("HK".to_string()), String::new())
        );
        // Lone regional indicator does not panic and does not fabricate an ISO code
        let lone = extract_flag_iso_badge("\u{1F1ED} Test");
        assert_eq!(lone.0, None);
        assert_eq!(lone.1, "\u{1F1ED} Test");
    }

    #[test]
    fn macaron_palettes_meet_wcag_contrast_and_avoid_pure_white() {
        let pure_white = MacaronColor::from_hex(0xFFFFFF);
        assert_ne!(MacaronPalette::LIGHT.bg_canvas, pure_white);
        assert_ne!(MacaronPalette::LIGHT.bg_card, pure_white);
        assert_ne!(MacaronPalette::LIGHT.bg_bar, pure_white);

        for palette in [MacaronPalette::LIGHT, MacaronPalette::DARK] {
            // Primary text on canvas & cards must exceed WCAG AAA (>= 7.0:1)
            assert!(
                wcag_contrast_ratio(palette.text_primary, palette.bg_canvas) >= 7.0,
                "text_primary on bg_canvas failed AAA (dark={})",
                palette.is_dark
            );
            assert!(
                wcag_contrast_ratio(palette.text_primary, palette.bg_card) >= 7.0,
                "text_primary on bg_card failed AAA (dark={})",
                palette.is_dark
            );

            // Secondary text & primary accent button must meet WCAG AA (>= 4.5:1)
            assert!(
                wcag_contrast_ratio(palette.text_secondary, palette.bg_canvas) >= 4.5,
                "text_secondary on bg_canvas failed AA (dark={})",
                palette.is_dark
            );
            assert!(
                wcag_contrast_ratio(palette.text_secondary, palette.bg_card) >= 4.5,
                "text_secondary on bg_card failed AA (dark={})",
                palette.is_dark
            );
            assert!(
                wcag_contrast_ratio(palette.accent_primary_fg, palette.accent_primary) >= 4.5,
                "accent_primary_fg on accent_primary failed AA (dark={})",
                palette.is_dark
            );

            // All 5 semantic Macaron pastel badges must meet WCAG AA (>= 4.5:1)
            for accent in [
                palette.mint,
                palette.sky,
                palette.peach,
                palette.sakura,
                palette.lavender,
            ] {
                assert!(
                    wcag_contrast_ratio(accent.fg, accent.bg) >= 4.5,
                    "semantic accent fg on bg failed AA (dark={}): {:?} on {:?}",
                    palette.is_dark,
                    accent.fg,
                    accent.bg
                );
            }
        }
    }

    #[test]
    fn formatting_and_delay_classification_work() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_speed(1024 * 1024), "1.0 MB/s");

        assert_eq!(classify_delay(None), DelayTier::Timeout);
        assert_eq!(classify_delay(Some(0)), DelayTier::Timeout);
        assert_eq!(classify_delay(Some(48)), DelayTier::Fast);
        assert_eq!(classify_delay(Some(150)), DelayTier::Fast);
        assert_eq!(classify_delay(Some(240)), DelayTier::Medium);
        assert_eq!(classify_delay(Some(600)), DelayTier::Slow);
    }

    #[test]
    fn delay_test_method_and_concurrency_parse_tolerantly() {
        assert_eq!(DelayTestMethod::default(), DelayTestMethod::UrlTest);
        assert_eq!(DelayTestMethod::UrlTest.as_str(), "url-test");
        assert_eq!(DelayTestMethod::Tcping.as_str(), "tcping");
        assert_eq!(DelayTestMethod::Ping.as_str(), "ping");

        for (raw, expected) in [
            ("url-test", DelayTestMethod::UrlTest),
            ("urltest", DelayTestMethod::UrlTest),
            ("url", DelayTestMethod::UrlTest),
            ("http", DelayTestMethod::UrlTest),
            ("tcping", DelayTestMethod::Tcping),
            ("TCP", DelayTestMethod::Tcping),
            ("ping", DelayTestMethod::Ping),
            ("ICMP", DelayTestMethod::Ping),
            ("unknown-mode", DelayTestMethod::UrlTest),
        ] {
            let parsed: DelayTestMethod = serde_yaml_ng::from_str(raw).unwrap();
            assert_eq!(parsed, expected, "raw={raw}");
        }
        let from_null: DelayTestMethod = serde_yaml_ng::from_str("null").unwrap();
        assert_eq!(from_null, DelayTestMethod::UrlTest);

        let default_cfg = AppConfig::default();
        assert_eq!(default_cfg.delay_test_method, DelayTestMethod::UrlTest);
        assert_eq!(default_cfg.delay_test_concurrency, 8);
        assert!(!ControledMihomoConfig::default().tcp_concurrent);

        let yaml_high = "delayTestMethod: tcping\ndelayConcurrency: 99\nkeepExtra: ok\n";
        let cfg_high: AppConfig = serde_yaml_ng::from_str(yaml_high).unwrap();
        assert_eq!(cfg_high.delay_test_method, DelayTestMethod::Tcping);
        assert_eq!(cfg_high.delay_test_concurrency, 32);
        assert_eq!(
            cfg_high.extra.get("keepExtra"),
            Some(&serde_yaml_ng::Value::String("ok".to_string()))
        );

        let yaml_low = "delayTestMethod: icmp\ndelayTestConcurrency: 0\n";
        let cfg_low: AppConfig = serde_yaml_ng::from_str(yaml_low).unwrap();
        assert_eq!(cfg_low.delay_test_method, DelayTestMethod::Ping);
        assert_eq!(cfg_low.delay_test_concurrency, 1);

        let yaml_null = "delayTestMethod: null\ndelayTestConcurrency: null\n";
        let cfg_null: AppConfig = serde_yaml_ng::from_str(yaml_null).unwrap();
        assert_eq!(cfg_null.delay_test_method, DelayTestMethod::UrlTest);
        assert_eq!(cfg_null.delay_test_concurrency, 8);

        let dumped = serde_yaml_ng::to_string(&cfg_high).unwrap();
        let reparsed: AppConfig = serde_yaml_ng::from_str(&dumped).unwrap();
        assert_eq!(cfg_high, reparsed);
    }
}
