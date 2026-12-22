use crate::controller_ops;
use crate::dirs;
use crate::factory;
use crate::ipc::{
    parse_log_frame, parse_memory_frame, push_log_entry_bounded_with_limit,
    push_traffic_point_bounded, ConnectionTracker, IpcEndpoint, MihomoClient,
};
use crate::profile;
use anyhow::Result;
use cm_types::{
    AppConfig, ControledMihomoConfig, CoreCommand, DelayTestMethod, InstalledAppInfo, NoticeBanner,
    NoticeTone, OutboundMode, ProfileConfig, TrafficPoint, UiSnapshot, VpnRuntimeState,
};
use parking_lot::{Mutex, RwLock};
use serde::{de::DeserializeOwned, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch, Notify, Semaphore};

const TELEMETRY_INTERVAL: Duration = Duration::from_secs(1);

/// Platform hook implemented by `cm-android` (`VpnService` JNI bridge) to start/stop the Mihomo core
/// and handle Android-specific updater integration (ABI query & `FileProvider` APK install).
pub trait VpnBackend: Send + Sync + 'static {
    fn start_vpn(&self, compiled_config_path: &Path, ipc_secret: &str) -> Result<()>;
    fn stop_vpn(&self) -> Result<()>;

    fn primary_abi(&self) -> Option<String> {
        None
    }

    /// Launches Android Package Installer for a verified APK file.
    /// Returns `Ok(true)` if the installer UI was opened immediately, or `Ok(false)` if awaiting
    /// Android's "Install unknown apps" permission flow.
    fn install_apk(&self, _apk_path: &Path) -> Result<bool> {
        Ok(false)
    }

    fn auto_update_enabled(&self) -> bool {
        true
    }

    fn show_update_notification(&self, _version: &str, _size_text: &str) {}

    fn cancel_update_notification(&self) {}
}

pub(crate) struct SharedState {
    pub(crate) data_dir: PathBuf,
    pub(crate) snapshot: Arc<RwLock<UiSnapshot>>,
    pub(crate) ui_hibernating: Arc<AtomicBool>,
    pub(crate) hibernating_tx: watch::Sender<bool>,
    pub(crate) ws_stop_tx: Mutex<Option<watch::Sender<bool>>>,
    pub(crate) last_ws_notify: Mutex<Option<Instant>>,
    pub(crate) has_persisted_config: bool,
    pub(crate) profile_cfg: Mutex<ProfileConfig>,
    pub(crate) mihomo_cfg: Mutex<ControledMihomoConfig>,
    pub(crate) selected_nodes: Mutex<dirs::SelectedNodesMap>,
    pub(crate) delay_cache: Mutex<dirs::DelayCacheMap>,
    pub(crate) update_busy: AtomicBool,
    pub(crate) pending_apply_saved_selections: AtomicBool,
    pub(crate) pending_sync_log_capacity: AtomicBool,
    pub(crate) last_buffered_log_seq: AtomicU64,
    pub(crate) using_buffered_logs: AtomicBool,
    pub(crate) using_cm_stats: AtomicBool,
    pub(crate) diagnostics_open: AtomicBool,
    pub(crate) diagnostics_wake: Notify,
    pub(crate) update_schedule_wake: Notify,
    pub(crate) active_conn_count: AtomicUsize,
    pub(crate) single_probe_sem: Arc<Semaphore>,
    pub(crate) live_client: RwLock<Option<MihomoClient>>,
    pub(crate) ipc_secret: RwLock<Option<String>>,
    pub(crate) vpn_started_at: Mutex<Option<Instant>>,
    pub(crate) conn_tracker: Mutex<ConnectionTracker>,
    pub(crate) notice_seq: AtomicU64,
    pub(crate) backend: Option<Arc<dyn VpnBackend>>,
    pub(crate) on_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl SharedState {
    pub(crate) fn live_client(&self) -> Option<MihomoClient> {
        self.live_client.read().clone()
    }

    pub(crate) fn notify_ui(&self) {
        if let Some(ref cb) = self.on_change {
            cb();
        }
    }

    pub(crate) fn notify_ui_throttled(&self) {
        if self.ui_hibernating.load(Ordering::Relaxed) {
            return;
        }
        let should_notify = {
            let mut last = self.last_ws_notify.lock();
            let now = Instant::now();
            match *last {
                Some(prev) if now.duration_since(prev) < TELEMETRY_INTERVAL => false,
                _ => {
                    *last = Some(now);
                    true
                }
            }
        };
        if should_notify {
            self.notify_ui();
        }
    }

    pub(crate) fn stop_live_ws_streams(&self) {
        if let Some(tx) = self.ws_stop_tx.lock().take() {
            let _ = tx.send(true);
        }
    }

    pub(crate) fn detach_live_core_inner(&self, error: Option<String>) {
        self.stop_live_ws_streams();
        *self.live_client.write() = None;
        *self.vpn_started_at.lock() = None;
        self.using_cm_stats.store(false, Ordering::Release);
        self.using_buffered_logs.store(false, Ordering::Relaxed);
        self.last_buffered_log_seq.store(0, Ordering::Relaxed);
        self.active_conn_count.store(0, Ordering::Relaxed);
        self.conn_tracker.lock().reset();
        {
            let mut snap = self.snapshot.write();
            snap.vpn_state = match error {
                Some(msg) => VpnRuntimeState::Error(msg),
                None => VpnRuntimeState::Stopped,
            };
            snap.uptime_secs = 0;
            snap.down_bps = 0;
            snap.up_bps = 0;
            snap.core_memory_bytes = 0;
            snap.connections = Arc::new(Vec::new());
        }
        self.refresh_offline_preview();
    }

    pub(crate) fn post_notice(
        &self,
        tone: NoticeTone,
        message: impl Into<String>,
        auto_dismiss_secs: u32,
    ) {
        let id = self.notice_seq.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut snap = self.snapshot.write();
            snap.active_notice = Some(NoticeBanner {
                id,
                tone,
                message: message.into(),
                auto_dismiss_secs,
            });
        }
        self.notify_ui();
    }

    pub(crate) fn active_profile_raw_yaml(&self) -> Option<String> {
        let current_id = self.profile_cfg.lock().current.clone()?;
        let safe_id = dirs::validate_safe_id(&current_id).ok()?;
        fs::read_to_string(dirs::profile_file_path(&self.data_dir, safe_id)).ok()
    }

    pub(crate) fn active_profile_key(&self) -> String {
        self.profile_cfg
            .lock()
            .current
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string()
    }

    pub(crate) fn record_selected_node(&self, group: &str, node: &str) {
        let profile_key = self.active_profile_key();
        let mut map = self.selected_nodes.lock();
        let entry = map.entry(profile_key).or_default();
        if entry.get(group).map(String::as_str) != Some(node) {
            entry.insert(group.to_string(), node.to_string());
            let _ = dirs::save_selected_nodes(&self.data_dir, &map);
        }
    }

    pub(crate) fn record_live_group_selections(&self, groups: &[cm_types::ProxyGroupView]) {
        let profile_key = self.active_profile_key();
        let mut map = self.selected_nodes.lock();
        let entry = map.entry(profile_key).or_default();
        let mut changed = false;
        for g in groups {
            if !g.now.is_empty() && entry.get(&g.name).map(String::as_str) != Some(g.now.as_str()) {
                entry.insert(g.name.clone(), g.now.clone());
                changed = true;
            }
        }
        if changed {
            let _ = dirs::save_selected_nodes(&self.data_dir, &map);
        }
    }

    pub(crate) fn saved_selections_for_active_profile(&self) -> Vec<(String, String)> {
        let profile_key = self.active_profile_key();
        self.selected_nodes
            .lock()
            .get(&profile_key)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    pub(crate) fn record_tested_delays(
        &self,
        tested: &std::collections::HashMap<String, Option<u32>>,
        persist: bool,
    ) {
        if tested.is_empty() && !persist {
            return;
        }
        let now = profile::now_unix_secs();
        let mut cache = self.delay_cache.lock();
        for (name, &delay_opt) in tested {
            cache.insert(
                name.clone(),
                dirs::CachedDelayEntry {
                    delay_ms: delay_opt,
                    alive: delay_opt.is_some(),
                    updated_at: now,
                },
            );
        }
        if persist {
            cache.retain(|_, entry| {
                now.saturating_sub(entry.updated_at) <= dirs::DELAY_CACHE_TTL_SECS
            });
            let _ = dirs::save_delay_cache(&self.data_dir, &cache);
        }
    }

    /// Merges live Mihomo delay history with our cached offline/prior measurements so
    /// connecting the VPN, switching outbound modes, or refreshing never wipes tested delays.
    /// When using TCPing or ICMP Ping, valid non-expired local readings take precedence over
    /// Mihomo's `/proxies` URL-test history.
    pub(crate) fn merge_and_record_delays(&self, groups: &mut [cm_types::ProxyGroupView]) {
        let prefer_local_cache =
            self.snapshot.read().app_config.delay_test_method != DelayTestMethod::UrlTest;
        let now = profile::now_unix_secs();
        let mut cache = self.delay_cache.lock();
        let mut cache_updated = false;
        for g in groups.iter_mut() {
            for node in &mut g.all {
                let valid_cached = cache.get(&node.name).copied().filter(|entry| {
                    now.saturating_sub(entry.updated_at) <= dirs::DELAY_CACHE_TTL_SECS
                });
                if prefer_local_cache {
                    if let Some(entry) = valid_cached {
                        node.delay_ms = entry.delay_ms;
                        node.alive = entry.alive;
                        continue;
                    }
                }
                if node.delay_ms.is_some() {
                    let prev = cache.get(&node.name).copied();
                    if prev.map(|p| (p.delay_ms, p.alive)) != Some((node.delay_ms, node.alive)) {
                        cache.insert(
                            node.name.clone(),
                            dirs::CachedDelayEntry {
                                delay_ms: node.delay_ms,
                                alive: node.alive,
                                updated_at: now,
                            },
                        );
                        cache_updated = true;
                    }
                } else if let Some(entry) = valid_cached {
                    node.delay_ms = entry.delay_ms;
                    node.alive = entry.alive;
                }
            }
        }
        if cache_updated {
            cache.retain(|_, entry| {
                now.saturating_sub(entry.updated_at) <= dirs::DELAY_CACHE_TTL_SECS
            });
            let _ = dirs::save_delay_cache(&self.data_dir, &cache);
        }
    }

    pub(crate) fn refresh_offline_preview(&self) {
        let (mut groups, rules) = match self.active_profile_raw_yaml() {
            Some(raw) => factory::extract_preview_from_yaml(&raw).unwrap_or_default(),
            None => (Vec::new(), Vec::new()),
        };
        let profile_key = self.active_profile_key();
        if let Some(saved) = self.selected_nodes.lock().get(&profile_key) {
            for g in &mut groups {
                if let Some(node_name) = saved.get(&g.name) {
                    if g.all.iter().any(|n| &n.name == node_name) {
                        g.now = node_name.clone();
                    }
                }
            }
        }
        self.merge_and_record_delays(&mut groups);
        let (profiles_items, active_id) = {
            let pcfg = self.profile_cfg.lock();
            (pcfg.items.clone(), pcfg.current.clone())
        };
        {
            let mut snap = self.snapshot.write();
            let structure_changed = snap.groups.len() != groups.len()
                || snap
                    .groups
                    .iter()
                    .zip(groups.iter())
                    .any(|(old, new)| old.name != new.name || old.hidden != new.hidden);
            snap.profiles = Arc::new(profiles_items);
            snap.active_profile_id = active_id;
            snap.groups = Arc::new(groups);
            snap.rules = Arc::new(rules);
            if structure_changed {
                snap.groups_structure_epoch = snap.groups_structure_epoch.saturating_add(1);
            }
            snap.delay_update_seq = snap.delay_update_seq.saturating_add(1);
        }
        self.notify_ui();
    }

    pub(crate) fn sync_profile_list_to_snapshot(&self) {
        let (items, current) = {
            let pcfg = self.profile_cfg.lock();
            (pcfg.items.clone(), pcfg.current.clone())
        };
        {
            let mut snap = self.snapshot.write();
            snap.profiles = Arc::new(items);
            snap.active_profile_id = current;
        }
        self.notify_ui();
    }

    fn ordered_group_names(&self) -> Vec<String> {
        self.active_profile_raw_yaml()
            .map(|raw| factory::extract_ordered_group_names(&raw))
            .unwrap_or_default()
    }

    pub(crate) fn stage_validate_profile(
        &self,
        candidate_id: &str,
        candidate_yaml: &str,
    ) -> Result<()> {
        let app_cfg = self.snapshot.read().app_config.clone();
        let mihomo_cfg = self.mihomo_cfg.lock().clone();
        let work = dirs::work_dir(&self.data_dir);
        let _ = fs::create_dir_all(&work);
        let staged_path = work.join(format!(".staged-{candidate_id}.yaml"));
        let res = factory::compile_staged_profile_candidate(
            &app_cfg,
            &mihomo_cfg,
            candidate_id,
            candidate_yaml,
            None,
            &staged_path,
        );
        let _ = fs::remove_file(&staged_path);
        res
    }

    pub(crate) fn compile_work_config(&self, secret: Option<&str>) -> Result<PathBuf> {
        let app_cfg = self.snapshot.read().app_config.clone();
        let mihomo_cfg = self.mihomo_cfg.lock().clone();
        let profile_cfg = self.profile_cfg.lock().clone();
        factory::compile_runtime_config(&self.data_dir, &app_cfg, &mihomo_cfg, &profile_cfg, secret)
    }

    pub(crate) async fn sync_live_from_client(&self, client: &MihomoClient) -> Result<()> {
        // When freshly starting VPN after selecting nodes offline, push saved selections first.
        // When reattaching to an already-running :vpn after GUI restart, this flag is false so
        // live Mihomo selections remain the source of truth and are synced back to disk.
        if self
            .pending_apply_saved_selections
            .swap(false, Ordering::AcqRel)
        {
            for (group, node) in self.saved_selections_for_active_profile() {
                let _ = client.select_proxy(&group, &node).await;
            }
        }
        let log_max_entries = self.snapshot.read().app_config.effective_log_max_entries();
        if self.pending_sync_log_capacity.swap(false, Ordering::AcqRel)
            && log_max_entries != cm_types::DEFAULT_LOG_MAX_ENTRIES as usize
        {
            let patch = serde_json::json!({
                "log-max-entries": log_max_entries as u32,
            });
            let _ = client.patch_configs(&patch).await;
        }

        let configs_res = client.get_configs().await;
        let mut effective_mode = self.snapshot.read().outbound_mode;
        if let Ok(ref cfg_val) = configs_res {
            if let Some(raw_mode) = cfg_val.get("mode").and_then(|v| v.as_str()) {
                let parsed = OutboundMode::parse_lossy(raw_mode);
                if parsed != effective_mode {
                    effective_mode = parsed;
                    {
                        let mut mcfg = self.mihomo_cfg.lock();
                        mcfg.mode = parsed;
                        let _ = dirs::save_mihomo_config(&self.data_dir, &mcfg);
                    }
                    self.snapshot.write().outbound_mode = parsed;
                }
            }
        }

        let ordered = self.ordered_group_names();

        let version_res = client.get_version().await;
        let proxies_res = client.get_proxies(effective_mode, &ordered).await;
        let rules_res = client.get_rules().await;
        let stats_res = client.get_cm_stats().await;
        let diag_open = self.diagnostics_open.load(Ordering::Acquire);

        let (conns_res, logs_res) = if stats_res.is_ok() {
            if !self.using_cm_stats.swap(true, Ordering::AcqRel) {
                self.stop_live_ws_streams();
            }
            if diag_open {
                let last_seq = self.last_buffered_log_seq.load(Ordering::Relaxed);
                let effective_since = if self.snapshot.read().logs.is_empty() {
                    0
                } else {
                    last_seq
                };
                (
                    Some(client.get_connections().await),
                    Some(
                        client
                            .get_buffered_logs_since_with_limit(effective_since, log_max_entries)
                            .await,
                    ),
                )
            } else {
                (None, None)
            }
        } else {
            (
                Some(client.get_connections().await),
                Some(
                    client
                        .get_buffered_logs_since_with_limit(0, log_max_entries)
                        .await,
                ),
            )
        };

        let mut updated = configs_res.is_ok();
        let proxies_res = proxies_res.map(|mut groups| {
            self.record_live_group_selections(&groups);
            self.merge_and_record_delays(&mut groups);
            groups
        });
        {
            let mut snap = self.snapshot.write();
            if let Ok(ver) = version_res {
                snap.core_version = ver;
                updated = true;
            }
            if let Ok(stats) = stats_res {
                self.active_conn_count.store(stats.conns, Ordering::Relaxed);
                snap.core_memory_bytes = stats.inuse;
                snap.up_bps = stats.up;
                snap.down_bps = stats.down;
                updated = true;
            }
            if let Ok(groups) = proxies_res {
                let structure_changed = snap.groups.len() != groups.len()
                    || snap
                        .groups
                        .iter()
                        .zip(groups.iter())
                        .any(|(old, new)| old.name != new.name || old.hidden != new.hidden);
                snap.groups = Arc::new(groups);
                if structure_changed {
                    snap.groups_structure_epoch = snap.groups_structure_epoch.saturating_add(1);
                }
                snap.delay_update_seq = snap.delay_update_seq.saturating_add(1);
                updated = true;
            }
            if let Ok(rules) = rules_res {
                snap.rules = Arc::new(rules);
                updated = true;
            }
            if let Some(Ok(conns)) = conns_res {
                let reconciled = self.conn_tracker.lock().reconcile(conns, Instant::now());
                if stats_res.is_err() {
                    let active_count = reconciled.iter().filter(|c| !c.closed).count();
                    self.active_conn_count
                        .store(active_count, Ordering::Relaxed);
                }
                snap.connections = Arc::new(reconciled);
                updated = true;
            }
            if let Some(Ok((seq, entries_opt))) = logs_res {
                self.using_buffered_logs.store(true, Ordering::Relaxed);
                self.last_buffered_log_seq.store(seq, Ordering::Relaxed);
                if let Some(entries) = entries_opt {
                    snap.logs = Arc::new(entries.into_iter().collect());
                }
                updated = true;
            }
        }
        if updated {
            self.notify_ui();
        }
        Ok(())
    }
}

/// Async orchestrator bridging persistent YAML state, offline preview, live Mihomo IPC,
/// 200ms coalesced delay streaming, and 1Hz hibernation-aware telemetry.
pub struct CoreController {
    shared: Arc<SharedState>,
    runtime_handle: tokio::runtime::Handle,
    cmd_tx: mpsc::UnboundedSender<CoreCommand>,
    stop_tx: watch::Sender<bool>,
}

fn load_or_recover_yaml<T>(path: &Path) -> (T, Option<String>)
where
    T: DeserializeOwned + Serialize + Default,
{
    match dirs::load_or_init_yaml::<T>(path) {
        Ok(val) => (val, None),
        Err(err) => {
            let _ = dirs::backup_corrupted_yaml(path);
            let default_val = T::default();
            let _ = dirs::save_yaml(path, &default_val);
            (
                default_val,
                Some(format!(
                    "Recovered corrupted config {}: {err}",
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("config.yaml")
                )),
            )
        }
    }
}

impl CoreController {
    pub fn new(data_dir: PathBuf, handle: tokio::runtime::Handle) -> Self {
        Self::new_with_hooks(data_dir, handle, None, None)
    }

    pub fn new_with_hooks(
        data_dir: PathBuf,
        handle: tokio::runtime::Handle,
        backend: Option<Arc<dyn VpnBackend>>,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let _ = dirs::ensure_data_subdirs(&data_dir);

        let app_cfg_path = dirs::app_config_path(&data_dir);
        let existed_on_disk = app_cfg_path.is_file()
            && fs::read_to_string(&app_cfg_path)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
        let (mut app_cfg, app_warn) = load_or_recover_yaml::<AppConfig>(&app_cfg_path);
        let has_persisted_config = existed_on_disk && app_warn.is_none();
        let (mut mihomo_cfg, mihomo_warn) =
            load_or_recover_yaml::<ControledMihomoConfig>(&dirs::mihomo_config_path(&data_dir));
        let normalized_app_lvl = app_cfg.effective_log_level();
        let normalized_mihomo_lvl = cm_types::normalize_log_level(&mihomo_cfg.log_level);
        if normalized_app_lvl == "info" && normalized_mihomo_lvl != "info" {
            app_cfg.log_level = normalized_mihomo_lvl.to_string();
        } else {
            app_cfg.log_level = normalized_app_lvl.to_string();
            mihomo_cfg.log_level = normalized_app_lvl.to_string();
        }
        app_cfg.log_max_entries = cm_types::clamp_log_max_entries(app_cfg.log_max_entries);
        let (profile_cfg, profile_warn) =
            load_or_recover_yaml::<ProfileConfig>(&dirs::profile_config_path(&data_dir));
        let selected_nodes = dirs::load_selected_nodes(&data_dir);
        let delay_cache = dirs::load_delay_cache(&data_dir, profile::now_unix_secs());

        let initial_snap = UiSnapshot {
            outbound_mode: mihomo_cfg.mode,
            app_config: app_cfg,
            profiles: Arc::new(profile_cfg.items.clone()),
            active_profile_id: profile_cfg.current.clone(),
            ..UiSnapshot::default()
        };

        let (hibernating_tx, _hibernating_rx) = watch::channel(false);

        let shared = Arc::new(SharedState {
            data_dir,
            snapshot: Arc::new(RwLock::new(initial_snap)),
            ui_hibernating: Arc::new(AtomicBool::new(false)),
            hibernating_tx,
            ws_stop_tx: Mutex::new(None),
            last_ws_notify: Mutex::new(None),
            has_persisted_config,
            profile_cfg: Mutex::new(profile_cfg),
            mihomo_cfg: Mutex::new(mihomo_cfg),
            selected_nodes: Mutex::new(selected_nodes),
            delay_cache: Mutex::new(delay_cache),
            update_busy: AtomicBool::new(false),
            pending_apply_saved_selections: AtomicBool::new(false),
            pending_sync_log_capacity: AtomicBool::new(false),
            last_buffered_log_seq: AtomicU64::new(0),
            using_buffered_logs: AtomicBool::new(false),
            using_cm_stats: AtomicBool::new(false),
            diagnostics_open: AtomicBool::new(false),
            diagnostics_wake: Notify::new(),
            update_schedule_wake: Notify::new(),
            active_conn_count: AtomicUsize::new(0),
            single_probe_sem: Arc::new(Semaphore::new(16)),
            live_client: RwLock::new(None),
            ipc_secret: RwLock::new(None),
            vpn_started_at: Mutex::new(None),
            conn_tracker: Mutex::new(ConnectionTracker::default()),
            notice_seq: AtomicU64::new(0),
            backend,
            on_change,
        });

        shared.refresh_offline_preview();
        if let Some(msg) = app_warn.or(mihomo_warn).or(profile_warn) {
            shared.post_notice(NoticeTone::Warning, msg, 6);
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = watch::channel(false);

        let cmd_shared = Arc::clone(&shared);
        let cmd_stop_tx = stop_tx.clone();
        let cmd_handle = handle.clone();
        handle.spawn(async move {
            run_command_loop(cmd_shared, cmd_rx, cmd_stop_tx, cmd_handle).await;
        });

        let tel_shared = Arc::clone(&shared);
        let auto_stop_rx = stop_rx.clone();
        handle.spawn(async move {
            run_telemetry_loop(tel_shared, stop_rx).await;
        });

        if shared
            .backend
            .as_ref()
            .is_some_and(|b| b.auto_update_enabled())
        {
            let auto_shared = Arc::clone(&shared);
            let auto_cmd_tx = cmd_tx.clone();
            handle.spawn(async move {
                run_startup_auto_update_check(auto_shared, auto_cmd_tx, auto_stop_rx).await;
            });
        }

        Self {
            shared,
            runtime_handle: handle,
            cmd_tx,
            stop_tx,
        }
    }

    pub fn snapshot(&self) -> Arc<RwLock<UiSnapshot>> {
        Arc::clone(&self.shared.snapshot)
    }

    pub fn snapshot_clone(&self) -> UiSnapshot {
        self.shared.snapshot.read().clone()
    }

    pub fn sender(&self) -> mpsc::UnboundedSender<CoreCommand> {
        self.cmd_tx.clone()
    }

    pub fn dispatch(&self, cmd: CoreCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Returns `true` if a valid non-empty `config.yaml` already existed on disk at startup.
    pub fn has_persisted_config(&self) -> bool {
        self.shared.has_persisted_config
    }

    pub fn ui_hibernating(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shared.ui_hibernating)
    }

    pub fn set_ui_hibernating(&self, hibernating: bool) {
        self.shared
            .ui_hibernating
            .store(hibernating, Ordering::Relaxed);
        let _ = self.shared.hibernating_tx.send(hibernating);
    }

    pub fn set_installed_apps(&self, apps: Vec<InstalledAppInfo>) {
        self.shared.snapshot.write().installed_apps = Arc::new(apps);
        self.shared.notify_ui();
    }

    /// Releases cached installed app metadata when the Per-App Proxy overlay closes.
    pub fn clear_installed_apps(&self) {
        self.shared.snapshot.write().installed_apps = Arc::new(Vec::new());
        self.shared.notify_ui();
    }

    /// Controls whether heavy diagnostics telemetry (`/connections` + `/cm-logs`) is polled.
    /// Flipping to `true` immediately wakes a live diagnostics refresh when connected;
    /// flipping to `false` clears retained closed-connection history to release RAM.
    pub fn set_diagnostics_open(&self, open: bool) {
        let prev = self.shared.diagnostics_open.swap(open, Ordering::AcqRel);
        if open {
            if self.shared.live_client().is_some() {
                self.shared.diagnostics_wake.notify_one();
            }
        } else if prev {
            self.shared.conn_tracker.lock().clear_closed();
            let trimmed = {
                let mut snap = self.shared.snapshot.write();
                if snap.connections.iter().any(|c| c.closed) {
                    let active_only: Vec<_> = snap
                        .connections
                        .iter()
                        .filter(|c| !c.closed)
                        .cloned()
                        .collect();
                    snap.connections = Arc::new(active_only);
                    true
                } else {
                    false
                }
            };
            if trimmed {
                self.shared.notify_ui();
            }
        }
    }

    /// Returns the most recently observed active connection count (from `/cm-stats` or `/connections`).
    pub fn active_connection_count(&self) -> usize {
        self.shared.active_conn_count.load(Ordering::Relaxed)
    }

    /// Synchronizes an externally-applied outbound mode (e.g., status bar notification action)
    /// into persisted config and UI snapshot without re-patching Mihomo.
    pub fn sync_external_mode(&self, mode: OutboundMode) {
        let changed = {
            let mut mcfg = self.shared.mihomo_cfg.lock();
            if mcfg.mode != mode {
                mcfg.mode = mode;
                let _ = dirs::save_mihomo_config(&self.shared.data_dir, &mcfg);
                true
            } else {
                self.shared.snapshot.read().outbound_mode != mode
            }
        };
        if changed {
            self.shared.snapshot.write().outbound_mode = mode;
            self.shared.notify_ui();
        }
    }

    /// Attaches a running Mihomo IPC endpoint (Unix domain socket or HTTP loopback) and starts live sync.
    pub fn attach_live_core(&self, endpoint: IpcEndpoint, secret: Option<String>) {
        self.attach_live_core_with_started_at(endpoint, secret, None);
    }

    /// Attaches a running Mihomo IPC endpoint while preserving the tunnel's real uptime when
    /// reconnecting after UI process teardown/reopen.
    pub fn attach_live_core_with_started_at(
        &self,
        endpoint: IpcEndpoint,
        secret: Option<String>,
        started_at_epoch_ms: Option<u64>,
    ) {
        self.shared.stop_live_ws_streams();
        let client = MihomoClient::new(endpoint, secret.clone());
        *self.shared.ipc_secret.write() = secret;
        *self.shared.live_client.write() = Some(client.clone());

        let elapsed_secs = started_at_epoch_ms
            .filter(|&ms| ms > 0)
            .map(|ms| profile::now_unix_ms().saturating_sub(ms) / 1000)
            .unwrap_or(0);
        let started_instant = Instant::now()
            .checked_sub(Duration::from_secs(elapsed_secs))
            .unwrap_or_else(Instant::now);
        self.shared.using_cm_stats.store(false, Ordering::Release);
        self.shared
            .pending_sync_log_capacity
            .store(true, Ordering::Release);
        self.shared.active_conn_count.store(0, Ordering::Relaxed);
        self.shared
            .using_buffered_logs
            .store(false, Ordering::Relaxed);
        self.shared
            .last_buffered_log_seq
            .store(0, Ordering::Relaxed);
        *self.shared.vpn_started_at.lock() = Some(started_instant);
        self.shared.conn_tracker.lock().reset();
        {
            let mut snap = self.shared.snapshot.write();
            snap.vpn_state = VpnRuntimeState::Running;
            snap.uptime_secs = elapsed_secs;
        }
        self.shared.notify_ui();

        #[cfg(unix)]
        let is_uds = matches!(client.endpoint(), IpcEndpoint::UnixSocket(_));
        #[cfg(not(unix))]
        let is_uds = false;

        // Android UDS exposes `/cm-stats` and `/cm-logs?since=`, avoiding idle `/memory` & `/logs`
        // WebSockets. On HTTP endpoints (desktop/mock tests), probe `/cm-stats` first and fall
        // back to legacy WebSockets when unsupported.
        if !is_uds {
            let (ws_stop_tx, ws_stop_rx) = watch::channel(false);
            *self.shared.ws_stop_tx.lock() = Some(ws_stop_tx);
            let global_stop_rx = self.stop_tx.subscribe();
            let log_level = {
                let raw = self.shared.mihomo_cfg.lock().log_level.clone();
                match raw.trim().to_ascii_lowercase().as_str() {
                    "debug" => "debug",
                    "warn" | "warning" => "warning",
                    "err" | "error" => "error",
                    _ => "info",
                }
            };

            let probe_shared = Arc::clone(&self.shared);
            let probe_client = client.clone();
            let rt_handle = self.runtime_handle.clone();
            self.runtime_handle.spawn(async move {
                if *ws_stop_rx.borrow() || *global_stop_rx.borrow() {
                    return;
                }
                if let Ok(stats) = probe_client.get_cm_stats().await {
                    if *ws_stop_rx.borrow() || *global_stop_rx.borrow() {
                        return;
                    }
                    probe_shared.using_cm_stats.store(true, Ordering::Release);
                    probe_shared
                        .active_conn_count
                        .store(stats.conns, Ordering::Relaxed);
                    {
                        let mut snap = probe_shared.snapshot.write();
                        snap.core_memory_bytes = stats.inuse;
                        snap.up_bps = stats.up;
                        snap.down_bps = stats.down;
                    }
                    probe_shared.notify_ui();
                    return;
                }
                if *ws_stop_rx.borrow() || *global_stop_rx.borrow() {
                    return;
                }
                spawn_legacy_ws_streams(
                    &rt_handle,
                    probe_shared,
                    probe_client,
                    log_level,
                    ws_stop_rx,
                    global_stop_rx,
                );
            });
        }

        self.dispatch(CoreCommand::RefreshAll);
    }

    /// Detaches the live Mihomo IPC endpoint and returns to stopped or error state.
    pub fn detach_live_core(&self, error: Option<String>) {
        self.shared.detach_live_core_inner(error);
    }

    pub fn shutdown(&self) {
        self.shared.stop_live_ws_streams();
        let _ = self.stop_tx.send(true);
        let _ = self.cmd_tx.send(CoreCommand::Shutdown);
    }
}

impl Drop for CoreController {
    fn drop(&mut self) {
        self.shared.stop_live_ws_streams();
        let _ = self.stop_tx.send(true);
    }
}

fn spawn_legacy_ws_streams(
    handle: &tokio::runtime::Handle,
    shared: Arc<SharedState>,
    client: MihomoClient,
    log_level: &'static str,
    ws_stop_rx: watch::Receiver<bool>,
    global_stop_rx: watch::Receiver<bool>,
) {
    let mem_shared = Arc::clone(&shared);
    let mem_client = client.clone();
    let mem_session_rx = ws_stop_rx.clone();
    let mem_global_rx = global_stop_rx.clone();
    handle.spawn(async move {
        run_hibernation_aware_ws_loop(
            mem_shared,
            mem_client,
            "/memory".to_string(),
            mem_session_rx,
            mem_global_rx,
            |shared, frame| {
                if let Some(inuse) = parse_memory_frame(frame) {
                    shared.snapshot.write().core_memory_bytes = inuse;
                    shared.notify_ui_throttled();
                }
            },
        )
        .await;
    });

    handle.spawn(async move {
        run_hibernation_aware_ws_loop(
            shared,
            client,
            format!("/logs?level={log_level}"),
            ws_stop_rx,
            global_stop_rx,
            |shared, frame| {
                if shared.using_buffered_logs.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(entry) = parse_log_frame(frame, format_utc_hms()) {
                    {
                        let mut snap = shared.snapshot.write();
                        let max_entries = snap.app_config.effective_log_max_entries();
                        push_log_entry_bounded_with_limit(&mut snap, entry, max_entries);
                    }
                    shared.notify_ui_throttled();
                }
            },
        )
        .await;
    });
}

fn format_utc_hms() -> String {
    let secs = profile::now_unix_secs() % 86_400;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

async fn wait_until_awake_or_stopped(
    shared: &SharedState,
    session_stop_rx: &mut watch::Receiver<bool>,
    global_stop_rx: &mut watch::Receiver<bool>,
    hibernating_rx: &mut watch::Receiver<bool>,
) -> bool {
    loop {
        if *session_stop_rx.borrow() || *global_stop_rx.borrow() {
            return false;
        }
        if !shared.ui_hibernating.load(Ordering::Relaxed) {
            return true;
        }
        tokio::select! {
            res = session_stop_rx.changed() => {
                if res.is_err() || *session_stop_rx.borrow() {
                    return false;
                }
            }
            res = global_stop_rx.changed() => {
                if res.is_err() || *global_stop_rx.borrow() {
                    return false;
                }
            }
            _ = hibernating_rx.changed() => {}
            _ = tokio::time::sleep(TELEMETRY_INTERVAL) => {}
        }
    }
}

async fn run_hibernation_aware_ws_loop<F>(
    shared: Arc<SharedState>,
    client: MihomoClient,
    path_and_query: String,
    mut session_stop_rx: watch::Receiver<bool>,
    mut global_stop_rx: watch::Receiver<bool>,
    mut on_text: F,
) where
    F: FnMut(&SharedState, &str),
{
    let mut hibernating_rx = shared.hibernating_tx.subscribe();
    let mut backoff = Duration::from_millis(500);
    const MAX_BACKOFF: Duration = Duration::from_secs(5);

    while wait_until_awake_or_stopped(
        &shared,
        &mut session_stop_rx,
        &mut global_stop_rx,
        &mut hibernating_rx,
    )
    .await
    {
        hibernating_rx.borrow_and_update();
        if shared.ui_hibernating.load(Ordering::Relaxed) {
            continue;
        }

        let (stream_stop_tx, mut stream_stop_rx) = watch::channel(false);
        let started_at = Instant::now();

        let stream_fut = client.stream_ws_text(&path_and_query, &mut stream_stop_rx, |frame| {
            if !shared.ui_hibernating.load(Ordering::Relaxed) {
                on_text(&shared, frame);
            }
        });
        tokio::pin!(stream_fut);

        let stream_ended = loop {
            tokio::select! {
                res = &mut stream_fut => break Some(res),
                changed = session_stop_rx.changed() => {
                    if changed.is_err() || *session_stop_rx.borrow() {
                        let _ = stream_stop_tx.send(true);
                        return;
                    }
                }
                changed = global_stop_rx.changed() => {
                    if changed.is_err() || *global_stop_rx.borrow() {
                        let _ = stream_stop_tx.send(true);
                        return;
                    }
                }
                changed = hibernating_rx.changed() => {
                    if changed.is_ok() && shared.ui_hibernating.load(Ordering::Relaxed) {
                        let _ = stream_stop_tx.send(true);
                        break None;
                    }
                }
            }
        };

        if *session_stop_rx.borrow() || *global_stop_rx.borrow() {
            return;
        }
        if shared.ui_hibernating.load(Ordering::Relaxed) {
            backoff = Duration::from_millis(500);
            continue;
        }
        if started_at.elapsed() >= Duration::from_secs(5) {
            backoff = Duration::from_millis(500);
        } else if stream_ended.is_some() {
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }

        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            changed = session_stop_rx.changed() => {
                if changed.is_err() || *session_stop_rx.borrow() {
                    return;
                }
            }
            changed = global_stop_rx.changed() => {
                if changed.is_err() || *global_stop_rx.borrow() {
                    return;
                }
            }
        }
    }
}

async fn run_telemetry_loop(shared: Arc<SharedState>, mut stop_rx: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TELEMETRY_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.tick().await;

    loop {
        let woke_for_diag = tokio::select! {
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
                continue;
            }
            _ = shared.diagnostics_wake.notified() => true,
            _ = tick.tick() => false,
        };

        if !woke_for_diag && shared.ui_hibernating.load(Ordering::Relaxed) {
            continue;
        }
        let Some(client) = shared.live_client() else {
            continue;
        };
        if !shared.snapshot.read().vpn_state.is_running() {
            continue;
        }

        let uptime = shared
            .vpn_started_at
            .lock()
            .map(|started| started.elapsed().as_secs())
            .unwrap_or(0);

        let diag_open = shared.diagnostics_open.load(Ordering::Acquire);
        let log_max_entries = shared
            .snapshot
            .read()
            .app_config
            .effective_log_max_entries();

        if let Ok(stats) = client.get_cm_stats().await {
            if !shared.using_cm_stats.swap(true, Ordering::AcqRel) {
                shared.stop_live_ws_streams();
            }
            shared
                .active_conn_count
                .store(stats.conns, Ordering::Relaxed);

            let (conns_opt, logs_opt) = if diag_open {
                let conns = client.get_connections().await.ok();
                let last_seq = shared.last_buffered_log_seq.load(Ordering::Relaxed);
                let logs_empty = shared.snapshot.read().logs.is_empty();
                let need_logs =
                    woke_for_diag || stats.log_seq != last_seq || (stats.log_seq > 0 && logs_empty);
                let logs = if need_logs {
                    let effective_since = if logs_empty { 0 } else { last_seq };
                    client
                        .get_buffered_logs_since_with_limit(effective_since, log_max_entries)
                        .await
                        .ok()
                } else {
                    None
                };
                (conns, logs)
            } else {
                (None, None)
            };

            let mut snap = shared.snapshot.write();
            snap.uptime_secs = uptime;
            snap.core_memory_bytes = stats.inuse;
            if woke_for_diag {
                snap.up_bps = stats.up;
                snap.down_bps = stats.down;
            } else {
                push_traffic_point_bounded(
                    &mut snap,
                    TrafficPoint {
                        up_bps: stats.up,
                        down_bps: stats.down,
                    },
                );
            }
            if let Some(conns) = conns_opt {
                let reconciled = shared.conn_tracker.lock().reconcile(conns, Instant::now());
                snap.connections = Arc::new(reconciled);
            }
            if let Some((seq, entries_opt)) = logs_opt {
                shared.using_buffered_logs.store(true, Ordering::Relaxed);
                shared.last_buffered_log_seq.store(seq, Ordering::Relaxed);
                if let Some(entries) = entries_opt {
                    snap.logs = Arc::new(entries.into_iter().collect());
                }
            }
            drop(snap);
            shared.notify_ui();
        } else {
            let conns_opt = client.get_connections().await.ok();
            let last_seq = shared.last_buffered_log_seq.load(Ordering::Relaxed);
            let logs_empty = shared.snapshot.read().logs.is_empty();
            let effective_since = if logs_empty { 0 } else { last_seq };
            let logs_opt = client
                .get_buffered_logs_since_with_limit(effective_since, log_max_entries)
                .await
                .ok();

            let mut snap = shared.snapshot.write();
            snap.uptime_secs = uptime;
            if let Some(conns) = conns_opt {
                let reconciled = shared.conn_tracker.lock().reconcile(conns, Instant::now());
                let active_count = reconciled.iter().filter(|c| !c.closed).count();
                shared
                    .active_conn_count
                    .store(active_count, Ordering::Relaxed);
                let (up_bps, down_bps) =
                    reconciled
                        .iter()
                        .filter(|c| !c.closed)
                        .fold((0u64, 0u64), |(u, d), c| {
                            (
                                u.saturating_add(c.upload_speed),
                                d.saturating_add(c.download_speed),
                            )
                        });
                snap.connections = Arc::new(reconciled);
                if woke_for_diag {
                    snap.up_bps = up_bps;
                    snap.down_bps = down_bps;
                } else {
                    push_traffic_point_bounded(&mut snap, TrafficPoint { up_bps, down_bps });
                }
            }
            if let Some((seq, entries_opt)) = logs_opt {
                shared.using_buffered_logs.store(true, Ordering::Relaxed);
                let prev_seq = shared.last_buffered_log_seq.swap(seq, Ordering::Relaxed);
                if let Some(entries) = entries_opt {
                    if seq != prev_seq || snap.logs.is_empty() {
                        snap.logs = Arc::new(entries.into_iter().collect());
                    }
                }
            }
            drop(snap);
            shared.notify_ui();
        }
    }
}

async fn run_startup_auto_update_check(
    shared: Arc<SharedState>,
    cmd_tx: mpsc::UnboundedSender<CoreCommand>,
    mut stop_rx: watch::Receiver<bool>,
) {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(4)) => {}
        _ = stop_rx.changed() => return,
    }
    loop {
        if *stop_rx.borrow() {
            return;
        }
        let interval_hours = shared
            .snapshot
            .read()
            .app_config
            .effective_update_check_interval_hours();
        if interval_hours == 0 {
            tokio::select! {
                _ = shared.update_schedule_wake.notified() => continue,
                _ = stop_rx.changed() => return,
            }
        }
        let interval_secs = u64::from(interval_hours).saturating_mul(3600);
        let now = profile::now_unix_secs();
        let last_check = dirs::load_last_update_check_secs(&shared.data_dir);
        let wait_secs = if last_check > 0 && now.saturating_sub(last_check) < interval_secs {
            interval_secs.saturating_sub(now.saturating_sub(last_check))
        } else {
            let _ = cmd_tx.send(CoreCommand::CheckAppUpdate { manual: false });
            interval_secs
        };
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(wait_secs.max(60))) => {}
            _ = shared.update_schedule_wake.notified() => {}
            _ = stop_rx.changed() => return,
        }
    }
}

async fn run_command_loop(
    shared: Arc<SharedState>,
    mut cmd_rx: mpsc::UnboundedReceiver<CoreCommand>,
    stop_tx: watch::Sender<bool>,
    handle: tokio::runtime::Handle,
) {
    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            CoreCommand::Shutdown => {
                shared.stop_live_ws_streams();
                let _ = stop_tx.send(true);
                break;
            }
            CoreCommand::DismissNotice => {
                shared.snapshot.write().active_notice = None;
                shared.notify_ui();
            }
            CoreCommand::StartVpn => controller_ops::handle_start_vpn(&shared).await,
            CoreCommand::StopVpn => controller_ops::handle_stop_vpn(&shared),
            CoreCommand::SetMode(mode) => controller_ops::handle_set_mode(&shared, mode).await,
            CoreCommand::SelectProxy { group, node } => {
                controller_ops::handle_select_proxy(&shared, &group, &node).await;
            }
            CoreCommand::TestGroupDelay(group) => {
                controller_ops::spawn_group_delay_test(Arc::clone(&shared), group, &handle);
            }
            CoreCommand::TestNodeDelay { group, node } => {
                controller_ops::spawn_test_node_delay(Arc::clone(&shared), group, node, &handle);
            }
            CoreCommand::AutoSelectBest(group) => {
                controller_ops::handle_auto_select_best(&shared, &group).await;
            }
            CoreCommand::ImportProfileYaml { name, yaml } => {
                controller_ops::handle_import_yaml(&shared, &name, &yaml).await;
            }
            CoreCommand::ImportProfileUrl { name, url } => {
                controller_ops::handle_import_url(&shared, &name, &url).await;
            }
            CoreCommand::ActivateProfile(id) => {
                controller_ops::handle_activate_profile(&shared, &id).await;
            }
            CoreCommand::RefreshProfile(id) => {
                controller_ops::handle_refresh_profile(&shared, &id).await;
            }
            CoreCommand::DeleteProfile(id) => {
                controller_ops::handle_delete_profile(&shared, &id).await;
            }
            CoreCommand::EvaluateRoutePreview {
                target,
                port,
                network,
            } => controller_ops::handle_route_preview(&shared, &target, port, &network),
            CoreCommand::ToggleRuleDisabled { index, disabled } => {
                controller_ops::handle_toggle_rule(&shared, index, disabled).await;
            }
            CoreCommand::CloseConnection(id) => {
                controller_ops::handle_close_connection(&shared, &id).await;
            }
            CoreCommand::CloseAllConnections => {
                controller_ops::handle_close_all_connections(&shared).await;
            }
            CoreCommand::UpdateAppConfig(cfg) => {
                controller_ops::handle_update_app_config(&shared, cfg).await;
            }
            CoreCommand::CheckAppUpdate { manual } => {
                controller_ops::spawn_check_app_update(Arc::clone(&shared), manual, &handle);
            }
            CoreCommand::IgnoreUpdateVersion(version) => {
                controller_ops::handle_ignore_update_version(&shared, &version);
            }
            CoreCommand::DownloadAndInstallUpdate => {
                controller_ops::spawn_download_and_install_update(Arc::clone(&shared), &handle);
            }
            CoreCommand::RefreshAll => controller_ops::handle_refresh_all(&shared).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn temp_data_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "cm_core_ctrl_{tag}_{}_{}",
            std::process::id(),
            profile::now_unix_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn offline_profile_import_populates_preview_and_route_preview() {
        let data_dir = temp_data_dir("offline");
        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());

        ctrl.dispatch(CoreCommand::ImportProfileYaml {
            name: "Bad".to_string(),
            yaml: "<html>502</html>".to_string(),
        });

        let sample_yaml = r#"
proxies:
  - name: "🇭🇰 Hong Kong 01"
    type: ss
    server: 1.2.3.4
    port: 443
proxy-groups:
  - name: "PROXY"
    type: select
    proxies:
      - "🇭🇰 Hong Kong 01"
      - DIRECT
rules:
  - DOMAIN-SUFFIX,github.com,PROXY
  - MATCH,DIRECT
"#;
        ctrl.dispatch(CoreCommand::ImportProfileYaml {
            name: "Starter".to_string(),
            yaml: sample_yaml.to_string(),
        });
        ctrl.dispatch(CoreCommand::EvaluateRoutePreview {
            target: "api.github.com".to_string(),
            port: 443,
            network: "tcp".to_string(),
        });

        for _ in 0..40 {
            if ctrl.snapshot_clone().route_preview.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let snap = ctrl.snapshot_clone();
        assert_eq!(snap.profiles.len(), 1);
        assert_eq!(snap.groups.len(), 1);
        assert_eq!(snap.groups[0].all[0].region_badge.as_deref(), Some("HK"));
        assert_eq!(snap.rules.len(), 2);
        let rp = snap.route_preview.expect("route preview populated");
        assert_eq!(rp.final_exit, "🇭🇰 Hong Kong 01");
        assert_eq!(rp.matched_rule_index, Some(0));

        ctrl.shutdown();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn live_core_sync_and_coalesced_delay_updates_work() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.1"}"#
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{"PROXY":{"name":"PROXY","type":"Selector","now":"🇭🇰 HK 01","all":["🇭🇰 HK 01","DIRECT"]},"🇭🇰 HK 01":{"name":"🇭🇰 HK 01","type":"Shadowsocks","alive":true,"udp":true,"history":[]}}}"#
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[{"index":0,"type":"DomainSuffix","payload":"example.com","proxy":"PROXY"}]}"#
                    } else if first_line.starts_with("GET /connections ") {
                        r#"{"downloadTotal":0,"uploadTotal":0,"connections":[]}"#
                    } else if first_line.contains("/delay?") {
                        r#"{"delay":74}"#
                    } else {
                        "{}"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("live");
        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        ctrl.attach_live_core(
            IpcEndpoint::Http(format!("http://{addr}")),
            Some("secret-xyz".to_string()),
        );

        for _ in 0..40 {
            if ctrl.snapshot_clone().core_version == "v1.19.1" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let epoch_before = ctrl.snapshot_clone().groups_structure_epoch;
        assert_eq!(ctrl.snapshot_clone().core_version, "v1.19.1");
        assert_eq!(ctrl.snapshot_clone().groups.len(), 1);

        ctrl.dispatch(CoreCommand::TestGroupDelay("PROXY".to_string()));
        for _ in 0..40 {
            let snap = ctrl.snapshot_clone();
            if !snap.groups[0].testing && snap.groups[0].all[0].delay_ms == Some(74) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let snap = ctrl.snapshot_clone();
        assert_eq!(snap.groups[0].all[0].delay_ms, Some(74));
        assert_eq!(snap.groups_structure_epoch, epoch_before);
        assert!(snap.delay_update_seq > 0);

        ctrl.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn live_memory_and_logs_ws_streams_update_snapshot_and_respect_hibernation() {
        use futures_util::SinkExt;
        use std::sync::atomic::AtomicUsize;
        use tokio_tungstenite::tungstenite::handshake::server::{
            Request as WsReq, Response as WsResp,
        };
        use tokio_tungstenite::tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut peek_buf = [0u8; 512];
                    let n = sock.peek(&mut peek_buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek_buf[..n]).into_owned();
                    let first_line = head.lines().next().unwrap_or("").to_string();

                    if first_line.starts_with("GET /memory ") || first_line.starts_with("GET /logs")
                    {
                        let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(
                            sock,
                            |req: &WsReq, resp: WsResp| {
                                let auth = req
                                    .headers()
                                    .get(
                                        tokio_tungstenite::tungstenite::http::header::AUTHORIZATION,
                                    )
                                    .and_then(|v| v.to_str().ok());
                                assert_eq!(auth, Some("Bearer ws-live-secret"));
                                Ok(resp)
                            },
                        )
                        .await
                        else {
                            return;
                        };
                        if first_line.starts_with("GET /memory ") {
                            let _ = ws
                                .send(Message::Text(r#"{"inuse":41943040,"oslimit":0}"#.into()))
                                .await;
                        } else {
                            let _ = ws
                                .send(Message::Text(
                                    r#"{"type":"info","payload":"mihomo core ready"}"#.into(),
                                ))
                                .await;
                            let _ = ws
                                .send(Message::Text(
                                    r#"{"type":"warning","payload":"fallback dns engaged"}"#.into(),
                                ))
                                .await;
                        }
                        // Keep socket open until client closes on detach/hibernate
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }

                    let mut sock = sock;
                    let mut buf = vec![0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.3"}"#
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{}}"#
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[]}"#
                    } else if first_line.starts_with("GET /connections ") {
                        r#"{"downloadTotal":0,"uploadTotal":0,"connections":[]}"#
                    } else {
                        "{}"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("ws_live");
        let notify_count = Arc::new(AtomicUsize::new(0));
        let notify_clone = Arc::clone(&notify_count);
        let ctrl = CoreController::new_with_hooks(
            data_dir.clone(),
            tokio::runtime::Handle::current(),
            None,
            Some(Arc::new(move || {
                notify_clone.fetch_add(1, Ordering::SeqCst);
            })),
        );

        ctrl.attach_live_core(
            IpcEndpoint::Http(format!("http://{addr}")),
            Some("ws-live-secret".to_string()),
        );

        for _ in 0..80 {
            let snap = ctrl.snapshot_clone();
            if snap.core_memory_bytes == 41_943_040 && snap.logs.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let snap = ctrl.snapshot_clone();
        assert_eq!(snap.core_memory_bytes, 41_943_040);
        assert_eq!(snap.logs.len(), 2);
        assert_eq!(snap.logs[0].payload, "mihomo core ready");
        assert_eq!(snap.logs[1].payload, "fallback dns engaged");
        assert_eq!(snap.logs[1].level, cm_types::LogLevel::Warning);
        assert!(notify_count.load(Ordering::SeqCst) > 0);

        // Hibernating suppresses further WS/telemetry UI notifications
        ctrl.set_ui_hibernating(true);
        tokio::time::sleep(Duration::from_millis(50)).await;
        let notifies_while_hibernating = notify_count.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            notifies_while_hibernating
        );

        // Detach resets core_memory_bytes and terminates WS streams cleanly
        ctrl.detach_live_core(None);
        assert_eq!(ctrl.snapshot_clone().core_memory_bytes, 0);

        ctrl.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn stop_vpn_with_backend_waits_for_platform_state_change_before_stopped() {
        use std::sync::atomic::AtomicUsize;

        struct MockBackend {
            stop_calls: Arc<AtomicUsize>,
        }
        impl VpnBackend for MockBackend {
            fn start_vpn(&self, _compiled_config_path: &Path, _ipc_secret: &str) -> Result<()> {
                Ok(())
            }
            fn stop_vpn(&self) -> Result<()> {
                self.stop_calls.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("stop_race");
        let stop_calls = Arc::new(AtomicUsize::new(0));
        let backend = Arc::new(MockBackend {
            stop_calls: Arc::clone(&stop_calls),
        });
        let ctrl = CoreController::new_with_hooks(
            data_dir.clone(),
            tokio::runtime::Handle::current(),
            Some(backend),
            None,
        );

        ctrl.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);
        assert_eq!(ctrl.snapshot_clone().vpn_state, VpnRuntimeState::Running);

        ctrl.dispatch(CoreCommand::StopVpn);
        for _ in 0..80 {
            if stop_calls.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(stop_calls.load(Ordering::SeqCst), 1);
        // Must remain Running until :vpn broadcasts VpnStateChanged { running: false }
        assert_eq!(ctrl.snapshot_clone().vpn_state, VpnRuntimeState::Running);

        // Once platform broadcast triggers detach_live_core(None), state transitions to Stopped
        ctrl.detach_live_core(None);
        assert_eq!(ctrl.snapshot_clone().vpn_state, VpnRuntimeState::Stopped);

        ctrl.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn update_app_config_patches_bind_address_with_allow_lan() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let patches: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let patches_srv = Arc::clone(&patches);

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let patches_conn = Arc::clone(&patches_srv);
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 2048];
                    let header_end = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
                    let first_line = head.lines().next().unwrap_or("");
                    let content_len = head
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    while raw.len() < header_end + content_len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                    }
                    if first_line.starts_with("PATCH /configs ") {
                        let body_bytes =
                            &raw[header_end..(header_end + content_len).min(raw.len())];
                        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body_bytes) {
                            patches_conn.lock().push(val);
                        }
                    }
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("patch_bind_addr");
        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        ctrl.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);

        let mut cfg_lan_on = ctrl.snapshot_clone().app_config;
        cfg_lan_on.allow_lan = true;
        ctrl.dispatch(CoreCommand::UpdateAppConfig(cfg_lan_on.clone()));

        for _ in 0..80 {
            if !patches.lock().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(patches.lock().len(), 1);
        assert_eq!(patches.lock()[0]["allow-lan"], serde_json::json!(true));
        assert_eq!(patches.lock()[0]["bind-address"], serde_json::json!("*"));
        assert_eq!(patches.lock()[0]["log-level"], serde_json::json!("info"));
        assert_eq!(
            patches.lock()[0]["log-max-entries"],
            serde_json::json!(cm_types::DEFAULT_LOG_MAX_ENTRIES)
        );

        let mut cfg_lan_off = cfg_lan_on;
        cfg_lan_off.allow_lan = false;
        ctrl.dispatch(CoreCommand::UpdateAppConfig(cfg_lan_off));

        for _ in 0..80 {
            if patches.lock().len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(patches.lock().len(), 2);
        assert_eq!(patches.lock()[1]["allow-lan"], serde_json::json!(false));
        assert_eq!(
            patches.lock()[1]["bind-address"],
            serde_json::json!("127.0.0.1")
        );

        ctrl.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn single_node_delay_test_preserves_in_progress_group_testing_state() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.35"}"#
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{"PROXY":{"name":"PROXY","type":"Selector","now":"🇭🇰 HK 01","all":["🇭🇰 HK 01","DIRECT"]},"🇭🇰 HK 01":{"name":"🇭🇰 HK 01","type":"Shadowsocks","alive":true,"udp":true,"history":[]}}}"#
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[]}"#
                    } else if first_line.starts_with("GET /connections ") {
                        r#"{"downloadTotal":0,"uploadTotal":0,"connections":[]}"#
                    } else if first_line.contains("/delay?") {
                        r#"{"delay":88}"#
                    } else {
                        "{}"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("single_node_delay");
        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        ctrl.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);

        for _ in 0..40 {
            if !ctrl.snapshot_clone().groups.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(ctrl.snapshot_clone().groups.len(), 1);

        // Simulate an in-progress group-wide delay test on PROXY
        let seq_before = {
            let snap_arc = ctrl.snapshot();
            let mut snap = snap_arc.write();
            let groups = Arc::make_mut(&mut snap.groups);
            groups[0].testing = true;
            groups[0].tested_count = 3;
            groups[0].total_test_count = 10;
            snap.delay_update_seq
        };

        ctrl.dispatch(CoreCommand::TestNodeDelay {
            group: "PROXY".to_string(),
            node: "🇭🇰 HK 01".to_string(),
        });

        for _ in 0..40 {
            if ctrl.snapshot_clone().delay_update_seq > seq_before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let snap = ctrl.snapshot_clone();
        assert!(snap.delay_update_seq > seq_before);
        assert_eq!(snap.groups[0].all[0].delay_ms, Some(88));
        assert!(snap.groups[0].all[0].alive);
        assert!(
            snap.groups[0].testing,
            "single-node delay probe must not clear in-progress group testing flag"
        );
        assert_eq!(
            snap.groups[0].tested_count, 3,
            "single-node delay probe must not overwrite in-progress group tested_count"
        );
        assert_eq!(snap.groups[0].total_test_count, 10);

        ctrl.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn offline_group_and_node_delay_tests_work_without_vpn() {
        let echo_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        let accept_task =
            tokio::spawn(async move { while let Ok((_sock, _)) = echo_listener.accept().await {} });

        let data_dir = temp_data_dir("offline_delay");
        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        let yaml = format!(
            "proxies:\n  - name: \"🇭🇰 Local Test\"\n    type: ss\n    server: 127.0.0.1\n    port: {echo_port}\n    cipher: aes-128-gcm\n    password: test\nproxy-groups:\n  - name: Proxy\n    type: select\n    proxies:\n      - \"🇭🇰 Local Test\"\n      - REJECT\nrules:\n  - MATCH,Proxy\n"
        );
        ctrl.dispatch(CoreCommand::ImportProfileYaml {
            name: "Offline".to_string(),
            yaml,
        });

        for _ in 0..40 {
            if !ctrl.snapshot_clone().groups.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(ctrl.snapshot_clone().groups.len(), 1);
        assert!(ctrl.snapshot_clone().groups[0].all[0].delay_ms.is_none());

        // Offline single-node delay test (VPN disconnected)
        ctrl.dispatch(CoreCommand::TestNodeDelay {
            group: "Proxy".to_string(),
            node: "🇭🇰 Local Test".to_string(),
        });
        for _ in 0..80 {
            if ctrl.snapshot_clone().groups[0].all[0].delay_ms.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let after_single = ctrl.snapshot_clone();
        assert!(
            after_single.groups[0].all[0]
                .delay_ms
                .is_some_and(|ms| ms >= 1),
            "offline single-node TCP RTT test must populate positive delay_ms"
        );
        assert!(after_single.groups[0].all[0].alive);

        // Offline group delay test (VPN disconnected)
        let seq_before = after_single.delay_update_seq;
        ctrl.dispatch(CoreCommand::TestGroupDelay("Proxy".to_string()));
        for _ in 0..80 {
            let s = ctrl.snapshot_clone();
            if s.delay_update_seq > seq_before
                && !s.groups[0].testing
                && s.groups[0].tested_count >= 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let after_group = ctrl.snapshot_clone();
        assert!(!after_group.groups[0].testing);
        assert_eq!(after_group.groups[0].tested_count, 2);
        assert!(after_group.groups[0].all[0].delay_ms.is_some());
        assert!(after_group.groups[0].all[1].delay_ms.is_none());

        ctrl.shutdown();
        accept_task.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn selected_nodes_persist_across_reopen_and_buffered_logs_sync() {
        let data_dir = temp_data_dir("persist_nodes_and_logs");
        let yaml = "proxies:\n  - name: \"🇭🇰 HK 01\"\n    type: ss\n    server: 1.1.1.1\n    port: 443\n  - name: \"🇯🇵 JP 02\"\n    type: ss\n    server: 1.1.1.2\n    port: 443\nproxy-groups:\n  - name: Proxy\n    type: select\n    proxies:\n      - \"🇭🇰 HK 01\"\n      - \"🇯🇵 JP 02\"\nrules:\n  - MATCH,Proxy\n";

        {
            let ctrl1 = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
            ctrl1.dispatch(CoreCommand::ImportProfileYaml {
                name: "Test".to_string(),
                yaml: yaml.to_string(),
            });
            for _ in 0..40 {
                if !ctrl1.snapshot_clone().groups.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            ctrl1.dispatch(CoreCommand::SelectProxy {
                group: "Proxy".to_string(),
                node: "🇯🇵 JP 02".to_string(),
            });
            for _ in 0..40 {
                if ctrl1.snapshot_clone().groups[0].now == "🇯🇵 JP 02" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            assert_eq!(ctrl1.snapshot_clone().groups[0].now, "🇯🇵 JP 02");
            ctrl1.shutdown();
        }

        // Simulate GUI killed and reopened: offline preview must restore selected node JP 02
        let ctrl2 = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        assert_eq!(ctrl2.snapshot_clone().groups[0].now, "🇯🇵 JP 02");

        // Verify /cm-logs buffered log recovery on attach
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.35"}"#
                    } else if first_line.starts_with("GET /configs ") {
                        r#"{"mode":"global"}"#
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{"Proxy":{"name":"Proxy","type":"Selector","now":"🇯🇵 JP 02","all":["🇭🇰 HK 01","🇯🇵 JP 02"]},"🇭🇰 HK 01":{"name":"🇭🇰 HK 01","type":"Shadowsocks","alive":true,"udp":true,"history":[]},"🇯🇵 JP 02":{"name":"🇯🇵 JP 02","type":"Shadowsocks","alive":true,"udp":true,"history":[{"delay":42}]}}}"#
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[]}"#
                    } else if first_line.starts_with("GET /connections ") {
                        r#"{"downloadTotal":0,"uploadTotal":0,"connections":[]}"#
                    } else if first_line.starts_with("GET /cm-logs ") {
                        r#"{"seq":2,"logs":[{"time":"11:15:00","type":"info","payload":"Mihomo started"},{"time":"11:15:01","type":"warning","payload":"[TCP] example.com -> Proxy"}]}"#
                    } else {
                        "{}"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        ctrl2.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);
        for _ in 0..60 {
            let s = ctrl2.snapshot_clone();
            if s.logs.len() >= 2 && s.outbound_mode == OutboundMode::Global {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let snap = ctrl2.snapshot_clone();
        assert_eq!(snap.outbound_mode, OutboundMode::Global);
        assert_eq!(snap.groups[0].now, "🇯🇵 JP 02");
        assert_eq!(snap.logs.len(), 2);
        assert!(snap.logs[1].payload.contains("example.com"));

        ctrl2.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn offline_delay_cache_survives_connect_and_disconnect() {
        let data_dir = temp_data_dir("delay_cache");

        // Bind a local TCP listener so offline TCP RTT probe succeeds deterministically.
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        let echo_task =
            tokio::spawn(async move { while let Ok((_sock, _)) = echo.accept().await {} });

        let sample_yaml = format!(
            r#"
proxies:
  - name: "🇭🇰 HK Cached"
    type: ss
    server: 127.0.0.1
    port: {echo_port}
  - name: "🇯🇵 JP Live"
    type: ss
    server: 127.0.0.1
    port: {echo_port}
proxy-groups:
  - name: "Proxy"
    type: select
    proxies:
      - "🇭🇰 HK Cached"
      - "🇯🇵 JP Live"
rules:
  - MATCH,Proxy
"#
        );

        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        ctrl.dispatch(CoreCommand::ImportProfileYaml {
            name: "CacheTest".to_string(),
            yaml: sample_yaml,
        });
        for _ in 0..40 {
            if !ctrl.snapshot_clone().groups.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        // Run offline delay test before VPN connects.
        ctrl.dispatch(CoreCommand::TestNodeDelay {
            group: "Proxy".to_string(),
            node: "🇭🇰 HK Cached".to_string(),
        });
        for _ in 0..40 {
            if ctrl.snapshot_clone().groups[0].all[0].delay_ms.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let offline_delay = ctrl.snapshot_clone().groups[0].all[0]
            .delay_ms
            .expect("offline delay measured");
        assert!(offline_delay >= 1);

        // Connect to a fresh live Mihomo mock whose `/proxies` has empty history for HK Cached
        // and a fresh live delay (88ms) for JP Live.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.35"}"#
                    } else if first_line.starts_with("GET /configs ") {
                        r#"{"mode":"rule"}"#
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{"Proxy":{"name":"Proxy","type":"Selector","now":"🇭🇰 HK Cached","all":["🇭🇰 HK Cached","🇯🇵 JP Live"]},"🇭🇰 HK Cached":{"name":"🇭🇰 HK Cached","type":"Shadowsocks","alive":true,"udp":true,"history":[]},"🇯🇵 JP Live":{"name":"🇯🇵 JP Live","type":"Shadowsocks","alive":true,"udp":true,"history":[{"delay":88}]}}}"#
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[]}"#
                    } else if first_line.starts_with("GET /connections ") {
                        r#"{"downloadTotal":0,"uploadTotal":0,"connections":[]}"#
                    } else if first_line.starts_with("GET /cm-logs ") {
                        r#"{"seq":0,"logs":[]}"#
                    } else {
                        "{}"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        ctrl.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);
        for _ in 0..60 {
            let s = ctrl.snapshot_clone();
            if s.core_version == "v1.19.35" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let live_snap = ctrl.snapshot_clone();
        let hk_live = live_snap.groups[0]
            .all
            .iter()
            .find(|n| n.name == "🇭🇰 HK Cached")
            .unwrap();
        let jp_live = live_snap.groups[0]
            .all
            .iter()
            .find(|n| n.name == "🇯🇵 JP Live")
            .unwrap();
        assert_eq!(
            hk_live.delay_ms,
            Some(offline_delay),
            "previously tested delay cache must not vanish after connecting"
        );
        assert_eq!(jp_live.delay_ms, Some(88));

        // Disconnecting back to offline preview must retain BOTH delays as well.
        ctrl.detach_live_core(None);
        let offline_after = ctrl.snapshot_clone();
        assert_eq!(
            offline_after.groups[0]
                .all
                .iter()
                .find(|n| n.name == "🇭🇰 HK Cached")
                .unwrap()
                .delay_ms,
            Some(offline_delay)
        );
        assert_eq!(
            offline_after.groups[0]
                .all
                .iter()
                .find(|n| n.name == "🇯🇵 JP Live")
                .unwrap()
                .delay_ms,
            Some(88)
        );

        ctrl.shutdown();
        server.abort();
        echo_task.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn cm_stats_skips_heavy_diagnostics_until_opened_and_clears_apps() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let conns_hits = Arc::new(AtomicUsize::new(0));
        let ws_hits = Arc::new(AtomicUsize::new(0));
        let return_active_conn = Arc::new(AtomicBool::new(true));

        let conns_hits_srv = Arc::clone(&conns_hits);
        let ws_hits_srv = Arc::clone(&ws_hits);
        let active_flag_srv = Arc::clone(&return_active_conn);

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let conns_hits_c = Arc::clone(&conns_hits_srv);
                let ws_hits_c = Arc::clone(&ws_hits_srv);
                let active_c = Arc::clone(&active_flag_srv);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.starts_with("GET /memory") || first_line.starts_with("GET /logs")
                    {
                        ws_hits_c.fetch_add(1, Ordering::SeqCst);
                    }
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.35"}"#
                    } else if first_line.starts_with("GET /configs ") {
                        r#"{"mode":"rule"}"#
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{}}"#
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[]}"#
                    } else if first_line.starts_with("GET /cm-stats ") {
                        r#"{"up":2048,"down":4096,"conns":7,"inuse":16777216,"logSeq":3}"#
                    } else if first_line.starts_with("GET /connections ") {
                        conns_hits_c.fetch_add(1, Ordering::SeqCst);
                        if active_c.load(Ordering::Acquire) {
                            r#"{"connections":[{"id":"conn-1","metadata":{"host":"example.com","destinationPort":"443","network":"tcp","type":"TUN","process":"browser"},"rule":"Match","rulePayload":"","chains":["PROXY"],"upload":10,"download":20,"start":"2026-01-01T00:00:00Z"}]}"#
                        } else {
                            r#"{"connections":[]}"#
                        }
                    } else if first_line.starts_with("GET /cm-logs?since=3 ") {
                        r#"{"seq":3,"unchanged":true}"#
                    } else if first_line.starts_with("GET /cm-logs") {
                        r#"{"seq":3,"unchanged":false,"logs":[{"time":"12:00:00","type":"info","payload":"core ok"}]}"#
                    } else {
                        "{}"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("cm_stats_diag");
        let notifies = Arc::new(AtomicUsize::new(0));
        let notifies_cb = Arc::clone(&notifies);
        let ctrl = CoreController::new_with_hooks(
            data_dir.clone(),
            tokio::runtime::Handle::current(),
            None,
            Some(Arc::new(move || {
                notifies_cb.fetch_add(1, Ordering::SeqCst);
            })),
        );

        // Installed apps set + clear releases Arc<Vec> and notifies UI
        ctrl.set_installed_apps(vec![InstalledAppInfo::from_package_and_label(
            "com.example.app",
            "Example",
            false,
        )]);
        assert_eq!(ctrl.snapshot_clone().installed_apps.len(), 1);
        let before_clear = notifies.load(Ordering::SeqCst);
        ctrl.clear_installed_apps();
        assert!(ctrl.snapshot_clone().installed_apps.is_empty());
        assert!(notifies.load(Ordering::SeqCst) > before_clear);

        ctrl.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);
        for _ in 0..60 {
            let s = ctrl.snapshot_clone();
            if s.core_version == "v1.19.35" && s.core_memory_bytes == 16_777_216 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let home_snap = ctrl.snapshot_clone();
        assert_eq!(home_snap.core_memory_bytes, 16_777_216);
        assert_eq!(home_snap.up_bps, 2048);
        assert_eq!(home_snap.down_bps, 4096);
        assert_eq!(ctrl.active_connection_count(), 7);
        assert_eq!(
            conns_hits.load(Ordering::SeqCst),
            0,
            "/connections must not be polled when diagnostics_open is false and /cm-stats works"
        );
        assert_eq!(
            ws_hits.load(Ordering::SeqCst),
            0,
            "legacy /memory and /logs WS must not be opened when /cm-stats succeeds"
        );

        // Opening diagnostics immediately wakes a refresh of /connections and /cm-logs
        ctrl.set_diagnostics_open(true);
        for _ in 0..60 {
            let s = ctrl.snapshot_clone();
            if s.connections.len() == 1 && s.logs.len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let diag_snap = ctrl.snapshot_clone();
        assert_eq!(diag_snap.connections.len(), 1);
        assert_eq!(diag_snap.connections[0].host, "example.com");
        assert_eq!(diag_snap.logs.len(), 1);
        assert_eq!(diag_snap.logs[0].payload, "core ok");

        // Move conn-1 to closed state, then close diagnostics -> closed entries cleared
        return_active_conn.store(false, Ordering::Release);
        ctrl.set_diagnostics_open(true); // wake immediate refresh
        for _ in 0..60 {
            let s = ctrl.snapshot_clone();
            if s.connections.iter().any(|c| c.closed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(ctrl.snapshot_clone().connections.iter().any(|c| c.closed));

        ctrl.set_diagnostics_open(false);
        assert!(ctrl.snapshot_clone().connections.iter().all(|c| !c.closed));

        ctrl.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn live_tcping_uses_proxy_addrs_and_preserves_cache_over_mihomo_history() {
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        let echo_task = tokio::spawn(async move { while let Ok((_s, _)) = echo.accept().await {} });

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url_delay_hits = Arc::new(AtomicUsize::new(0));
        let url_delay_hits_srv = Arc::clone(&url_delay_hits);

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let hits = Arc::clone(&url_delay_hits_srv);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.35"}"#.to_string()
                    } else if first_line.starts_with("GET /configs ") {
                        r#"{"mode":"rule"}"#.to_string()
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{"PROXY":{"name":"PROXY","type":"Selector","now":"Provider-HK","all":["Provider-HK","Provider-HK"]},"Provider-HK":{"name":"Provider-HK","type":"Shadowsocks","alive":true,"udp":true,"history":[{"delay":999}]}}}"#.to_string()
                    } else if first_line.starts_with("GET /cm-proxy-addrs ") {
                        format!(r#"{{"Provider-HK":"127.0.0.1:{echo_port}"}}"#)
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[]}"#.to_string()
                    } else if first_line.starts_with("GET /cm-stats ") {
                        r#"{"up":0,"down":0,"conns":0,"inuse":1024,"logSeq":0}"#.to_string()
                    } else if first_line.contains("/delay?") {
                        hits.fetch_add(1, Ordering::SeqCst);
                        r#"{"delay":999}"#.to_string()
                    } else {
                        "{}".to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("live_tcping");
        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        let mut cfg = ctrl.snapshot_clone().app_config;
        cfg.delay_test_method = DelayTestMethod::Tcping;
        cfg.delay_test_concurrency = 4;
        ctrl.dispatch(CoreCommand::UpdateAppConfig(cfg));
        ctrl.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);

        for _ in 0..60 {
            let s = ctrl.snapshot_clone();
            if s.app_config.delay_test_method == DelayTestMethod::Tcping && !s.groups.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let seq_before = ctrl.snapshot_clone().delay_update_seq;
        ctrl.dispatch(CoreCommand::TestGroupDelay("PROXY".to_string()));
        for _ in 0..80 {
            let s = ctrl.snapshot_clone();
            if s.delay_update_seq > seq_before && !s.groups[0].testing {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let after_test = ctrl.snapshot_clone();
        // Duplicate node names in group must be deduplicated cleanly
        assert_eq!(after_test.groups[0].total_test_count, 1);
        assert_eq!(after_test.groups[0].tested_count, 1);
        let measured = after_test.groups[0].all[0]
            .delay_ms
            .expect("live TCPing measured via /cm-proxy-addrs");
        assert!((1..500).contains(&measured), "measured={measured}");
        assert_eq!(
            url_delay_hits.load(Ordering::SeqCst),
            0,
            "Tcping mode must not invoke Mihomo /proxies/.../delay URL test"
        );

        // Subsequent live refresh must prefer fresh local TCPing cache over stale 999ms history
        let seq_before_refresh = after_test.delay_update_seq;
        ctrl.dispatch(CoreCommand::RefreshAll);
        for _ in 0..60 {
            if ctrl.snapshot_clone().delay_update_seq > seq_before_refresh {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(
            ctrl.snapshot_clone().groups[0].all[0].delay_ms,
            Some(measured)
        );

        ctrl.shutdown();
        server.abort();
        echo_task.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[tokio::test]
    async fn single_node_delay_test_does_not_block_command_loop() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    if first_line.contains("/delay?") {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                    }
                    let body = if first_line.starts_with("GET /version ") {
                        r#"{"version":"v1.19.35"}"#
                    } else if first_line.starts_with("GET /proxies ") {
                        r#"{"proxies":{"PROXY":{"name":"PROXY","type":"Selector","now":"N1","all":["N1","N2"]},"N1":{"name":"N1","type":"Shadowsocks","alive":true,"udp":true,"history":[]},"N2":{"name":"N2","type":"Shadowsocks","alive":true,"udp":true,"history":[]}}}"#
                    } else if first_line.starts_with("GET /rules ") {
                        r#"{"rules":[]}"#
                    } else if first_line.starts_with("GET /cm-stats ") {
                        r#"{"up":0,"down":0,"conns":0,"inuse":1024,"logSeq":0}"#
                    } else if first_line.contains("/delay?") {
                        r#"{"delay":65}"#
                    } else {
                        "{}"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let data_dir = temp_data_dir("non_blocking_probe");
        let ctrl = CoreController::new(data_dir.clone(), tokio::runtime::Handle::current());
        ctrl.attach_live_core(IpcEndpoint::Http(format!("http://{addr}")), None);
        for _ in 0..60 {
            if !ctrl.snapshot_clone().groups.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let started = Instant::now();
        ctrl.dispatch(CoreCommand::TestNodeDelay {
            group: "PROXY".to_string(),
            node: "N1".to_string(),
        });
        ctrl.dispatch(CoreCommand::SelectProxy {
            group: "PROXY".to_string(),
            node: "N2".to_string(),
        });

        for _ in 0..40 {
            if ctrl.snapshot_clone().groups[0].now == "N2" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ctrl.snapshot_clone().groups[0].now, "N2");
        assert!(
            started.elapsed() < Duration::from_millis(250),
            "SelectProxy was blocked behind slow TestNodeDelay ({:?})",
            started.elapsed()
        );

        for _ in 0..60 {
            if ctrl.snapshot_clone().groups[0].all[0].delay_ms == Some(65) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(ctrl.snapshot_clone().groups[0].all[0].delay_ms, Some(65));

        ctrl.shutdown();
        server.abort();
        let _ = fs::remove_dir_all(&data_dir);
    }
}
