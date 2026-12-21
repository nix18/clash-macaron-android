pub mod controller;
mod controller_ops;
pub mod dirs;
pub mod factory;
pub mod fuzzy;
pub mod geoip;
pub mod ipc;
mod ipc_parse;
mod nfa;
pub mod per_app_presets;
pub mod probe;
pub mod profile;
pub mod route_preview;
pub mod security;
mod sub_convert;
pub mod updater;

pub use controller::{CoreController, VpnBackend};
pub use ipc::{
    generate_ipc_secret, CmStats, IpcEndpoint, MihomoClient, DEFAULT_DELAY_CONCURRENCY,
    MAX_CLOSED_CONNECTIONS, MAX_LOG_ENTRIES, MAX_TRAFFIC_POINTS,
};
pub use per_app_presets::{
    is_china_domestic_app, is_recommended_proxy_app, select_china_bypass_packages,
    select_recommended_proxy_packages,
};
pub use probe::normalize_delay_test_url;
pub use profile::{
    fetch_remote_subscription, import_local_yaml, parse_deep_link_url, FetchedSubscription,
    SubscriptionFetchParams, MAX_SUBSCRIPTION_BYTES,
};
pub use route_preview::{evaluate_route_preview, resolve_outbound_chain, RoutePreviewContext};
pub use security::{compute_file_sha256_hex, parse_sha256_sidecar, verify_triple_sha256};
pub use updater::{
    check_latest_release, detect_target_abi, download_and_verify_apk, is_newer_version,
    is_same_version, parse_semver_triplet, parse_sha256sums_for_asset, ReleaseUpdateInfo,
    APP_CURRENT_VERSION, RELEASES_LATEST_URL,
};
