pub mod controller;
mod controller_ops;
pub mod dirs;
pub mod factory;
pub mod fuzzy;
pub mod geoip;
pub mod ipc;
mod ipc_parse;
mod nfa;
pub mod profile;
pub mod route_preview;
pub mod security;
mod sub_convert;

pub use controller::{CoreController, VpnBackend};
pub use ipc::{
    generate_ipc_secret, IpcEndpoint, MihomoClient, DEFAULT_DELAY_CONCURRENCY,
    MAX_CLOSED_CONNECTIONS, MAX_LOG_ENTRIES, MAX_TRAFFIC_POINTS,
};
pub use profile::{
    fetch_remote_subscription, import_local_yaml, parse_deep_link_url, FetchedSubscription,
    SubscriptionFetchParams, MAX_SUBSCRIPTION_BYTES,
};
pub use route_preview::{evaluate_route_preview, resolve_outbound_chain, RoutePreviewContext};
pub use security::{compute_file_sha256_hex, parse_sha256_sidecar, verify_triple_sha256};
