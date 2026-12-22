use crate::controller::SharedState;
use crate::dirs;
use crate::factory;
use crate::ipc::{generate_ipc_secret, MihomoClient};
use crate::probe::{parse_host_port, probe_icmp_delay_ms, probe_tcp_delay_ms};
use crate::profile::{self, SubscriptionFetchParams};
use crate::route_preview::{self, RoutePreviewContext};
use anyhow::{Context, Result};
use cm_types::{
    AppConfig, DelayTestMethod, NoticeTone, OutboundMode, ProxyGroupView, VpnRuntimeState,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Semaphore};

const DELAY_COALESCE_INTERVAL: Duration = Duration::from_millis(200);

pub(crate) async fn handle_start_vpn(shared: &SharedState) {
    let secret = generate_ipc_secret();
    *shared.ipc_secret.write() = Some(secret.clone());
    shared
        .pending_apply_saved_selections
        .store(true, Ordering::Release);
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
    } else {
        shared
            .pending_apply_saved_selections
            .store(true, Ordering::Release);
    }
    shared.record_selected_node(group, node);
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

fn parse_default_direct_target(test_url: &str) -> (String, u16) {
    if let Ok(parsed) = url::Url::parse(test_url.trim()) {
        if let Some(host) = parsed.host_str() {
            let port = parsed.port_or_known_default().unwrap_or(80);
            return (host.to_string(), port);
        }
    }
    ("www.gstatic.com".to_string(), 443)
}

fn resolve_probe_target(
    node_name: &str,
    endpoints: &HashMap<String, (String, u16)>,
    groups: &[ProxyGroupView],
    direct_target: &(String, u16),
    depth: usize,
) -> Option<(String, u16)> {
    if depth > 4 {
        return None;
    }
    if let Some(ep) = endpoints.get(node_name) {
        return Some(ep.clone());
    }
    if node_name.eq_ignore_ascii_case("DIRECT") {
        return Some(direct_target.clone());
    }
    if node_name.eq_ignore_ascii_case("REJECT") || node_name.eq_ignore_ascii_case("REJECT-DROP") {
        return None;
    }
    if let Some(sub_group) = groups.iter().find(|g| g.name == node_name) {
        if !sub_group.now.is_empty() && sub_group.now != node_name {
            if let Some(ep) =
                resolve_probe_target(&sub_group.now, endpoints, groups, direct_target, depth + 1)
            {
                return Some(ep);
            }
        }
        for member in &sub_group.all {
            if member.name == node_name {
                continue;
            }
            if let Some(ep) =
                resolve_probe_target(&member.name, endpoints, groups, direct_target, depth + 1)
            {
                return Some(ep);
            }
        }
    }
    None
}

async fn collect_merged_endpoints(
    shared: &SharedState,
    live_client: Option<&MihomoClient>,
) -> HashMap<String, (String, u16)> {
    let mut endpoints = shared
        .active_profile_raw_yaml()
        .map(|raw| factory::extract_proxy_endpoints_from_yaml(&raw))
        .unwrap_or_default();
    if let Some(client) = live_client {
        if let Ok(live_addrs) = client.get_proxy_addrs().await {
            for (name, raw_addr) in live_addrs {
                if let Some((host, port)) = parse_host_port(&raw_addr) {
                    endpoints.insert(name, (host, port));
                }
            }
        }
    }
    endpoints
}

pub(crate) fn spawn_group_delay_test(
    shared: Arc<SharedState>,
    group_name: String,
    handle: &tokio::runtime::Handle,
) {
    let live_client = shared.live_client();

    let (raw_nodes, groups_snapshot, test_url, timeout_ms, method, concurrency, prefer_ipv6) = {
        let snap = shared.snapshot.read();
        let nodes = snap
            .groups
            .iter()
            .find(|g| g.name == group_name)
            .map(|g| g.all.iter().map(|n| n.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        (
            nodes,
            Arc::clone(&snap.groups),
            snap.app_config.delay_test_url.clone(),
            snap.app_config.delay_timeout_ms,
            snap.app_config.delay_test_method,
            usize::from(snap.app_config.delay_test_concurrency).clamp(1, 32),
            snap.app_config.ipv6,
        )
    };
    let mut seen = HashSet::with_capacity(raw_nodes.len());
    let nodes: Vec<String> = raw_nodes
        .into_iter()
        .filter(|name| seen.insert(name.clone()))
        .collect();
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
        let producer = match (method, live_client) {
            (DelayTestMethod::UrlTest, Some(probe_client)) => tokio::spawn(async move {
                probe_client
                    .test_group_delays_stream(nodes, test_url, timeout_ms, concurrency, tx)
                    .await;
            }),
            (_, maybe_client) => {
                let probe_shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    let endpoints =
                        collect_merged_endpoints(&probe_shared, maybe_client.as_ref()).await;
                    let direct_target = parse_default_direct_target(&test_url);
                    let sem = Arc::new(Semaphore::new(concurrency));
                    let mut set = tokio::task::JoinSet::new();
                    for node in nodes {
                        let target = resolve_probe_target(
                            &node,
                            &endpoints,
                            &groups_snapshot,
                            &direct_target,
                            0,
                        );
                        let sem_ref = Arc::clone(&sem);
                        set.spawn(async move {
                            let Ok(_permit) = sem_ref.acquire_owned().await else {
                                return (node, None);
                            };
                            let delay = match target {
                                Some((host, _)) if method == DelayTestMethod::Ping => {
                                    probe_icmp_delay_ms(&host, timeout_ms, prefer_ipv6).await
                                }
                                Some((host, port)) => {
                                    probe_tcp_delay_ms(&host, port, timeout_ms, prefer_ipv6).await
                                }
                                None => None,
                            };
                            (node, delay)
                        });
                    }
                    while let Some(joined) = set.join_next().await {
                        if let Ok(pair) = joined {
                            if tx.send(pair).is_err() {
                                set.abort_all();
                                break;
                            }
                        }
                    }
                })
            }
        };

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
    let persist = match group_progress {
        None => true,
        Some((_, _, still_testing)) => !still_testing,
    };
    shared.record_tested_delays(pending, persist);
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

pub(crate) fn spawn_test_node_delay(
    shared: Arc<SharedState>,
    _group: String,
    node: String,
    handle: &tokio::runtime::Handle,
) {
    handle.spawn(async move {
        let Ok(_permit) = Arc::clone(&shared.single_probe_sem).acquire_owned().await else {
            return;
        };
        let (test_url, timeout_ms, method, prefer_ipv6, groups_snapshot) = {
            let snap = shared.snapshot.read();
            (
                snap.app_config.delay_test_url.clone(),
                snap.app_config.delay_timeout_ms,
                snap.app_config.delay_test_method,
                snap.app_config.ipv6,
                Arc::clone(&snap.groups),
            )
        };
        let live_client = shared.live_client();
        let delay = match (method, live_client) {
            (DelayTestMethod::UrlTest, Some(client)) => client
                .test_node_delay(&node, &test_url, timeout_ms)
                .await
                .ok(),
            (_, maybe_client) => {
                let endpoints = collect_merged_endpoints(&shared, maybe_client.as_ref()).await;
                let direct_target = parse_default_direct_target(&test_url);
                match resolve_probe_target(&node, &endpoints, &groups_snapshot, &direct_target, 0) {
                    Some((host, _)) if method == DelayTestMethod::Ping => {
                        probe_icmp_delay_ms(&host, timeout_ms, prefer_ipv6).await
                    }
                    Some((host, port)) => {
                        probe_tcp_delay_ms(&host, port, timeout_ms, prefer_ipv6).await
                    }
                    None => None,
                }
            }
        };
        let mut one = HashMap::new();
        one.insert(node, delay);
        flush_pending_delays(&shared, None, &mut one);
    });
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
            let active_count = reconciled.iter().filter(|c| !c.closed).count();
            shared
                .active_conn_count
                .store(active_count, Ordering::Relaxed);
            shared.snapshot.write().connections = Arc::new(reconciled);
            shared.notify_ui();
        }
    }
}

pub(crate) async fn handle_close_all_connections(shared: &SharedState) {
    if let Some(client) = shared.live_client() {
        let _ = client.close_all_connections().await;
        shared.active_conn_count.store(0, Ordering::Relaxed);
        shared.snapshot.write().connections = Arc::new(Vec::new());
        shared.notify_ui();
    }
}

pub(crate) async fn handle_update_app_config(shared: &SharedState, mut cfg: AppConfig) {
    let trimmed_url = cfg.delay_test_url.trim();
    if trimmed_url.is_empty() {
        cfg.delay_test_url = cm_types::DEFAULT_DELAY_TEST_URL.to_string();
    } else if trimmed_url.len() != cfg.delay_test_url.len() {
        cfg.delay_test_url = trimmed_url.to_string();
    }
    cfg.log_level = cm_types::normalize_log_level(&cfg.log_level).to_string();
    cfg.log_max_entries = cm_types::clamp_log_max_entries(cfg.log_max_entries);
    if let Err(err) = dirs::save_app_config(&shared.data_dir, &cfg) {
        shared.post_notice(NoticeTone::Error, format!("Save settings failed: {err}"), 4);
        return;
    }
    {
        let mut mcfg = shared.mihomo_cfg.lock();
        mcfg.mixed_port = cfg.mixed_port;
        mcfg.allow_lan = cfg.allow_lan;
        mcfg.ipv6 = cfg.ipv6;
        mcfg.log_level = cfg.log_level.clone();
        let _ = dirs::save_mihomo_config(&shared.data_dir, &mcfg);
    }
    let schedule_changed = {
        let prev = &shared.snapshot.read().app_config;
        prev.effective_update_check_interval_hours() != cfg.effective_update_check_interval_hours()
    };
    {
        let mut snap = shared.snapshot.write();
        let max_logs = cfg.effective_log_max_entries();
        if snap.logs.len() > max_logs {
            let logs = Arc::make_mut(&mut snap.logs);
            let drop_n = logs.len() - max_logs;
            logs.drain(0..drop_n);
        }
        snap.app_config = cfg.clone();
    }
    shared.notify_ui();
    if schedule_changed {
        shared.update_schedule_wake.notify_one();
    }

    if let Some(client) = shared.live_client() {
        let patch = serde_json::json!({
            "mixed-port": cfg.mixed_port,
            "allow-lan": cfg.allow_lan,
            "bind-address": if cfg.allow_lan { "*" } else { "127.0.0.1" },
            "ipv6": cfg.ipv6,
            "log-level": cfg.log_level,
            "log-max-entries": cfg.log_max_entries,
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

pub(crate) fn spawn_check_app_update(
    shared: Arc<SharedState>,
    manual: bool,
    handle: &tokio::runtime::Handle,
) {
    if shared
        .update_busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    if manual {
        {
            let mut snap = shared.snapshot.write();
            snap.update_state.status = cm_types::UpdateStatus::Checking;
            snap.update_state.error_message.clear();
        }
        shared.notify_ui();
    }

    handle.spawn(async move {
        let mixed_port = {
            let snap = shared.snapshot.read();
            if snap.vpn_state.is_running() {
                snap.app_config.mixed_port
            } else {
                0
            }
        };
        let abi_override = shared.backend.as_ref().and_then(|b| b.primary_abi());
        let abi = crate::updater::detect_target_abi(abi_override.as_deref());

        let result = crate::updater::check_latest_release(
            crate::updater::RELEASES_LATEST_URL,
            crate::updater::APP_CURRENT_VERSION,
            abi,
            mixed_port,
        )
        .await;

        let _ = dirs::save_last_update_check_secs(&shared.data_dir, profile::now_unix_secs());

        match result {
            Ok(info) => {
                let ignored_in_cfg = shared
                    .snapshot
                    .read()
                    .app_config
                    .ignored_update_version
                    .clone();
                let ignored_in_file = dirs::load_ignored_update_version(&shared.data_dir);
                let is_ignored =
                    crate::updater::is_same_version(&info.latest_version, &ignored_in_cfg)
                        || crate::updater::is_same_version(&info.latest_version, &ignored_in_file);
                let mut notice: Option<(NoticeTone, String, u32)> = None;
                let mut notify_os: Option<(String, String)> = None;
                let mut cancel_os = false;
                {
                    let mut snap = shared.snapshot.write();
                    snap.update_state.current_version = info.current_version.clone();
                    snap.update_state.latest_version = info.latest_version.clone();
                    snap.update_state.release_notes = info.release_notes;
                    snap.update_state.asset_name = info.asset_name;
                    snap.update_state.download_url = info.download_url;
                    snap.update_state.sha256_url = info.sha256_url;
                    snap.update_state.asset_size_bytes = info.asset_size_bytes;
                    snap.update_state.download_progress_pct = 0;
                    snap.update_state.downloaded_apk_path = None;
                    snap.update_state.error_message.clear();

                    if info.is_newer && !manual && is_ignored {
                        snap.update_state.status = cm_types::UpdateStatus::Idle;
                        cancel_os = true;
                    } else if info.is_newer {
                        snap.update_state.status = cm_types::UpdateStatus::Available;
                        let size_text = if info.asset_size_bytes > 0 {
                            format!("{:.1} MB", info.asset_size_bytes as f64 / (1024.0 * 1024.0))
                        } else {
                            String::new()
                        };
                        if !manual || !is_ignored {
                            notify_os = Some((info.latest_version.clone(), size_text));
                        }
                        notice = Some((
                            NoticeTone::Info,
                            format!(
                                "New version {} available — open Settings to update",
                                info.latest_version
                            ),
                            6,
                        ));
                    } else {
                        snap.update_state.status = cm_types::UpdateStatus::UpToDate;
                        cancel_os = true;
                        if manual {
                            notice = Some((
                                NoticeTone::Success,
                                format!("Already up to date (v{})", info.current_version),
                                4,
                            ));
                        }
                    }
                }
                if let Some(ref backend) = shared.backend {
                    if let Some((ver, size_text)) = notify_os {
                        backend.show_update_notification(&ver, &size_text);
                    } else if cancel_os {
                        backend.cancel_update_notification();
                    }
                }
                if let Some((tone, msg, secs)) = notice {
                    shared.post_notice(tone, msg, secs);
                } else {
                    shared.notify_ui();
                }
            }
            Err(err) => {
                if manual {
                    let msg = format!("Update check failed: {err}");
                    {
                        let mut snap = shared.snapshot.write();
                        snap.update_state.status = cm_types::UpdateStatus::Error;
                        snap.update_state.error_message = msg.clone();
                    }
                    shared.post_notice(NoticeTone::Error, msg, 5);
                } else {
                    tracing::debug!(%err, "silent background update check failed");
                }
            }
        }

        shared.update_busy.store(false, Ordering::Release);
    });
}

pub(crate) fn handle_ignore_update_version(shared: &SharedState, version: &str) {
    let target = {
        let trimmed = version.trim();
        if !trimmed.is_empty() {
            trimmed.to_string()
        } else {
            shared.snapshot.read().update_state.latest_version.clone()
        }
    };
    let clean = target.trim().to_string();
    if clean.is_empty() {
        return;
    }
    let _ = dirs::save_ignored_update_version(&shared.data_dir, &clean);
    let mut cancelled_current = false;
    {
        let mut cfg = shared.snapshot.read().app_config.clone();
        cfg.ignored_update_version = clean.clone();
        let _ = dirs::save_app_config(&shared.data_dir, &cfg);
        let mut snap = shared.snapshot.write();
        snap.app_config = cfg;
        if snap.update_state.latest_version.trim().is_empty()
            || crate::updater::is_same_version(&snap.update_state.latest_version, &clean)
        {
            if snap.update_state.status == cm_types::UpdateStatus::Available {
                snap.update_state.status = cm_types::UpdateStatus::Idle;
            }
            cancelled_current = true;
        }
    }
    if cancelled_current {
        if let Some(ref backend) = shared.backend {
            backend.cancel_update_notification();
        }
    }
    shared.notify_ui();
}

pub(crate) fn spawn_download_and_install_update(
    shared: Arc<SharedState>,
    handle: &tokio::runtime::Handle,
) {
    // If we already verified and downloaded this exact APK, re-invoke the installer directly.
    let existing_ready = {
        let snap = shared.snapshot.read();
        if snap.update_state.status == cm_types::UpdateStatus::ReadyToInstall {
            snap.update_state
                .downloaded_apk_path
                .as_ref()
                .map(std::path::PathBuf::from)
                .filter(|p| p.is_file())
        } else {
            None
        }
    };
    if let Some(apk_path) = existing_ready {
        trigger_apk_installer(&shared, &apk_path);
        return;
    }

    if shared
        .update_busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let (download_url, sha256_url, asset_name, expected_size, mixed_port) = {
        let mut snap = shared.snapshot.write();
        if snap.update_state.download_url.trim().is_empty() {
            shared.update_busy.store(false, Ordering::Release);
            return;
        }
        snap.update_state.status = cm_types::UpdateStatus::Downloading;
        snap.update_state.download_progress_pct = 0;
        snap.update_state.error_message.clear();
        let port = if snap.vpn_state.is_running() {
            snap.app_config.mixed_port
        } else {
            0
        };
        (
            snap.update_state.download_url.clone(),
            snap.update_state.sha256_url.clone(),
            snap.update_state.asset_name.clone(),
            snap.update_state.asset_size_bytes,
            port,
        )
    };
    shared.notify_ui();

    handle.spawn(async move {
        let safe_name = dirs::validate_safe_id(&asset_name)
            .unwrap_or("clash-macaron-update.apk")
            .to_string();
        let dest_path = dirs::updates_dir(&shared.data_dir).join(safe_name);
        let progress_shared = Arc::clone(&shared);
        let mut last_notify = Instant::now() - Duration::from_secs(1);

        let dl_res = crate::updater::download_and_verify_apk(
            &download_url,
            sha256_url.as_deref(),
            &asset_name,
            expected_size,
            &dest_path,
            mixed_port,
            |pct| {
                let now = Instant::now();
                if pct == 100
                    || pct == 0
                    || now.duration_since(last_notify) >= Duration::from_millis(250)
                {
                    last_notify = now;
                    progress_shared
                        .snapshot
                        .write()
                        .update_state
                        .download_progress_pct = pct;
                    progress_shared.notify_ui();
                }
            },
        )
        .await;

        match dl_res {
            Ok(verified_path) => {
                {
                    let mut snap = shared.snapshot.write();
                    snap.update_state.status = cm_types::UpdateStatus::ReadyToInstall;
                    snap.update_state.download_progress_pct = 100;
                    snap.update_state.downloaded_apk_path =
                        Some(verified_path.to_string_lossy().into_owned());
                    snap.update_state.error_message.clear();
                }
                shared.notify_ui();
                trigger_apk_installer(&shared, &verified_path);
            }
            Err(err) => {
                let msg = format!("Update download failed: {err}");
                {
                    let mut snap = shared.snapshot.write();
                    snap.update_state.status = cm_types::UpdateStatus::Error;
                    snap.update_state.error_message = msg.clone();
                }
                shared.post_notice(NoticeTone::Error, msg, 6);
            }
        }

        shared.update_busy.store(false, Ordering::Release);
    });
}

fn trigger_apk_installer(shared: &SharedState, apk_path: &std::path::Path) {
    let Some(ref backend) = shared.backend else {
        shared.post_notice(
            NoticeTone::Success,
            format!("Verified APK saved at {}", apk_path.display()),
            5,
        );
        return;
    };
    match backend.install_apk(apk_path) {
        Ok(true) => shared.post_notice(
            NoticeTone::Success,
            "SHA-256 verified — opening Android installer...",
            5,
        ),
        Ok(false) => shared.post_notice(
            NoticeTone::Info,
            "Allow 'Install unknown apps', then return to install update",
            7,
        ),
        Err(err) => shared.post_notice(
            NoticeTone::Error,
            format!("Failed to launch installer: {err}"),
            6,
        ),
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
