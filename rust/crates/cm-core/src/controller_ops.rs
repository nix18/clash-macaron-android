use crate::controller::SharedState;
use crate::dirs;
use crate::factory;
use crate::ipc::{generate_ipc_secret, DEFAULT_DELAY_CONCURRENCY};
use crate::profile::{self, SubscriptionFetchParams};
use crate::route_preview::{self, RoutePreviewContext};
use anyhow::{Context, Result};
use cm_types::{AppConfig, NoticeTone, OutboundMode, VpnRuntimeState};
use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const DELAY_COALESCE_INTERVAL: Duration = Duration::from_millis(200);

pub(crate) async fn handle_start_vpn(shared: &SharedState) {
    let secret = generate_ipc_secret();
    *shared.ipc_secret.write() = Some(secret.clone());
    shared.snapshot.write().vpn_state = VpnRuntimeState::Connecting;
    shared.notify_ui();

    let compiled_path = match shared.compile_work_config(Some(&secret)) {
        Ok(p) => p,
        Err(err) => {
            shared.snapshot.write().vpn_state = VpnRuntimeState::Error(err.to_string());
            shared.post_notice(
                NoticeTone::Error,
                format!("Config compile failed: {err}"),
                6,
            );
            return;
        }
    };

    if let Some(ref backend) = shared.backend {
        if let Err(err) = backend.start_vpn(&compiled_path, &secret) {
            shared.snapshot.write().vpn_state = VpnRuntimeState::Error(err.to_string());
            shared.post_notice(NoticeTone::Error, format!("Failed to start VPN: {err}"), 6);
        }
        return;
    }

    if let Some(client) = shared.live_client() {
        if client.get_version().await.is_ok() {
            *shared.vpn_started_at.lock() = Some(Instant::now());
            shared.snapshot.write().vpn_state = VpnRuntimeState::Running;
            let _ = shared.sync_live_from_client(&client).await;
        }
    }
}

pub(crate) fn handle_stop_vpn(shared: &SharedState) {
    if let Some(ref backend) = shared.backend {
        match backend.stop_vpn() {
            Ok(()) => {
                // Defer detaching live core and transitioning to `VpnRuntimeState::Stopped`
                // until the platform backend's `VpnStateChanged { running: false }` arrives
                // after `:vpn` finishes `nativeStopTun` + `nativeStopCore`.
                return;
            }
            Err(err) => {
                shared.post_notice(NoticeTone::Warning, format!("Stop VPN warning: {err}"), 4);
            }
        }
    }
    shared.detach_live_core_inner(None);
}

pub(crate) async fn handle_set_mode(shared: &SharedState, mode: OutboundMode) {
    {
        let mut mcfg = shared.mihomo_cfg.lock();
        mcfg.mode = mode;
        let _ = dirs::save_mihomo_config(&shared.data_dir, &mcfg);
    }
    shared.snapshot.write().outbound_mode = mode;
    shared.notify_ui();

    if let Some(client) = shared.live_client() {
        let patch = serde_json::json!({ "mode": mode.as_api_str() });
        if let Err(err) = client.patch_configs(&patch).await {
            shared.post_notice(NoticeTone::Error, format!("Switch mode failed: {err}"), 4);
        } else {
            let _ = shared.sync_live_from_client(&client).await;
        }
    }
}

pub(crate) async fn handle_select_proxy(shared: &SharedState, group: &str, node: &str) {
    if let Some(client) = shared.live_client() {
        if let Err(err) = client.select_proxy(group, node).await {
            shared.post_notice(NoticeTone::Error, format!("Select proxy failed: {err}"), 4);
            return;
        }
    }
    {
        let mut snap = shared.snapshot.write();
        let groups = Arc::make_mut(&mut snap.groups);
        if let Some(g) = groups.iter_mut().find(|g| g.name == group) {
            g.now = node.to_string();
        }
        snap.delay_update_seq = snap.delay_update_seq.saturating_add(1);
    }
    shared.notify_ui();
}

pub(crate) fn spawn_group_delay_test(
    shared: Arc<SharedState>,
    group_name: String,
    handle: &tokio::runtime::Handle,
) {
    let Some(client) = shared.live_client() else {
        shared.post_notice(NoticeTone::Info, "Connect VPN to test live node latency", 3);
        return;
    };

    let (nodes, test_url, timeout_ms) = {
        let snap = shared.snapshot.read();
        let nodes = snap
            .groups
            .iter()
            .find(|g| g.name == group_name)
            .map(|g| g.all.iter().map(|n| n.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        (
            nodes,
            snap.app_config.delay_test_url.clone(),
            snap.app_config.delay_timeout_ms,
        )
    };
    if nodes.is_empty() {
        return;
    }

    let total = nodes.len();
    {
        let mut snap = shared.snapshot.write();
        let groups = Arc::make_mut(&mut snap.groups);
        if let Some(g) = groups.iter_mut().find(|g| g.name == group_name) {
            g.testing = true;
            g.tested_count = 0;
            g.total_test_count = total;
        }
        snap.delay_update_seq = snap.delay_update_seq.saturating_add(1);
    }
    shared.notify_ui();

    handle.spawn(async move {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let probe_client = client.clone();
        let producer = tokio::spawn(async move {
            probe_client
                .test_group_delays_stream(
                    nodes,
                    test_url,
                    timeout_ms,
                    DEFAULT_DELAY_CONCURRENCY,
                    tx,
                )
                .await;
        });

        let mut pending: HashMap<String, Option<u32>> = HashMap::new();
        let mut tested = 0usize;
        let mut flush_tick = tokio::time::interval(DELAY_COALESCE_INTERVAL);
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        flush_tick.tick().await;

        let mut channel_open = true;
        while channel_open {
            tokio::select! {
                item = rx.recv() => {
                    match item {
                        Some((node_name, delay_opt)) => {
                            pending.insert(node_name, delay_opt);
                            tested = tested.saturating_add(1);
                        }
                        None => channel_open = false,
                    }
                }
                _ = flush_tick.tick() => {
                    if !pending.is_empty() {
                        flush_pending_delays(&shared, Some((&group_name, tested, true)), &mut pending);
                    }
                }
            }
        }
        let _ = producer.await;
        flush_pending_delays(&shared, Some((&group_name, tested, false)), &mut pending);
    });
}

fn flush_pending_delays(
    shared: &SharedState,
    group_progress: Option<(&str, usize, bool)>,
    pending: &mut HashMap<String, Option<u32>>,
) {
    {
        let mut snap = shared.snapshot.write();
        let groups = Arc::make_mut(&mut snap.groups);
        for g in groups.iter_mut() {
            if let Some((group_name, tested, still_testing)) = group_progress {
                if g.name == group_name {
                    g.testing = still_testing;
                    g.tested_count = tested;
                }
            }
            for node in &mut g.all {
                if let Some(&delay_opt) = pending.get(&node.name) {
                    node.delay_ms = delay_opt;
                    node.alive = delay_opt.is_some();
                }
            }
        }
        snap.delay_update_seq = snap.delay_update_seq.saturating_add(1);
    }
    pending.clear();
    shared.notify_ui();
}

pub(crate) async fn handle_test_node_delay(shared: &SharedState, _group: &str, node: &str) {
    let Some(client) = shared.live_client() else {
        shared.post_notice(NoticeTone::Info, "Connect VPN to test live node latency", 3);
        return;
    };
    let (test_url, timeout_ms) = {
        let snap = shared.snapshot.read();
        (
            snap.app_config.delay_test_url.clone(),
            snap.app_config.delay_timeout_ms,
        )
    };
    let delay = client
        .test_node_delay(node, &test_url, timeout_ms)
        .await
        .ok();
    let mut one = HashMap::new();
    one.insert(node.to_string(), delay);
    flush_pending_delays(shared, None, &mut one);
}

pub(crate) async fn handle_auto_select_best(shared: &SharedState, group: &str) {
    let best_node = {
        let snap = shared.snapshot.read();
        snap.groups.iter().find(|g| g.name == group).and_then(|g| {
            g.all
                .iter()
                .filter_map(|n| n.delay_ms.filter(|&d| d > 0).map(|d| (d, n.name.clone())))
                .min_by_key(|(d, _)| *d)
                .map(|(_, name)| name)
        })
    };
    match best_node {
        Some(node) => handle_select_proxy(shared, group, &node).await,
        None => shared.post_notice(
            NoticeTone::Info,
            format!("No tested latency data for '{group}' yet"),
            3,
        ),
    }
}

pub(crate) async fn handle_import_yaml(shared: &SharedState, name: &str, yaml: &str) {
    let normalized = match profile::normalize_profile_content(yaml) {
        Ok(n) => n,
        Err(err) => {
            shared.post_notice(NoticeTone::Error, format!("Invalid profile: {err}"), 5);
            return;
        }
    };
    if let Err(err) = shared.stage_validate_profile("staged-import", &normalized) {
        shared.post_notice(NoticeTone::Error, format!("Invalid profile YAML: {err}"), 5);
        return;
    }

    let import_res = {
        let mut pcfg = shared.profile_cfg.lock();
        profile::import_local_yaml(&shared.data_dir, &mut pcfg, name, &normalized)
    };
    match import_res {
        Ok(item) => {
            let is_active = shared.profile_cfg.lock().current.as_deref() == Some(item.id.as_str());
            if is_active {
                shared.refresh_offline_preview();
                reload_live_if_connected(shared).await;
            } else {
                shared.sync_profile_list_to_snapshot();
            }
            shared.post_notice(
                NoticeTone::Success,
                format!("Imported profile '{}'", item.name),
                3,
            );
        }
        Err(err) => shared.post_notice(NoticeTone::Error, format!("Import failed: {err}"), 5),
    }
}

pub(crate) async fn handle_import_url(shared: &SharedState, name: &str, url: &str) {
    let mixed_port = {
        let snap = shared.snapshot.read();
        if snap.vpn_state.is_running() {
            snap.app_config.mixed_port
        } else {
            0
        }
    };
    let params = SubscriptionFetchParams {
        mixed_port,
        ..SubscriptionFetchParams::default()
    };
    let fetched = match profile::fetch_remote_subscription(url, &params).await {
        Ok(f) => f,
        Err(err) => {
            shared.post_notice(NoticeTone::Error, format!("Download failed: {err}"), 5);
            return;
        }
    };
    if let Err(err) = shared.stage_validate_profile("staged-url", &fetched.yaml_content) {
        shared.post_notice(
            NoticeTone::Error,
            format!("Profile validation failed: {err}"),
            5,
        );
        return;
    }

    let persist_res = {
        let mut pcfg = shared.profile_cfg.lock();
        profile::persist_remote_profile(&shared.data_dir, &mut pcfg, name, url, fetched)
    };
    match persist_res {
        Ok(item) => {
            let is_active = shared.profile_cfg.lock().current.as_deref() == Some(item.id.as_str());
            if is_active {
                shared.refresh_offline_preview();
                reload_live_if_connected(shared).await;
            } else {
                shared.sync_profile_list_to_snapshot();
            }
            shared.post_notice(
                NoticeTone::Success,
                format!("Imported subscription '{}'", item.name),
                3,
            );
        }
        Err(err) => shared.post_notice(NoticeTone::Error, format!("Save profile failed: {err}"), 5),
    }
}

pub(crate) async fn handle_activate_profile(shared: &SharedState, id: &str) {
    let safe_id = match dirs::validate_safe_id(id) {
        Ok(s) => s.to_string(),
        Err(err) => {
            shared.post_notice(NoticeTone::Error, err.to_string(), 4);
            return;
        }
    };
    let raw_yaml = match fs::read_to_string(dirs::profile_file_path(&shared.data_dir, &safe_id)) {
        Ok(r) => r,
        Err(err) => {
            shared.post_notice(NoticeTone::Error, format!("Read profile failed: {err}"), 4);
            return;
        }
    };
    if let Err(err) = shared.stage_validate_profile(&safe_id, &raw_yaml) {
        shared.post_notice(
            NoticeTone::Error,
            format!("Profile validation failed: {err}"),
            5,
        );
        return;
    }

    {
        let mut pcfg = shared.profile_cfg.lock();
        if !pcfg.items.iter().any(|p| p.id == safe_id) {
            shared.post_notice(
                NoticeTone::Error,
                format!("Profile '{safe_id}' not found"),
                4,
            );
            return;
        }
        pcfg.current = Some(safe_id);
        let _ = dirs::save_profile_config(&shared.data_dir, &pcfg);
    }

    shared.refresh_offline_preview();
    reload_live_if_connected(shared).await;
}

pub(crate) async fn handle_refresh_profile(shared: &SharedState, id: &str) {
    let target_res: Result<(String, String)> = (|| {
        let safe_id = dirs::validate_safe_id(id)?.to_string();
        let pcfg = shared.profile_cfg.lock();
        let item = pcfg
            .items
            .iter()
            .find(|p| p.id == safe_id)
            .with_context(|| format!("profile '{safe_id}' not found"))?;
        let url = item
            .url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .with_context(|| format!("profile '{}' is local and has no URL", item.name))?;
        Ok((safe_id, url.to_string()))
    })();

    let (safe_id, url) = match target_res {
        Ok(pair) => pair,
        Err(err) => {
            shared.post_notice(NoticeTone::Warning, err.to_string(), 4);
            return;
        }
    };

    let mixed_port = {
        let snap = shared.snapshot.read();
        if snap.vpn_state.is_running() {
            snap.app_config.mixed_port
        } else {
            0
        }
    };
    let fetched = match profile::fetch_remote_subscription(
        &url,
        &SubscriptionFetchParams {
            mixed_port,
            ..SubscriptionFetchParams::default()
        },
    )
    .await
    {
        Ok(f) => f,
        Err(err) => {
            shared.post_notice(NoticeTone::Error, format!("Refresh failed: {err}"), 5);
            return;
        }
    };

    if let Err(err) = shared.stage_validate_profile(&safe_id, &fetched.yaml_content) {
        shared.post_notice(
            NoticeTone::Error,
            format!("Updated subscription failed validation: {err}"),
            5,
        );
        return;
    }

    let (node_count, rule_count) = factory::extract_preview_counts(&fetched.yaml_content);
    if let Err(err) = dirs::atomic_write_str(
        &dirs::profile_file_path(&shared.data_dir, &safe_id),
        &fetched.yaml_content,
    ) {
        shared.post_notice(NoticeTone::Error, format!("Write profile failed: {err}"), 5);
        return;
    }

    let is_active = {
        let mut pcfg = shared.profile_cfg.lock();
        if let Some(item) = pcfg.items.iter_mut().find(|p| p.id == safe_id) {
            item.updated = Some(profile::now_unix_ms());
            item.node_count = node_count;
            item.rule_count = rule_count;
            if fetched.sub_info.is_some() {
                item.sub_info = fetched.sub_info;
            }
        }
        let _ = dirs::save_profile_config(&shared.data_dir, &pcfg);
        pcfg.current.as_deref() == Some(safe_id.as_str())
    };

    if is_active {
        shared.refresh_offline_preview();
        reload_live_if_connected(shared).await;
    } else {
        shared.sync_profile_list_to_snapshot();
    }
    shared.post_notice(NoticeTone::Success, "Subscription refreshed", 3);
}

pub(crate) async fn handle_delete_profile(shared: &SharedState, id: &str) {
    let safe_id = match dirs::validate_safe_id(id) {
        Ok(s) => s.to_string(),
        Err(err) => {
            shared.post_notice(NoticeTone::Error, err.to_string(), 4);
            return;
        }
    };

    let active_changed = {
        let mut pcfg = shared.profile_cfg.lock();
        let before = pcfg.items.len();
        pcfg.items.retain(|p| p.id != safe_id);
        if pcfg.items.len() == before {
            return;
        }
        let was_active = pcfg.current.as_deref() == Some(safe_id.as_str());
        if was_active {
            pcfg.current = pcfg.items.first().map(|p| p.id.clone());
        }
        let _ = dirs::save_profile_config(&shared.data_dir, &pcfg);
        was_active
    };

    let _ = fs::remove_file(dirs::profile_file_path(&shared.data_dir, &safe_id));
    if active_changed {
        shared.refresh_offline_preview();
        reload_live_if_connected(shared).await;
    } else {
        shared.sync_profile_list_to_snapshot();
    }
}

pub(crate) fn handle_route_preview(shared: &SharedState, target: &str, port: u16, network: &str) {
    let (mode, rules, groups) = {
        let snap = shared.snapshot.read();
        (
            snap.outbound_mode,
            Arc::clone(&snap.rules),
            Arc::clone(&snap.groups),
        )
    };
    let ctx = RoutePreviewContext {
        data_dir: Some(shared.data_dir.clone()),
        ..RoutePreviewContext::default()
    };
    let result = route_preview::evaluate_route_preview(
        target,
        if port == 0 { 443 } else { port },
        network,
        mode,
        &rules,
        &groups,
        &ctx,
    );
    shared.snapshot.write().route_preview = Some(result);
    shared.notify_ui();
}

pub(crate) async fn handle_toggle_rule(shared: &SharedState, index: usize, disabled: bool) {
    if let Some(client) = shared.live_client() {
        if let Err(err) = client.set_rule_disabled(index, disabled).await {
            shared.post_notice(NoticeTone::Error, format!("Toggle rule failed: {err}"), 4);
            return;
        }
    }
    {
        let mut snap = shared.snapshot.write();
        let rules = Arc::make_mut(&mut snap.rules);
        if let Some(rule) = rules.iter_mut().find(|r| r.index == index) {
            rule.disabled = disabled;
        }
    }
    shared.notify_ui();
}

pub(crate) async fn handle_close_connection(shared: &SharedState, id: &str) {
    if let Some(client) = shared.live_client() {
        let _ = client.close_connection(id).await;
        if let Ok(conns) = client.get_connections().await {
            let reconciled = shared.conn_tracker.lock().reconcile(conns, Instant::now());
            shared.snapshot.write().connections = Arc::new(reconciled);
            shared.notify_ui();
        }
    }
}

pub(crate) async fn handle_close_all_connections(shared: &SharedState) {
    if let Some(client) = shared.live_client() {
        let _ = client.close_all_connections().await;
        shared.snapshot.write().connections = Arc::new(Vec::new());
        shared.notify_ui();
    }
}

pub(crate) async fn handle_update_app_config(shared: &SharedState, cfg: AppConfig) {
    if let Err(err) = dirs::save_app_config(&shared.data_dir, &cfg) {
        shared.post_notice(NoticeTone::Error, format!("Save settings failed: {err}"), 4);
        return;
    }
    {
        let mut mcfg = shared.mihomo_cfg.lock();
        mcfg.mixed_port = cfg.mixed_port;
        mcfg.allow_lan = cfg.allow_lan;
        mcfg.ipv6 = cfg.ipv6;
        let _ = dirs::save_mihomo_config(&shared.data_dir, &mcfg);
    }
    shared.snapshot.write().app_config = cfg.clone();
    shared.notify_ui();

    if let Some(client) = shared.live_client() {
        let patch = serde_json::json!({
            "mixed-port": cfg.mixed_port,
            "allow-lan": cfg.allow_lan,
            "bind-address": if cfg.allow_lan { "*" } else { "127.0.0.1" },
            "ipv6": cfg.ipv6,
        });
        let _ = client.patch_configs(&patch).await;
    }
}

pub(crate) async fn handle_refresh_all(shared: &SharedState) {
    if let Some(client) = shared.live_client() {
        let _ = shared.sync_live_from_client(&client).await;
    } else {
        shared.refresh_offline_preview();
    }
}

async fn reload_live_if_connected(shared: &SharedState) {
    let Some(client) = shared.live_client() else {
        return;
    };
    let secret = shared.ipc_secret.read().clone();
    if let Ok(path) = shared.compile_work_config(secret.as_deref()) {
        if client.reload_configs(true, &path).await.is_ok() {
            let _ = shared.sync_live_from_client(&client).await;
        }
    }
}
