use crate::config::{AppConfig, OutboundMode, ProfileItem};
use crate::extract_flag_iso_badge;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VpnRuntimeState {
    #[default]
    Stopped,
    Connecting,
    Running,
    Error(String),
}

impl VpnRuntimeState {
    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Connecting | Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DelayTier {
    Fast,
    Medium,
    Slow,
    Timeout,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyNodeView {
    pub name: String,
    pub display_name: String,
    pub region_badge: Option<String>,
    pub proxy_type: String,
    pub alive: bool,
    pub delay_ms: Option<u32>,
    pub udp: bool,
    pub provider_name: Option<String>,
}

impl ProxyNodeView {
    pub fn new(name: impl Into<String>, proxy_type: impl Into<String>) -> Self {
        let raw_name = name.into();
        let (region_badge, stripped) = extract_flag_iso_badge(&raw_name);
        let display_name = if stripped.is_empty() {
            raw_name.clone()
        } else {
            stripped
        };
        Self {
            name: raw_name,
            display_name,
            region_badge,
            proxy_type: proxy_type.into(),
            alive: true,
            delay_ms: None,
            udp: false,
            provider_name: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyGroupView {
    pub name: String,
    pub group_type: String,
    pub now: String,
    pub all: Vec<ProxyNodeView>,
    pub hidden: bool,
    pub testing: bool,
    pub tested_count: usize,
    pub total_test_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleView {
    pub index: usize,
    pub rule_type: String,
    pub payload: String,
    pub proxy: String,
    pub disabled: bool,
    pub hit_count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteHop {
    pub name: String,
    pub hop_type: String,
    pub delay_ms: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutePreviewResult {
    pub query_target: String,
    pub dst_port: u16,
    pub network: String,
    pub outbound_mode: OutboundMode,
    pub matched_rule_index: Option<usize>,
    pub matched_rule_type: String,
    pub matched_rule_payload: String,
    pub hops: Vec<RouteHop>,
    pub final_exit: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionView {
    pub id: String,
    pub host: String,
    pub destination_ip: String,
    pub destination_port: String,
    pub network: String,
    pub conn_type: String,
    pub process: String,
    pub rule: String,
    pub rule_payload: String,
    pub chains: Vec<String>,
    pub upload: u64,
    pub download: u64,
    pub upload_speed: u64,
    pub download_speed: u64,
    pub start: String,
    pub closed: bool,
}

impl ConnectionView {
    pub fn display_target(&self) -> String {
        let host_part = if !self.host.is_empty() {
            self.host.as_str()
        } else {
            self.destination_ip.as_str()
        };
        if self.destination_port.is_empty() {
            host_part.to_string()
        } else {
            format!("{host_part}:{}", self.destination_port)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub enum LogLevel {
    Debug,
    #[default]
    Info,
    Warning,
    Error,
}

impl LogLevel {
    pub fn from_mihomo_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "debug" => Self::Debug,
            "warn" | "warning" => Self::Warning,
            "err" | "error" | "silent" => Self::Error,
            _ => Self::Info,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: String,
    pub level: LogLevel,
    pub payload: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficPoint {
    pub up_bps: u64,
    pub down_bps: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAppInfo {
    pub package_name: String,
    pub label: String,
    pub is_system: bool,
    pub monogram: String,
    pub hue_index: u8,
}

impl InstalledAppInfo {
    /// Builds an [`InstalledAppInfo`] with a UTF-8-safe monogram and deterministic pastel hue index (`0..5`).
    pub fn from_package_and_label(
        package_name: impl Into<String>,
        label: impl Into<String>,
        is_system: bool,
    ) -> Self {
        let package_name = package_name.into();
        let label = label.into();
        let source = if label.trim().is_empty() {
            package_name.as_str()
        } else {
            label.as_str()
        };
        let monogram = source
            .trim()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());
        let hash = package_name.bytes().fold(2166136261u32, |acc, b| {
            acc.wrapping_mul(16777619) ^ u32::from(b)
        });
        Self {
            package_name,
            label,
            is_system,
            monogram,
            hue_index: (hash % 5) as u8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NoticeTone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticeBanner {
    pub id: u64,
    pub tone: NoticeTone,
    pub message: String,
    pub auto_dismiss_secs: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    Available,
    UpToDate,
    Downloading,
    ReadyToInstall,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UpdateStateView {
    pub status: UpdateStatus,
    pub current_version: String,
    pub latest_version: String,
    pub release_notes: String,
    pub asset_name: String,
    pub download_url: String,
    pub sha256_url: Option<String>,
    pub asset_size_bytes: u64,
    pub download_progress_pct: u8,
    pub downloaded_apk_path: Option<String>,
    pub error_message: String,
}

/// Shared UI state snapshot backed by `Arc`-wrapped collections for cheap UI diffing.
#[derive(Debug, Clone)]
pub struct UiSnapshot {
    pub groups_structure_epoch: u64,
    pub delay_update_seq: u64,
    pub vpn_state: VpnRuntimeState,
    pub uptime_secs: u64,
    pub down_bps: u64,
    pub up_bps: u64,
    pub core_memory_bytes: u64,
    pub core_version: String,
    pub profiles: Arc<Vec<ProfileItem>>,
    pub active_profile_id: Option<String>,
    pub groups: Arc<Vec<ProxyGroupView>>,
    pub rules: Arc<Vec<RuleView>>,
    pub connections: Arc<Vec<ConnectionView>>,
    pub logs: Arc<VecDeque<LogEntry>>,
    pub traffic_history: Arc<VecDeque<TrafficPoint>>,
    pub route_preview: Option<RoutePreviewResult>,
    pub installed_apps: Arc<Vec<InstalledAppInfo>>,
    pub active_notice: Option<NoticeBanner>,
    pub app_config: AppConfig,
    pub outbound_mode: OutboundMode,
    pub update_state: UpdateStateView,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            groups_structure_epoch: 0,
            delay_update_seq: 0,
            vpn_state: VpnRuntimeState::Stopped,
            uptime_secs: 0,
            down_bps: 0,
            up_bps: 0,
            core_memory_bytes: 0,
            core_version: String::new(),
            profiles: Arc::new(Vec::new()),
            active_profile_id: None,
            groups: Arc::new(Vec::new()),
            rules: Arc::new(Vec::new()),
            connections: Arc::new(Vec::new()),
            logs: Arc::new(VecDeque::new()),
            traffic_history: Arc::new(VecDeque::new()),
            route_preview: None,
            installed_apps: Arc::new(Vec::new()),
            active_notice: None,
            app_config: AppConfig::default(),
            outbound_mode: OutboundMode::Rule,
            update_state: UpdateStateView {
                current_version: env!("CARGO_PKG_VERSION").to_string(),
                ..UpdateStateView::default()
            },
        }
    }
}

/// Commands dispatched from UI / JNI / Android Quick Settings Tile to `cm-core`.
#[derive(Debug, Clone, PartialEq)]
pub enum CoreCommand {
    StartVpn,
    StopVpn,
    SetMode(OutboundMode),
    SelectProxy {
        group: String,
        node: String,
    },
    TestGroupDelay(String),
    TestNodeDelay {
        group: String,
        node: String,
    },
    AutoSelectBest(String),
    ImportProfileUrl {
        name: String,
        url: String,
    },
    ImportProfileYaml {
        name: String,
        yaml: String,
    },
    ActivateProfile(String),
    RefreshProfile(String),
    DeleteProfile(String),
    EvaluateRoutePreview {
        target: String,
        port: u16,
        network: String,
    },
    ToggleRuleDisabled {
        index: usize,
        disabled: bool,
    },
    CloseConnection(String),
    CloseAllConnections,
    UpdateAppConfig(AppConfig),
    CheckAppUpdate {
        manual: bool,
    },
    IgnoreUpdateVersion(String),
    DownloadAndInstallUpdate,
    RefreshAll,
    DismissNotice,
    Shutdown,
}
