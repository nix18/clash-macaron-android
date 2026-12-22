use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutboundMode {
    #[default]
    Rule,
    Global,
    Direct,
}

impl OutboundMode {
    pub const fn as_api_str(self) -> &'static str {
        match self {
            Self::Rule => "rule",
            Self::Global => "global",
            Self::Direct => "direct",
        }
    }

    pub fn parse_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "global" => Self::Global,
            "direct" => Self::Direct,
            _ => Self::Rule,
        }
    }
}

impl Serialize for OutboundMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_api_str())
    }
}

impl<'de> Deserialize<'de> for OutboundMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "global" => Ok(Self::Global),
            "direct" => Ok(Self::Direct),
            _ => Ok(Self::Rule),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppTheme {
    #[default]
    System,
    Light,
    Dark,
}

impl AppTheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

impl Serialize for AppTheme {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AppTheme {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Ok(Self::Light),
            "dark" => Ok(Self::Dark),
            _ => Ok(Self::System),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppLanguage {
    #[default]
    ZhCn,
    En,
    Ja,
}

impl AppLanguage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::En => "en",
            Self::Ja => "ja",
        }
    }
}

impl Serialize for AppLanguage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AppLanguage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        let lower = raw.trim().to_ascii_lowercase();
        if lower.starts_with("ja") {
            Ok(Self::Ja)
        } else if lower.starts_with("en") {
            Ok(Self::En)
        } else {
            Ok(Self::ZhCn)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PerAppProxyMode {
    #[default]
    All,
    Allowlist,
    Disallowlist,
}

impl PerAppProxyMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Allowlist => "allowlist",
            Self::Disallowlist => "disallowlist",
        }
    }
}

impl Serialize for PerAppProxyMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PerAppProxyMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "allowlist" | "allow" | "include" => Ok(Self::Allowlist),
            "disallowlist" | "disallow" | "exclude" | "bypass" => Ok(Self::Disallowlist),
            _ => Ok(Self::All),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DelayTestMethod {
    #[default]
    UrlTest,
    Tcping,
    Ping,
}

impl DelayTestMethod {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::UrlTest => "url-test",
            Self::Tcping => "tcping",
            Self::Ping => "ping",
        }
    }
}

impl Serialize for DelayTestMethod {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DelayTestMethod {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let opt = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
        let Some(serde_yaml_ng::Value::String(raw)) = opt else {
            return Ok(Self::default());
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "tcping" | "tcp" => Ok(Self::Tcping),
            "ping" | "icmp" => Ok(Self::Ping),
            "url-test" | "urltest" | "url" | "http" => Ok(Self::UrlTest),
            _ => Ok(Self::UrlTest),
        }
    }
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_null_true<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

fn value_to_u64_lossy(val: &serde_yaml_ng::Value) -> Option<u64> {
    match val {
        serde_yaml_ng::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u)
            } else if let Some(i) = n.as_i64() {
                Some(i.max(0) as u64)
            } else if let Some(f) = n.as_f64() {
                (f.is_finite() && f >= 0.0).then_some(f as u64)
            } else {
                None
            }
        }
        serde_yaml_ng::Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f as u64),
        _ => None,
    }
}

fn deserialize_tolerant_u64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u64, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val.as_ref().and_then(value_to_u64_lossy).unwrap_or(0))
}

fn deserialize_tolerant_opt_u64<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val.as_ref().and_then(value_to_u64_lossy).filter(|&v| v > 0))
}

fn deserialize_tolerant_usize<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(0))
}

fn deserialize_flexible_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let val = serde_yaml_ng::Value::deserialize(deserializer)?;
    match val {
        serde_yaml_ng::Value::String(s) => Ok(s),
        serde_yaml_ng::Value::Number(n) => Ok(n.to_string()),
        serde_yaml_ng::Value::Null => Ok(String::new()),
        other => Err(serde::de::Error::custom(format!(
            "invalid id value: {other:?}"
        ))),
    }
}

fn deserialize_opt_flexible_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(serde_yaml_ng::Value::String(s)) => Ok(Some(s)),
        Some(serde_yaml_ng::Value::Number(n)) => Ok(Some(n.to_string())),
        Some(_) => Ok(None),
    }
}

const fn default_true() -> bool {
    true
}

/// Default True URL latency probe target (Google lightweight HTTP 204 endpoint).
pub const DEFAULT_DELAY_TEST_URL: &str = "https://www.gstatic.com/generate_204";

const fn default_mixed_port() -> u16 {
    7890
}

fn default_delay_test_url() -> String {
    DEFAULT_DELAY_TEST_URL.to_string()
}

const fn default_delay_timeout_ms() -> u32 {
    5000
}

const fn default_delay_test_concurrency() -> u16 {
    8
}

pub const DEFAULT_UPDATE_CHECK_INTERVAL_HOURS: u32 = 12;
pub const DEFAULT_LOG_MAX_ENTRIES: u32 = 250;
pub const MIN_LOG_MAX_ENTRIES: u32 = 100;
pub const MAX_LOG_MAX_ENTRIES: u32 = 2000;

pub fn normalize_log_level(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "debug" => "debug",
        "warn" | "warning" => "warning",
        "err" | "error" => "error",
        "silent" => "silent",
        _ => "info",
    }
}

pub fn clamp_log_max_entries(val: u32) -> u32 {
    val.clamp(MIN_LOG_MAX_ENTRIES, MAX_LOG_MAX_ENTRIES)
}

fn default_log_max_entries() -> u32 {
    DEFAULT_LOG_MAX_ENTRIES
}

fn deserialize_log_max_entries<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    let Some(v) = val else {
        return Ok(DEFAULT_LOG_MAX_ENTRIES);
    };
    Ok(value_to_u64_lossy(&v)
        .map(|n| clamp_log_max_entries(n.min(u64::from(MAX_LOG_MAX_ENTRIES)) as u32))
        .unwrap_or(DEFAULT_LOG_MAX_ENTRIES))
}

fn default_update_check_interval_hours() -> u32 {
    DEFAULT_UPDATE_CHECK_INTERVAL_HOURS
}

fn deserialize_update_check_interval_hours<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    let Some(v) = val else {
        return Ok(DEFAULT_UPDATE_CHECK_INTERVAL_HOURS);
    };
    Ok(value_to_u64_lossy(&v)
        .map(|n| n.min(24 * 30) as u32)
        .unwrap_or(DEFAULT_UPDATE_CHECK_INTERVAL_HOURS))
}

fn deserialize_trimmed_string<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .map(|s| s.trim().to_string())
        .unwrap_or_default())
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_profile_type() -> String {
    "remote".to_string()
}

fn deserialize_mixed_port<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    match val {
        None | Some(serde_yaml_ng::Value::Null) => Ok(default_mixed_port()),
        Some(ref v) => Ok(value_to_u64_lossy(v)
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or_else(default_mixed_port)),
    }
}

fn deserialize_delay_test_url<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(default_delay_test_url))
}

fn deserialize_delay_timeout_ms<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .filter(|&v| v > 0)
        .map(|v| v.min(u32::MAX as u64) as u32)
        .unwrap_or_else(default_delay_timeout_ms))
}

fn deserialize_delay_test_concurrency<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let val = Option::<serde_yaml_ng::Value>::deserialize(deserializer)?;
    Ok(val
        .as_ref()
        .and_then(value_to_u64_lossy)
        .map(|v| v.clamp(1, 32) as u16)
        .unwrap_or_else(default_delay_test_concurrency))
}

fn deserialize_log_level<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_log_level))
}

fn deserialize_profile_type<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_profile_type))
}

/// Lossless mobile & desktop-compatible application settings (`config.yaml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default, alias = "appTheme")]
    pub theme: AppTheme,
    #[serde(default)]
    pub language: AppLanguage,
    #[serde(
        default,
        alias = "disableAnimations",
        deserialize_with = "deserialize_null_default"
    )]
    pub reduce_animations: bool,
    #[serde(default)]
    pub per_app_mode: PerAppProxyMode,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub per_app_packages: Vec<String>,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub bypass_lan: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allow_bypass: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ipv6: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub auto_connect_on_boot: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub hide_from_recents: bool,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub auto_check_update: bool,
    #[serde(
        default = "default_update_check_interval_hours",
        deserialize_with = "deserialize_update_check_interval_hours"
    )]
    pub update_check_interval_hours: u32,
    #[serde(default, deserialize_with = "deserialize_trimmed_string")]
    pub ignored_update_version: String,
    #[serde(
        default = "default_mixed_port",
        deserialize_with = "deserialize_mixed_port"
    )]
    pub mixed_port: u16,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allow_lan: bool,
    #[serde(
        default = "default_delay_test_url",
        deserialize_with = "deserialize_delay_test_url"
    )]
    pub delay_test_url: String,
    #[serde(
        default = "default_delay_timeout_ms",
        alias = "delayTestTimeout",
        deserialize_with = "deserialize_delay_timeout_ms"
    )]
    pub delay_timeout_ms: u32,
    #[serde(default)]
    pub delay_test_method: DelayTestMethod,
    #[serde(
        default = "default_delay_test_concurrency",
        alias = "delayConcurrency",
        deserialize_with = "deserialize_delay_test_concurrency"
    )]
    pub delay_test_concurrency: u16,
    #[serde(
        default = "default_log_level",
        alias = "logLevel",
        deserialize_with = "deserialize_log_level"
    )]
    pub log_level: String,
    #[serde(
        default = "default_log_max_entries",
        alias = "logMaxEntries",
        deserialize_with = "deserialize_log_max_entries"
    )]
    pub log_max_entries: u32,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: AppTheme::System,
            language: AppLanguage::ZhCn,
            reduce_animations: false,
            per_app_mode: PerAppProxyMode::All,
            per_app_packages: Vec::new(),
            bypass_lan: true,
            allow_bypass: false,
            ipv6: false,
            auto_connect_on_boot: false,
            hide_from_recents: true,
            auto_check_update: true,
            update_check_interval_hours: DEFAULT_UPDATE_CHECK_INTERVAL_HOURS,
            ignored_update_version: String::new(),
            mixed_port: default_mixed_port(),
            allow_lan: false,
            delay_test_url: default_delay_test_url(),
            delay_timeout_ms: default_delay_timeout_ms(),
            delay_test_method: DelayTestMethod::UrlTest,
            delay_test_concurrency: default_delay_test_concurrency(),
            log_level: default_log_level(),
            log_max_entries: DEFAULT_LOG_MAX_ENTRIES,
            extra: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    /// Returns the effective automatic update check interval in hours (`0` = never check).
    pub fn effective_update_check_interval_hours(&self) -> u32 {
        if !self.auto_check_update || self.update_check_interval_hours == 0 {
            0
        } else {
            self.update_check_interval_hours
        }
    }

    pub fn effective_log_level(&self) -> &'static str {
        normalize_log_level(&self.log_level)
    }

    pub fn effective_log_max_entries(&self) -> usize {
        clamp_log_max_entries(self.log_max_entries) as usize
    }
}

/// Lossless Mihomo controlled settings (`mihomo.yaml`), compatible with desktop Clash Party.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ControledMihomoConfig {
    #[serde(
        default = "default_mixed_port",
        deserialize_with = "deserialize_mixed_port"
    )]
    pub mixed_port: u16,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allow_lan: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ipv6: bool,
    #[serde(default)]
    pub mode: OutboundMode,
    #[serde(
        default = "default_log_level",
        deserialize_with = "deserialize_log_level"
    )]
    pub log_level: String,
    #[serde(default = "default_true", deserialize_with = "deserialize_null_true")]
    pub unified_delay: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tcp_concurrent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_controller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

impl Default for ControledMihomoConfig {
    fn default() -> Self {
        Self {
            mixed_port: default_mixed_port(),
            allow_lan: false,
            ipv6: false,
            mode: OutboundMode::Rule,
            log_level: default_log_level(),
            unified_delay: true,
            tcp_concurrent: false,
            external_controller: None,
            secret: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Subscription quota metadata parsed from the `Subscription-Userinfo` HTTP header.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionUserInfo {
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub upload: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub download: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_u64")]
    pub total: u64,
    #[serde(default, deserialize_with = "deserialize_tolerant_opt_u64")]
    pub expire: Option<u64>,
}

impl SubscriptionUserInfo {
    /// Parses standard Clash `subscription-userinfo` HTTP header:
    /// `upload=1234; download=5678; total=107374182400; expire=1799999999`
    pub fn parse_header(header_val: &str) -> Option<Self> {
        let mut info = Self::default();
        let mut matched_any = false;
        for segment in header_val.split(';') {
            let trimmed = segment.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim().to_ascii_lowercase();
                let parsed_num = v.trim().parse::<u64>().ok().or_else(|| {
                    v.trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|f| f.is_finite() && *f >= 0.0)
                        .map(|f| f as u64)
                });
                let Some(n) = parsed_num else {
                    continue;
                };
                match key.as_str() {
                    "upload" => {
                        info.upload = n;
                        matched_any = true;
                    }
                    "download" => {
                        info.download = n;
                        matched_any = true;
                    }
                    "total" => {
                        info.total = n;
                        matched_any = true;
                    }
                    "expire" => {
                        if n > 0 {
                            info.expire = Some(n);
                        }
                        matched_any = true;
                    }
                    _ => {}
                }
            }
        }
        matched_any.then_some(info)
    }

    pub const fn used_bytes(&self) -> u64 {
        self.upload.saturating_add(self.download)
    }

    pub fn usage_ratio(&self) -> Option<f32> {
        if self.total == 0 {
            return None;
        }
        Some((self.used_bytes() as f64 / self.total as f64).clamp(0.0, 1.0) as f32)
    }
}

/// Lossless profile metadata entry (`profile.yaml` -> `items[]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileItem {
    #[serde(deserialize_with = "deserialize_flexible_id")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub name: String,
    #[serde(
        rename = "type",
        default = "default_profile_type",
        deserialize_with = "deserialize_profile_type"
    )]
    pub profile_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_tolerant_opt_u64"
    )]
    pub updated: Option<u64>,
    #[serde(
        rename = "extra",
        alias = "subInfo",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub sub_info: Option<SubscriptionUserInfo>,
    #[serde(default, deserialize_with = "deserialize_tolerant_usize")]
    pub node_count: usize,
    #[serde(default, deserialize_with = "deserialize_tolerant_usize")]
    pub rule_count: usize,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}

/// Lossless profile registry (`profile.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileConfig {
    #[serde(default, deserialize_with = "deserialize_opt_flexible_id")]
    pub current: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<ProfileItem>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml_ng::Value>,
}
