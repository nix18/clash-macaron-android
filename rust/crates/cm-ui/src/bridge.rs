use crate::format::{
    delay_test_method_to_int, format_delay_ms, format_display_with_iso, format_profile_meta,
    format_profile_quota, format_uptime, int_to_delay_test_method, int_to_mode,
    int_to_per_app_mode, int_to_theme, log_level_to_code, mode_to_int, next_language,
    normalize_delay_concurrency, notice_duration_ms, notice_tone_to_int, parse_initial_locale,
    parse_language_code, per_app_mode_to_int, rule_type_hue, theme_to_int,
    vpn_state_to_int_and_label,
};
use crate::{
    ConnectionRowItem, I18n, InstalledAppRowItem, LogRowItem, MainWindow, PlatformActions,
    ProfileRowItem, ProxyRowItem, RouteHopItem, RuleRowItem, Theme,
};
use cm_core::{
    fuzzy, normalize_delay_test_url, select_china_bypass_packages,
    select_recommended_proxy_packages, CoreController, APP_CURRENT_VERSION,
};
use cm_types::{
    format_bytes, format_speed, AppConfig, AppLanguage, AppTheme, ConnectionView, CoreCommand,
    InstalledAppInfo, LogEntry, NoticeTone, OutboundMode, PerAppProxyMode, ProfileItem,
    ProxyGroupView, ProxyNodeView, RuleView, UiSnapshot, UpdateStatus,
};
use parking_lot::Mutex;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const BACK_DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);
const MAX_DISPLAY_RULES: usize = 400;
const PROXY_HEADER_ROW_H: f32 = 64.0;
const PROXY_NODE_ROW_H: f32 = 60.0;
const PROXY_ROW_SPACING: f32 = 8.0;
const PROXY_LIST_BOTTOM_PADDING: f32 = 16.0;

struct ProxySyncKey {
    groups: Weak<Vec<ProxyGroupView>>,
    groups_structure_epoch: u64,
    delay_update_seq: u64,
    view_rev: u64,
}

struct ProfilesSyncKey {
    profiles: Weak<Vec<ProfileItem>>,
    active_profile_id: Option<String>,
    language: AppLanguage,
}

struct RulesSyncKey {
    rules: Weak<Vec<RuleView>>,
    view_rev: u64,
}

struct AppsSyncKey {
    installed_apps: Weak<Vec<InstalledAppInfo>>,
    view_rev: u64,
}

struct ConnectionsSyncKey {
    connections: Weak<Vec<ConnectionView>>,
}

struct LogsSyncKey {
    logs: Weak<VecDeque<LogEntry>>,
    view_rev: u64,
}

fn weak_matches_arc<T>(weak: &Weak<T>, arc: &Arc<T>) -> bool {
    weak.strong_count() > 0 && std::ptr::eq(weak.as_ptr(), Arc::as_ptr(arc))
}

pub struct UiLocalState {
    pub system_dark: bool,
    pub last_applied_system_bars_dark: Option<bool>,
    pub last_applied_hide_from_recents: Option<bool>,
    pub last_applied_delay_test_url: Option<String>,
    pub last_groups_epoch: Option<u64>,
    pub expanded_groups: HashSet<String>,
    pub proxy_search: String,
    pub proxy_sort_mode: i32,
    pub proxy_hide_offline: bool,
    pub rule_search: String,
    pub app_search: String,
    pub app_show_system: bool,
    pub last_installed_app_count: usize,
    pub log_level_filter: i32,
    pub last_notice_id: u64,
    pub local_notice_active: bool,
    pub last_back_press: Option<Instant>,
    pub battery_checked_once: bool,
    pub force_battery_check: bool,
    pub private_dns_checked_once: bool,
    pub force_private_dns_check: bool,
    pub last_private_dns_mode: i32,
    pub last_checked_tab: i32,
    pub models_evicted: bool,
    pub proxy_view_rev: u64,
    pub rule_view_rev: u64,
    pub app_view_rev: u64,
    pub log_view_rev: u64,
    last_proxy_sync: Option<ProxySyncKey>,
    last_profiles_sync: Option<ProfilesSyncKey>,
    last_rules_sync: Option<RulesSyncKey>,
    last_apps_sync: Option<AppsSyncKey>,
    last_connections_sync: Option<ConnectionsSyncKey>,
    last_logs_sync: Option<LogsSyncKey>,
    pub effective_config: AppConfig,
    pub last_synced_config: AppConfig,
    pub pending_config_target: Option<(AppConfig, Instant)>,
    pub effective_mode: OutboundMode,
    pub last_synced_mode: OutboundMode,
    pub pending_mode_target: Option<(OutboundMode, Instant)>,
}

impl UiLocalState {
    pub fn new(
        initial_snap: &UiSnapshot,
        system_dark: bool,
        initial_locale_tag: &str,
        apply_initial_locale: bool,
    ) -> Self {
        let mut effective_config = initial_snap.app_config.clone();
        if apply_initial_locale && !initial_locale_tag.trim().is_empty() {
            effective_config.language = parse_initial_locale(initial_locale_tag);
        }
        Self {
            system_dark,
            last_applied_system_bars_dark: None,
            last_applied_hide_from_recents: None,
            last_applied_delay_test_url: None,
            last_groups_epoch: None,
            expanded_groups: HashSet::new(),
            proxy_search: String::new(),
            proxy_sort_mode: 0,
            proxy_hide_offline: false,
            rule_search: String::new(),
            app_search: String::new(),
            app_show_system: false,
            last_installed_app_count: initial_snap.installed_apps.len(),
            log_level_filter: 0,
            last_notice_id: 0,
            local_notice_active: false,
            last_back_press: None,
            battery_checked_once: false,
            force_battery_check: false,
            private_dns_checked_once: false,
            force_private_dns_check: false,
            last_private_dns_mode: 0,
            last_checked_tab: -1,
            models_evicted: false,
            proxy_view_rev: 0,
            rule_view_rev: 0,
            app_view_rev: 0,
            log_view_rev: 0,
            last_proxy_sync: None,
            last_profiles_sync: None,
            last_rules_sync: None,
            last_apps_sync: None,
            last_connections_sync: None,
            last_logs_sync: None,
            effective_config,
            last_synced_config: initial_snap.app_config.clone(),
            pending_config_target: None,
            effective_mode: initial_snap.outbound_mode,
            last_synced_mode: initial_snap.outbound_mode,
            pending_mode_target: None,
        }
    }

    pub fn resolved_is_dark(&self) -> bool {
        match self.effective_config.theme {
            AppTheme::System => self.system_dark,
            AppTheme::Light => false,
            AppTheme::Dark => true,
        }
    }
}

pub fn show_local_notice(
    window: &MainWindow,
    state: &Mutex<UiLocalState>,
    tone: NoticeTone,
    message: impl Into<String>,
) {
    state.lock().local_notice_active = true;
    window.set_notice_tone(notice_tone_to_int(tone));
    window.set_notice_text(SharedString::from(message.into()));
    window.set_notice_total_ms(notice_duration_ms(tone));
    window.set_notice_elapsed_ms(0);
    window.set_notice_visible(true);
}

pub fn apply_appearance_and_config(window: &MainWindow, st: &mut UiLocalState) -> Option<bool> {
    let is_dark = st.resolved_is_dark();
    let theme = window.global::<Theme>();
    theme.set_is_dark(is_dark);
    theme.set_reduce_animations(st.effective_config.reduce_animations);

    let i18n = window.global::<I18n>();
    i18n.set_lang(SharedString::from(st.effective_config.language.as_str()));

    window.set_theme_mode(theme_to_int(st.effective_config.theme));
    window.set_per_app_mode(per_app_mode_to_int(st.effective_config.per_app_mode));
    window.set_per_app_selected_count(st.effective_config.per_app_packages.len() as i32);
    window.set_bypass_lan(st.effective_config.bypass_lan);
    window.set_allow_bypass(st.effective_config.allow_bypass);
    window.set_ipv6(st.effective_config.ipv6);
    window.set_auto_connect_on_boot(st.effective_config.auto_connect_on_boot);
    window.set_hide_from_recents(st.effective_config.hide_from_recents);
    window.set_auto_check_update(st.effective_config.auto_check_update);
    window.set_update_check_interval_hours(
        st.effective_config.effective_update_check_interval_hours() as i32,
    );
    window.set_allow_lan(st.effective_config.allow_lan);
    window.set_delay_test_method(delay_test_method_to_int(
        st.effective_config.delay_test_method,
    ));
    let delay_url = &st.effective_config.delay_test_url;
    if window.get_delay_test_url().as_str() != delay_url {
        window.set_delay_test_url(SharedString::from(delay_url.as_str()));
    }
    if st.last_applied_delay_test_url.as_deref() != Some(delay_url.as_str()) {
        st.last_applied_delay_test_url = Some(delay_url.clone());
        window.set_delay_test_url_text(SharedString::from(delay_url.as_str()));
    }
    window.set_delay_test_concurrency(i32::from(st.effective_config.delay_test_concurrency));
    window.set_log_level(SharedString::from(
        st.effective_config.effective_log_level(),
    ));
    window.set_log_max_entries(st.effective_config.effective_log_max_entries() as i32);

    let port_str = st.effective_config.mixed_port.to_string();
    if window.get_mixed_port_text().as_str() != port_str {
        window.set_mixed_port_text(SharedString::from(port_str));
    }

    if st.last_applied_system_bars_dark != Some(is_dark) {
        st.last_applied_system_bars_dark = Some(is_dark);
        Some(is_dark)
    } else {
        None
    }
}

fn select_primary_group(groups: &[ProxyGroupView], mode: OutboundMode) -> Option<&ProxyGroupView> {
    if mode == OutboundMode::Global {
        if let Some(g) = groups
            .iter()
            .find(|g| g.name.eq_ignore_ascii_case("GLOBAL"))
        {
            return Some(g);
        }
    }
    groups
        .iter()
        .find(|g| !g.hidden && !g.name.eq_ignore_ascii_case("GLOBAL"))
        .or_else(|| groups.iter().find(|g| !g.hidden))
        .or_else(|| groups.first())
}

fn sort_nodes(nodes: &mut Vec<&ProxyNodeView>, sort_mode: i32) {
    match sort_mode {
        1 => {
            nodes.sort_by(|a, b| {
                let key = |n: &ProxyNodeView| -> (u8, u32) {
                    if !n.alive {
                        (2, u32::MAX)
                    } else if let Some(ms) = n.delay_ms {
                        if ms == 0 {
                            (2, u32::MAX)
                        } else {
                            (0, ms)
                        }
                    } else {
                        (1, u32::MAX)
                    }
                };
                key(a).cmp(&key(b)).then_with(|| {
                    a.display_name
                        .to_lowercase()
                        .cmp(&b.display_name.to_lowercase())
                })
            });
        }
        2 => {
            nodes.sort_by(|a, b| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            });
        }
        _ => {}
    }
}

fn node_leading_badge(node: &ProxyNodeView) -> String {
    if let Some(ref iso) = node.region_badge {
        let trimmed = iso.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if node.name.eq_ignore_ascii_case("DIRECT") {
        return "DR".to_string();
    }
    if node.name.eq_ignore_ascii_case("REJECT") || node.name.eq_ignore_ascii_case("REJECT-DROP") {
        return "RJ".to_string();
    }
    let lower = node.proxy_type.trim().to_ascii_lowercase();
    match lower.as_str() {
        "direct" => "DR".to_string(),
        "reject" | "rejectdrop" | "reject-drop" => "RJ".to_string(),
        "selector" | "select" | "urltest" | "url-test" | "fallback" | "loadbalance"
        | "load-balance" => "GP".to_string(),
        "shadowsocks" | "ss" => "SS".to_string(),
        "shadowsocksr" | "ssr" => "SR".to_string(),
        "vmess" => "VM".to_string(),
        "vless" => "VL".to_string(),
        "trojan" => "TR".to_string(),
        "hysteria" | "hysteria2" | "hy2" => "HY".to_string(),
        "tuic" => "TU".to_string(),
        "wireguard" | "wg" => "WG".to_string(),
        "anytls" => "AT".to_string(),
        "socks5" | "http" | "proxy" => "PX".to_string(),
        _ => {
            let code: String = node
                .proxy_type
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(2)
                .collect::<String>()
                .to_ascii_uppercase();
            if code.is_empty() {
                "ND".to_string()
            } else {
                code
            }
        }
    }
}

fn build_proxy_rows(snap: &UiSnapshot, st: &UiLocalState) -> Vec<ProxyRowItem> {
    let mut rows = Vec::new();
    let search = st.proxy_search.trim();
    let searching = !search.is_empty();

    for group in snap.groups.iter().filter(|g| !g.hidden) {
        let mut filtered: Vec<&ProxyNodeView> = if searching {
            fuzzy::filter_proxy_nodes(&group.all, search)
        } else {
            group.all.iter().collect()
        };

        if st.proxy_hide_offline {
            filtered.retain(|n| n.alive && n.delay_ms != Some(0));
        }

        if searching && filtered.is_empty() && !fuzzy::fuzzy_matches(search, &group.name) {
            continue;
        }

        if !searching || st.proxy_sort_mode != 0 {
            sort_nodes(&mut filtered, st.proxy_sort_mode);
        }

        let is_expanded = if searching {
            !filtered.is_empty()
        } else {
            st.expanded_groups.contains(&group.name)
        };

        let progress_text = if group.testing && group.total_test_count > 0 {
            format!("{}/{}", group.tested_count, group.total_test_count)
        } else {
            String::new()
        };

        rows.push(ProxyRowItem {
            is_header: true,
            group_name: SharedString::from(&group.name),
            group_type: SharedString::from(&group.group_type),
            group_now: SharedString::from(format_display_with_iso(&group.now)),
            group_expanded: is_expanded,
            group_testing: group.testing,
            group_progress_text: SharedString::from(progress_text),
            group_node_count: filtered.len() as i32,
            node_name: SharedString::default(),
            node_display_name: SharedString::default(),
            region_badge: SharedString::default(),
            protocol_tag: SharedString::default(),
            udp: false,
            delay_text: SharedString::default(),
            delay_tier: 3,
            is_selected: false,
            alive: true,
        });

        if is_expanded {
            for node in filtered {
                let (delay_text, delay_tier) = format_delay_ms(node.delay_ms, node.alive);
                rows.push(ProxyRowItem {
                    is_header: false,
                    group_name: SharedString::from(&group.name),
                    group_type: SharedString::default(),
                    group_now: SharedString::default(),
                    group_expanded: false,
                    group_testing: false,
                    group_progress_text: SharedString::default(),
                    group_node_count: 0,
                    node_name: SharedString::from(&node.name),
                    node_display_name: SharedString::from(&node.display_name),
                    region_badge: SharedString::from(node_leading_badge(node)),
                    protocol_tag: SharedString::from(&node.proxy_type),
                    udp: node.udp,
                    delay_text: SharedString::from(delay_text),
                    delay_tier,
                    is_selected: group.now == node.name,
                    alive: node.alive,
                });
            }
        }
    }

    rows
}

fn build_profile_rows(snap: &UiSnapshot, st: &UiLocalState) -> Vec<ProfileRowItem> {
    let lang = st.effective_config.language;
    snap.profiles
        .iter()
        .map(|item| {
            let is_active = snap.active_profile_id.as_deref() == Some(item.id.as_str());
            let (quota_text, quota_ratio) = format_profile_quota(item.sub_info.as_ref());
            let can_refresh = item
                .url
                .as_deref()
                .map(|u| !u.trim().is_empty())
                .unwrap_or(false);
            ProfileRowItem {
                id: SharedString::from(&item.id),
                name: SharedString::from(&item.name),
                profile_type: SharedString::from(&item.profile_type),
                url: SharedString::from(item.url.as_deref().unwrap_or("")),
                is_active,
                meta_text: SharedString::from(format_profile_meta(
                    item.node_count,
                    item.rule_count,
                    lang,
                )),
                quota_text: SharedString::from(quota_text),
                quota_ratio,
                can_refresh,
            }
        })
        .collect()
}

fn build_rule_rows(snap: &UiSnapshot, st: &UiLocalState) -> Vec<RuleRowItem> {
    let matched = fuzzy::filter_rules(&snap.rules, &st.rule_search);
    matched
        .into_iter()
        .take(MAX_DISPLAY_RULES)
        .map(|r| RuleRowItem {
            index: r.index as i32,
            rule_type: SharedString::from(&r.rule_type),
            payload: SharedString::from(&r.payload),
            proxy: SharedString::from(format_display_with_iso(&r.proxy)),
            disabled: r.disabled,
            hit_count: r.hit_count.min(i32::MAX as u64) as i32,
            badge_hue: rule_type_hue(&r.rule_type),
        })
        .collect()
}

fn build_installed_app_rows(snap: &UiSnapshot, st: &UiLocalState) -> Vec<InstalledAppRowItem> {
    let selected: HashSet<&str> = st
        .effective_config
        .per_app_packages
        .iter()
        .map(String::as_str)
        .collect();
    let mut rows: Vec<InstalledAppRowItem> =
        fuzzy::filter_installed_apps(&snap.installed_apps, &st.app_search, true)
            .into_iter()
            .filter_map(|app| {
                let is_selected = selected.contains(app.package_name.as_str());
                if !st.app_show_system && app.is_system && !is_selected {
                    return None;
                }
                Some(InstalledAppRowItem {
                    package_name: SharedString::from(&app.package_name),
                    label: SharedString::from(&app.label),
                    monogram: SharedString::from(&app.monogram),
                    hue_index: i32::from(app.hue_index % 5),
                    is_system: app.is_system,
                    selected: is_selected,
                })
            })
            .collect();
    if st.app_search.trim().is_empty() {
        rows.sort_by_key(|row| !row.selected);
    }
    rows
}

fn build_connection_rows(snap: &UiSnapshot) -> Vec<ConnectionRowItem> {
    snap.connections
        .iter()
        .map(|c| {
            let mut meta_parts = Vec::new();
            if !c.network.is_empty() {
                meta_parts.push(c.network.to_ascii_uppercase());
            }
            if !c.conn_type.is_empty() {
                meta_parts.push(c.conn_type.clone());
            }
            if !c.process.is_empty() {
                meta_parts.push(c.process.clone());
            }
            if !c.rule.is_empty() {
                if c.rule_payload.is_empty() {
                    meta_parts.push(c.rule.clone());
                } else {
                    meta_parts.push(format!("{}:{}", c.rule, c.rule_payload));
                }
            }
            ConnectionRowItem {
                id: SharedString::from(&c.id),
                target: SharedString::from(c.display_target()),
                meta: SharedString::from(meta_parts.join(" · ")),
                chain: SharedString::from(
                    c.chains
                        .iter()
                        .map(|s| format_display_with_iso(s))
                        .collect::<Vec<_>>()
                        .join(" -> "),
                ),
                traffic: SharedString::from(format!(
                    "DL {} / UL {}",
                    format_bytes(c.download),
                    format_bytes(c.upload)
                )),
                closed: c.closed,
            }
        })
        .collect()
}

fn build_log_rows(snap: &UiSnapshot, log_filter: i32) -> Vec<LogRowItem> {
    let max_display = snap.app_config.effective_log_max_entries();
    snap.logs
        .iter()
        .rev()
        .filter(|entry| {
            let code = log_level_to_code(entry.level);
            match log_filter {
                4 => code == 0,
                1 => code >= 1,
                2 => code >= 2,
                3 => code >= 3,
                _ => true,
            }
        })
        .take(max_display)
        .map(|entry| LogRowItem {
            time: SharedString::from(&entry.time),
            level: SharedString::from(entry.level.as_str().to_ascii_uppercase()),
            level_code: log_level_to_code(entry.level),
            payload: SharedString::from(&entry.payload),
        })
        .collect()
}

/// Projects the latest immutable `UiSnapshot` + local UI presentation state into `MainWindow`.
pub fn sync_window_from_snapshot(
    window: &MainWindow,
    controller: &CoreController,
    platform: &dyn PlatformActions,
    state: &Mutex<UiLocalState>,
) {
    let snap = controller.snapshot_clone();
    let mut st = state.lock();

    // Sync config/mode from core while respecting in-flight optimistic UI mutations
    let now = Instant::now();
    if let Some((ref expected, issued_at)) = st.pending_config_target {
        if snap.app_config == *expected {
            st.last_synced_config = snap.app_config.clone();
            st.pending_config_target = None;
        } else if now.duration_since(issued_at) > Duration::from_secs(3) {
            if st.effective_config.per_app_packages != snap.app_config.per_app_packages {
                st.app_view_rev = st.app_view_rev.wrapping_add(1);
            }
            st.effective_config = snap.app_config.clone();
            st.last_synced_config = snap.app_config.clone();
            st.pending_config_target = None;
        }
    } else if snap.app_config != st.last_synced_config {
        if st.effective_config.per_app_packages != snap.app_config.per_app_packages {
            st.app_view_rev = st.app_view_rev.wrapping_add(1);
        }
        st.effective_config = snap.app_config.clone();
        st.last_synced_config = snap.app_config.clone();
    }

    if let Some((expected, issued_at)) = st.pending_mode_target {
        if snap.outbound_mode == expected {
            st.last_synced_mode = snap.outbound_mode;
            st.pending_mode_target = None;
        } else if now.duration_since(issued_at) > Duration::from_secs(3) {
            st.effective_mode = snap.outbound_mode;
            st.last_synced_mode = snap.outbound_mode;
            st.pending_mode_target = None;
        }
    } else if snap.outbound_mode != st.last_synced_mode {
        st.effective_mode = snap.outbound_mode;
        st.last_synced_mode = snap.outbound_mode;
    }

    // Re-evaluate default-collapsed group accordions ONLY when groups_structure_epoch changes
    if st.last_groups_epoch != Some(snap.groups_structure_epoch) {
        st.last_groups_epoch = Some(snap.groups_structure_epoch);
        st.expanded_groups.clear();
        if let Some(first_visible) = snap.groups.iter().find(|g| !g.hidden) {
            st.expanded_groups.insert(first_visible.name.clone());
        }
        st.proxy_view_rev = st.proxy_view_rev.wrapping_add(1);
        window.set_proxy_list_viewport_y(0.0);
    }

    // Appearance, language & settings controls
    let system_bars_dark = apply_appearance_and_config(window, &mut st);
    let hide_from_recents_sync =
        if st.last_applied_hide_from_recents != Some(st.effective_config.hide_from_recents) {
            st.last_applied_hide_from_recents = Some(st.effective_config.hide_from_recents);
            Some(st.effective_config.hide_from_recents)
        } else {
            None
        };

    // VPN runtime, speeds, memory, active profile
    let (vpn_code, vpn_label, vpn_err) = vpn_state_to_int_and_label(&snap.vpn_state);
    window.set_vpn_state(vpn_code);
    window.set_vpn_state_label(SharedString::from(vpn_label));
    window.set_vpn_error_text(SharedString::from(vpn_err));
    window.set_uptime_text(SharedString::from(format_uptime(snap.uptime_secs)));
    window.set_app_version(SharedString::from(APP_CURRENT_VERSION));
    window.set_core_version(SharedString::from(&snap.core_version));
    window.set_outbound_mode(mode_to_int(st.effective_mode));

    let upd = &snap.update_state;
    let upd_code = match upd.status {
        UpdateStatus::Idle => 0,
        UpdateStatus::Checking => 1,
        UpdateStatus::Available => 2,
        UpdateStatus::UpToDate => 3,
        UpdateStatus::Downloading => 4,
        UpdateStatus::ReadyToInstall => 5,
        UpdateStatus::Error => 6,
    };
    window.set_update_status(upd_code);
    window.set_update_latest_version(SharedString::from(&upd.latest_version));
    window.set_update_size_text(SharedString::from(if upd.asset_size_bytes > 0 {
        format_bytes(upd.asset_size_bytes)
    } else {
        String::new()
    }));
    window.set_update_progress_pct(i32::from(upd.download_progress_pct));
    window.set_update_error_text(SharedString::from(&upd.error_message));
    window.set_down_speed_text(SharedString::from(format_speed(snap.down_bps)));
    window.set_up_speed_text(SharedString::from(format_speed(snap.up_bps)));
    window.set_core_ram_text(SharedString::from(format_bytes(snap.core_memory_bytes)));

    window.set_active_connection_count(controller.active_connection_count() as i32);

    let active_profile_name = snap
        .active_profile_id
        .as_deref()
        .and_then(|id| snap.profiles.iter().find(|p| p.id == id))
        .map(|p| p.name.as_str())
        .unwrap_or("");
    window.set_active_profile_name(SharedString::from(active_profile_name));

    // Primary active outbound quick card
    if let Some(primary) = select_primary_group(&snap.groups, st.effective_mode) {
        window.set_primary_group_name(SharedString::from(&primary.name));
        if let Some(node) = primary.all.iter().find(|n| n.name == primary.now) {
            let (delay_text, delay_tier) = format_delay_ms(node.delay_ms, node.alive);
            window.set_primary_exit_name(SharedString::from(&node.display_name));
            window.set_primary_exit_region(SharedString::from(
                node.region_badge.as_deref().unwrap_or(""),
            ));
            window.set_primary_exit_delay_text(SharedString::from(delay_text));
            window.set_primary_exit_delay_tier(delay_tier);
        } else {
            let (badge, cleaned) = cm_types::extract_flag_iso_badge(&primary.now);
            let display = if cleaned.is_empty() {
                primary.now.as_str()
            } else {
                cleaned.as_str()
            };
            window.set_primary_exit_name(SharedString::from(display));
            window.set_primary_exit_region(SharedString::from(badge.as_deref().unwrap_or("")));
            window.set_primary_exit_delay_text(SharedString::from("--"));
            window.set_primary_exit_delay_tier(3);
        }
    } else {
        window.set_primary_group_name(SharedString::default());
        window.set_primary_exit_name(SharedString::default());
        window.set_primary_exit_region(SharedString::default());
        window.set_primary_exit_delay_text(SharedString::from("--"));
        window.set_primary_exit_delay_tier(3);
    }

    // Notice banner sync (respecting local notices and 0 Hz idle discipline)
    if let Some(ref notice) = snap.active_notice {
        if notice.id != st.last_notice_id {
            st.last_notice_id = notice.id;
            st.local_notice_active = false;
            window.set_notice_tone(notice_tone_to_int(notice.tone));
            window.set_notice_text(SharedString::from(&notice.message));
            window.set_notice_total_ms(notice_duration_ms(notice.tone));
            window.set_notice_elapsed_ms(0);
            window.set_notice_visible(true);
        }
    } else if !st.local_notice_active && window.get_notice_visible() {
        window.set_notice_visible(false);
        window.set_notice_elapsed_ms(0);
    }

    // Dirty-checked VecModels for proxies, profiles, rules, installed apps, connections, and logs
    let visible_group_count = snap.groups.iter().filter(|g| !g.hidden).count();
    window.set_total_group_count(visible_group_count as i32);
    window.set_proxy_sort_mode(st.proxy_sort_mode);
    window.set_proxy_hide_offline(st.proxy_hide_offline);
    let proxy_dirty = st.models_evicted
        || match st.last_proxy_sync {
            Some(ref prev) => {
                prev.groups_structure_epoch != snap.groups_structure_epoch
                    || prev.delay_update_seq != snap.delay_update_seq
                    || prev.view_rev != st.proxy_view_rev
                    || !weak_matches_arc(&prev.groups, &snap.groups)
            }
            None => true,
        };
    if proxy_dirty {
        window.set_proxy_rows(ModelRc::from(Rc::new(VecModel::from(build_proxy_rows(
            &snap, &st,
        )))));
        st.last_proxy_sync = Some(ProxySyncKey {
            groups: Arc::downgrade(&snap.groups),
            groups_structure_epoch: snap.groups_structure_epoch,
            delay_update_seq: snap.delay_update_seq,
            view_rev: st.proxy_view_rev,
        });
    }

    window.set_total_profile_count(snap.profiles.len() as i32);
    let profiles_dirty = st.models_evicted
        || match st.last_profiles_sync {
            Some(ref prev) => {
                prev.active_profile_id != snap.active_profile_id
                    || prev.language != st.effective_config.language
                    || !weak_matches_arc(&prev.profiles, &snap.profiles)
            }
            None => true,
        };
    if profiles_dirty {
        window.set_profiles(ModelRc::from(Rc::new(VecModel::from(build_profile_rows(
            &snap, &st,
        )))));
        st.last_profiles_sync = Some(ProfilesSyncKey {
            profiles: Arc::downgrade(&snap.profiles),
            active_profile_id: snap.active_profile_id.clone(),
            language: st.effective_config.language,
        });
    }

    window.set_total_rule_count(snap.rules.len() as i32);
    let rules_dirty = st.models_evicted
        || match st.last_rules_sync {
            Some(ref prev) => {
                prev.view_rev != st.rule_view_rev || !weak_matches_arc(&prev.rules, &snap.rules)
            }
            None => true,
        };
    if rules_dirty {
        window.set_rules(ModelRc::from(Rc::new(VecModel::from(build_rule_rows(
            &snap, &st,
        )))));
        st.last_rules_sync = Some(RulesSyncKey {
            rules: Arc::downgrade(&snap.rules),
            view_rev: st.rule_view_rev,
        });
    }

    if let Some(ref rp) = snap.route_preview {
        let matched_badge = match rp.matched_rule_index {
            Some(idx) if !rp.matched_rule_payload.is_empty() => {
                format!(
                    "#{idx} {},{}",
                    rp.matched_rule_type, rp.matched_rule_payload
                )
            }
            Some(idx) => format!("#{idx} {}", rp.matched_rule_type),
            None if !rp.matched_rule_payload.is_empty() => {
                format!("{},{}", rp.matched_rule_type, rp.matched_rule_payload)
            }
            None => rp.matched_rule_type.clone(),
        };
        let total_hops = rp.hops.len();
        let hops: Vec<RouteHopItem> = rp
            .hops
            .iter()
            .enumerate()
            .map(|(idx, hop)| RouteHopItem {
                name: SharedString::from(format_display_with_iso(&hop.name)),
                hop_type: SharedString::from(&hop.hop_type),
                delay_text: SharedString::from(
                    hop.delay_ms.map(|d| format!("{d} ms")).unwrap_or_default(),
                ),
                is_last: idx + 1 == total_hops,
            })
            .collect();
        window.set_route_preview_has_result(true);
        window.set_route_matched_badge(SharedString::from(matched_badge));
        window.set_route_final_exit(SharedString::from(format_display_with_iso(&rp.final_exit)));
        window.set_route_hops(ModelRc::from(Rc::new(VecModel::from(hops))));
    } else if window.get_route_preview_has_result() {
        window.set_route_preview_has_result(false);
        window.set_route_matched_badge(SharedString::default());
        window.set_route_final_exit(SharedString::default());
        window.set_route_hops(ModelRc::default());
    }

    if !snap.installed_apps.is_empty() {
        st.last_installed_app_count = snap.installed_apps.len();
    }
    let displayed_app_count = if snap.installed_apps.is_empty() {
        st.last_installed_app_count
    } else {
        snap.installed_apps.len()
    };
    window.set_installed_app_count(displayed_app_count as i32);
    window.set_app_show_system(st.app_show_system);
    let apps_dirty = st.models_evicted
        || match st.last_apps_sync {
            Some(ref prev) => {
                prev.view_rev != st.app_view_rev
                    || !weak_matches_arc(&prev.installed_apps, &snap.installed_apps)
            }
            None => true,
        };
    if apps_dirty {
        if snap.installed_apps.is_empty() {
            window.set_installed_apps(ModelRc::default());
        } else {
            window.set_installed_apps(ModelRc::from(Rc::new(VecModel::from(
                build_installed_app_rows(&snap, &st),
            ))));
        }
        st.last_apps_sync = Some(AppsSyncKey {
            installed_apps: Arc::downgrade(&snap.installed_apps),
            view_rev: st.app_view_rev,
        });
    }

    window.set_log_filter(st.log_level_filter);
    window.set_total_log_count(snap.logs.len() as i32);
    if window.get_diagnostics_overlay_open() {
        let connections_dirty = st.models_evicted
            || match st.last_connections_sync {
                Some(ref prev) => !weak_matches_arc(&prev.connections, &snap.connections),
                None => true,
            };
        if connections_dirty {
            window.set_connections(ModelRc::from(Rc::new(VecModel::from(
                build_connection_rows(&snap),
            ))));
            st.last_connections_sync = Some(ConnectionsSyncKey {
                connections: Arc::downgrade(&snap.connections),
            });
        }

        let logs_dirty = st.models_evicted
            || match st.last_logs_sync {
                Some(ref prev) => {
                    prev.view_rev != st.log_view_rev || !weak_matches_arc(&prev.logs, &snap.logs)
                }
                None => true,
            };
        if logs_dirty {
            window.set_logs(ModelRc::from(Rc::new(VecModel::from(build_log_rows(
                &snap,
                st.log_level_filter,
            )))));
            st.last_logs_sync = Some(LogsSyncKey {
                logs: Arc::downgrade(&snap.logs),
                view_rev: st.log_view_rev,
            });
        }
    }

    st.models_evicted = false;
    let active_tab = window.get_active_tab();
    let tab_changed = active_tab != st.last_checked_tab;
    st.last_checked_tab = active_tab;
    let should_check_battery =
        !st.battery_checked_once || st.force_battery_check || (tab_changed && active_tab == 3);
    if should_check_battery {
        st.battery_checked_once = true;
        st.force_battery_check = false;
    }
    let should_check_private_dns = !st.private_dns_checked_once
        || st.force_private_dns_check
        || (tab_changed && (active_tab == 0 || active_tab == 3));
    if should_check_private_dns {
        st.private_dns_checked_once = true;
        st.force_private_dns_check = false;
    }

    drop(st);
    if should_check_battery {
        window.set_battery_exempt(platform.is_ignoring_battery_optimizations());
    }
    if should_check_private_dns {
        refresh_private_dns_ui(window, platform, state);
    }
    if let Some(hide) = hide_from_recents_sync {
        platform.set_hide_from_recents(hide);
    }
    if let Some(dark) = system_bars_dark {
        platform.set_system_bars_dark(dark);
    }
}

fn sanitize_single_line_input(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect::<String>()
        .trim()
        .to_string()
}

fn refresh_private_dns_ui(
    window: &MainWindow,
    platform: &dyn PlatformActions,
    state: &Mutex<UiLocalState>,
) -> (i32, String) {
    let mode = platform.private_dns_mode().clamp(0, 2);
    let hostname = if mode == 2 {
        platform.private_dns_hostname().trim().to_string()
    } else {
        String::new()
    };
    let prev_mode = {
        let mut st = state.lock();
        let prev = st.last_private_dns_mode;
        st.last_private_dns_mode = mode;
        prev
    };
    window.set_private_dns_mode(mode);
    window.set_private_dns_hostname(SharedString::from(hostname.as_str()));
    // Reset banner dismissal when Private DNS is turned off or escalated to strict mode.
    if mode == 0 || (mode == 2 && prev_mode != 2) {
        window.set_private_dns_banner_dismissed(false);
    }
    (mode, hostname)
}

pub fn evict_background_caches_impl(window: &MainWindow, state: &Mutex<UiLocalState>) {
    window.set_proxy_rows(ModelRc::default());
    window.set_rules(ModelRc::default());
    window.set_connections(ModelRc::default());
    window.set_logs(ModelRc::default());
    window.set_installed_apps(ModelRc::default());
    let mut st = state.lock();
    st.models_evicted = true;
    st.last_proxy_sync = None;
    st.last_rules_sync = None;
    st.last_apps_sync = None;
    st.last_connections_sync = None;
    st.last_logs_sync = None;
}

fn close_diagnostics_overlay_impl(
    window: &MainWindow,
    controller: &CoreController,
    state: &Mutex<UiLocalState>,
) {
    window.set_diagnostics_overlay_open(false);
    controller.set_diagnostics_open(false);
    window.set_connections(ModelRc::default());
    window.set_logs(ModelRc::default());
    let mut st = state.lock();
    st.last_connections_sync = None;
    st.last_logs_sync = None;
}

fn close_per_app_overlay_impl(
    window: &MainWindow,
    controller: &CoreController,
    state: &Mutex<UiLocalState>,
) {
    window.set_per_app_overlay_open(false);
    let current_count = controller.snapshot_clone().installed_apps.len();
    {
        let mut st = state.lock();
        if current_count > 0 {
            st.last_installed_app_count = current_count;
        }
        st.last_apps_sync = None;
    }
    window.set_installed_apps(ModelRc::default());
    controller.clear_installed_apps();
}

/// 200 ms Back-button debounce (Android 14+ predictive/duplicate back event guard).
/// Returns `true` if the back event was consumed by closing an overlay or returning to Tab 0 (Home);
/// returns `false` if ignored by debounce or if already on root Home (after calling `platform.move_to_back()`).
pub fn handle_back_pressed_impl(
    window: &MainWindow,
    controller: &CoreController,
    platform: &dyn PlatformActions,
    state: &Mutex<UiLocalState>,
) -> bool {
    let now = Instant::now();
    {
        let mut st = state.lock();
        if let Some(prev) = st.last_back_press {
            if now.duration_since(prev) < BACK_DEBOUNCE_WINDOW {
                return false;
            }
        }
        st.last_back_press = Some(now);
    }

    if window.get_diagnostics_overlay_open() {
        close_diagnostics_overlay_impl(window, controller, state);
        return true;
    }
    if window.get_per_app_overlay_open() {
        close_per_app_overlay_impl(window, controller, state);
        return true;
    }
    if window.get_active_tab() != 0 {
        window.set_active_tab(0);
        return true;
    }

    platform.move_to_back();
    false
}

fn mutate_app_config<F>(
    window: &MainWindow,
    controller: &CoreController,
    platform: &dyn PlatformActions,
    state: &Mutex<UiLocalState>,
    mutate: F,
) where
    F: FnOnce(&mut AppConfig),
{
    let (updated, system_bars_dark) = {
        let mut st = state.lock();
        mutate(&mut st.effective_config);
        st.pending_config_target = Some((st.effective_config.clone(), Instant::now()));
        let bars = apply_appearance_and_config(window, &mut st);
        (st.effective_config.clone(), bars)
    };
    if let Some(dark) = system_bars_dark {
        platform.set_system_bars_dark(dark);
    }
    controller.dispatch(CoreCommand::UpdateAppConfig(updated));
}

pub fn wire_callbacks(
    window: &MainWindow,
    controller: Arc<CoreController>,
    platform: Arc<dyn PlatformActions>,
    state: Arc<Mutex<UiLocalState>>,
) {
    // Back key -> 200ms debounced handler
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_back_pressed(move || {
            if let Some(w) = weak.upgrade() {
                handle_back_pressed_impl(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    // Quick Theme Toggle (top bar)
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_toggle_quick_theme(move || {
            if let Some(w) = weak.upgrade() {
                let next_theme = {
                    let st = state.lock();
                    if st.resolved_is_dark() {
                        AppTheme::Light
                    } else {
                        AppTheme::Dark
                    }
                };
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.theme = next_theme;
                });
            }
        });
    }

    // Quick Language Cycle (zh-CN -> en -> ja -> zh-CN)
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_cycle_language(move || {
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.language = next_language(cfg.language);
                });
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    // Notice Dismiss
    {
        let ctrl = Arc::clone(&controller);
        let state = Arc::clone(&state);
        window.on_dismiss_notice(move || {
            state.lock().local_notice_active = false;
            ctrl.dispatch(CoreCommand::DismissNotice);
        });
    }

    // VPN Toggle
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_toggle_vpn(move || {
            let active = ctrl.snapshot_clone().vpn_state.is_active();
            if active {
                ctrl.dispatch(CoreCommand::StopVpn);
            } else {
                if let Some(w) = weak.upgrade() {
                    let (dns_mode, dns_host) = refresh_private_dns_ui(&w, platform.as_ref(), &state);
                    if dns_mode > 0 {
                        let lang = state.lock().effective_config.language;
                        let msg = match (lang, dns_mode) {
                            (AppLanguage::En, 2) if !dns_host.is_empty() => format!(
                                "System Private DNS ({dns_host}) is active and may block VPN traffic. Turn it off in Android Settings."
                            ),
                            (AppLanguage::En, _) => {
                                "System Private DNS is active and may conflict with Fake-IP/cellular VPN. Recommended: turn it off in Android Settings."
                                    .to_string()
                            }
                            (AppLanguage::Ja, 2) if !dns_host.is_empty() => format!(
                                "システムプライベート DNS（{dns_host}）が有効です。通信不良を避けるためオフを推奨します。"
                            ),
                            (AppLanguage::Ja, _) => {
                                "システムプライベート DNS が有効です。Fake-IP やモバイル回線との競合を避けるためオフを推奨します。"
                                    .to_string()
                            }
                            (AppLanguage::ZhCn, 2) if !dns_host.is_empty() => format!(
                                "检测到系统私人 DNS（{dns_host}）已开启，可能影响 VPN 联网，建议前往系统设置关闭"
                            ),
                            (AppLanguage::ZhCn, _) => {
                                "检测到系统私人 DNS 已开启，可能影响蜂窝流量与 Fake-IP 联网，建议前往系统设置关闭"
                                    .to_string()
                            }
                        };
                        show_local_notice(&w, &state, NoticeTone::Warning, msg);
                    }
                }
                ctrl.dispatch(CoreCommand::StartVpn);
            }
        });
    }

    // Outbound Mode (Rule / Global / Direct)
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let state = Arc::clone(&state);
        window.on_select_mode(move |mode_idx| {
            let mode = int_to_mode(mode_idx);
            {
                let mut st = state.lock();
                st.effective_mode = mode;
                st.pending_mode_target = Some((mode, Instant::now()));
            }
            if let Some(w) = weak.upgrade() {
                w.set_outbound_mode(mode_to_int(mode));
            }
            ctrl.dispatch(CoreCommand::SetMode(mode));
        });
    }

    // Auto-Best
    {
        let ctrl = Arc::clone(&controller);
        window.on_auto_select_best(move |group| {
            let name = group.trim();
            if !name.is_empty() {
                ctrl.dispatch(CoreCommand::AutoSelectBest(name.to_string()));
            }
        });
    }

    // Proxies Tab: Search, Sort, Hide-Offline, Expand/Collapse, Delay Test, Select
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_proxy_search_changed(move |query| {
            {
                let mut st = state.lock();
                st.proxy_search = query.to_string();
                st.proxy_view_rev = st.proxy_view_rev.wrapping_add(1);
            }
            if let Some(w) = weak.upgrade() {
                w.set_proxy_list_viewport_y(0.0);
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_cycle_proxy_sort(move || {
            {
                let mut st = state.lock();
                st.proxy_sort_mode = (st.proxy_sort_mode + 1) % 3;
                st.proxy_view_rev = st.proxy_view_rev.wrapping_add(1);
            }
            if let Some(w) = weak.upgrade() {
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_toggle_proxy_hide_offline(move || {
            {
                let mut st = state.lock();
                st.proxy_hide_offline = !st.proxy_hide_offline;
                st.proxy_view_rev = st.proxy_view_rev.wrapping_add(1);
            }
            if let Some(w) = weak.upgrade() {
                w.set_proxy_list_viewport_y(0.0);
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_toggle_group_expand(move |group| {
            {
                let mut st = state.lock();
                let g = group.to_string();
                if !st.expanded_groups.remove(&g) {
                    st.expanded_groups.insert(g);
                }
                st.proxy_view_rev = st.proxy_view_rev.wrapping_add(1);
            }
            if let Some(w) = weak.upgrade() {
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_locate_selected_proxy(move |group_name, viewport_h| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let snap = ctrl.snapshot_clone();
            let target_group = group_name.as_str();
            let selected = snap
                .groups
                .iter()
                .find(|g| !g.hidden && g.name == target_group)
                .and_then(|g| {
                    if g.now.trim().is_empty() {
                        return None;
                    }
                    let sel = g.all.iter().find(|n| n.name == g.now)?;
                    Some((g, sel))
                });

            let Some((group, sel)) = selected else {
                let lang = state.lock().effective_config.language;
                let msg = match lang {
                    AppLanguage::En => "No selected node to locate in this group",
                    AppLanguage::Ja => "このグループに選択中のノードがありません",
                    AppLanguage::ZhCn => "该分组当前未选中可定位节点",
                };
                show_local_notice(&w, &state, NoticeTone::Info, msg);
                return;
            };

            let mut cleared_search = false;
            {
                let mut st = state.lock();
                st.expanded_groups.insert(group.name.clone());
                let search = st.proxy_search.trim();
                if !search.is_empty() {
                    let matched = fuzzy::filter_proxy_nodes(&group.all, search);
                    if !matched.iter().any(|n| n.name == sel.name) {
                        st.proxy_search.clear();
                        cleared_search = true;
                    }
                }
                if st.proxy_hide_offline && (!sel.alive || sel.delay_ms == Some(0)) {
                    st.proxy_hide_offline = false;
                }
                st.proxy_view_rev = st.proxy_view_rev.wrapping_add(1);
            }
            if cleared_search {
                w.set_proxy_search_query(SharedString::default());
            }
            sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);

            let rows = w.get_proxy_rows();
            let row_count = rows.row_count();
            let mut y = 0.0f32;
            let mut target_y: Option<f32> = None;
            let mut target_h = PROXY_NODE_ROW_H;
            for i in 0..row_count {
                if let Some(row) = rows.row_data(i) {
                    let row_h = if row.is_header {
                        PROXY_HEADER_ROW_H
                    } else {
                        PROXY_NODE_ROW_H
                    };
                    if !row.is_header
                        && row.group_name.as_str() == group.name
                        && row.node_name.as_str() == sel.name
                    {
                        target_y = Some(y);
                        target_h = row_h;
                    }
                    y += row_h;
                    if i + 1 < row_count {
                        y += PROXY_ROW_SPACING;
                    }
                }
            }
            let total_content_h = if row_count > 0 {
                y + PROXY_LIST_BOTTOM_PADDING
            } else {
                0.0
            };

            if let Some(ty) = target_y {
                let desired_scroll_y = if viewport_h > 0.0 {
                    let max_scroll = (total_content_h - viewport_h).max(0.0);
                    (ty + target_h * 0.5 - viewport_h * 0.5).clamp(0.0, max_scroll)
                } else {
                    ty.max(0.0)
                };
                w.set_proxy_list_viewport_y(if desired_scroll_y <= 0.0 {
                    0.0
                } else {
                    -desired_scroll_y
                });

                w.invoke_trigger_locate_highlight(
                    SharedString::from(&group.name),
                    SharedString::from(&sel.name),
                );
            }
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_test_group_delay(move |group| {
            ctrl.dispatch(CoreCommand::TestGroupDelay(group.to_string()));
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_select_proxy(move |group, node| {
            ctrl.dispatch(CoreCommand::SelectProxy {
                group: group.to_string(),
                node: node.to_string(),
            });
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_test_node_delay(move |group, node| {
            ctrl.dispatch(CoreCommand::TestNodeDelay {
                group: group.to_string(),
                node: node.to_string(),
            });
        });
    }

    // Profiles & Rules Tab
    {
        let weak = window.as_weak();
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_paste_clipboard_url(move || {
            if let Some(w) = weak.upgrade() {
                match platform.read_clipboard() {
                    Some(text) if !text.trim().is_empty() => {
                        w.set_import_url_text(SharedString::from(text.trim()));
                        show_local_notice(
                            &w,
                            &state,
                            NoticeTone::Info,
                            "Pasted URL from clipboard",
                        );
                    }
                    _ => {
                        show_local_notice(&w, &state, NoticeTone::Warning, "Clipboard is empty");
                    }
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let state = Arc::clone(&state);
        window.on_import_url_clicked(move |name, url| {
            let trimmed_url = sanitize_single_line_input(url.as_str());
            if trimmed_url.is_empty() {
                if let Some(w) = weak.upgrade() {
                    show_local_notice(
                        &w,
                        &state,
                        NoticeTone::Warning,
                        "Enter a subscription URL first",
                    );
                }
                return;
            }
            ctrl.dispatch(CoreCommand::ImportProfileUrl {
                name: sanitize_single_line_input(name.as_str()),
                url: trimmed_url,
            });
        });
    }

    {
        let platform = Arc::clone(&platform);
        window.on_open_local_yaml(move || {
            platform.open_yaml_picker();
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_activate_profile(move |id| {
            ctrl.dispatch(CoreCommand::ActivateProfile(id.to_string()));
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_refresh_profile(move |id| {
            ctrl.dispatch(CoreCommand::RefreshProfile(id.to_string()));
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_delete_profile(move |id| {
            ctrl.dispatch(CoreCommand::DeleteProfile(id.to_string()));
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_evaluate_route_preview(move |host, port_text, is_udp| {
            let port = port_text.trim().parse::<u16>().unwrap_or(443);
            let network = if is_udp { "udp" } else { "tcp" }.to_string();
            ctrl.dispatch(CoreCommand::EvaluateRoutePreview {
                target: sanitize_single_line_input(host.as_str()),
                port,
                network,
            });
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_rule_search_changed(move |query| {
            {
                let mut st = state.lock();
                st.rule_search = query.to_string();
                st.rule_view_rev = st.rule_view_rev.wrapping_add(1);
            }
            if let Some(w) = weak.upgrade() {
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_toggle_rule_disabled(move |idx, disabled| {
            if idx >= 0 {
                ctrl.dispatch(CoreCommand::ToggleRuleDisabled {
                    index: idx as usize,
                    disabled,
                });
            }
        });
    }

    // Settings & Per-App Proxy
    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_per_app_mode(move |mode_idx| {
            if let Some(w) = weak.upgrade() {
                let mode = int_to_per_app_mode(mode_idx);
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.per_app_mode = mode;
                });
            }
        });
    }

    {
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_open_per_app_picker(move || {
            let include_system = state.lock().app_show_system;
            platform.load_installed_apps_filtered(include_system);
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let state = Arc::clone(&state);
        window.on_close_per_app_overlay(move || {
            if let Some(w) = weak.upgrade() {
                close_per_app_overlay_impl(&w, &ctrl, &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_app_search_changed(move |query| {
            {
                let mut st = state.lock();
                st.app_search = query.to_string();
                st.app_view_rev = st.app_view_rev.wrapping_add(1);
            }
            if let Some(w) = weak.upgrade() {
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_toggle_app_show_system(move || {
            let now_show_system = {
                let mut st = state.lock();
                st.app_show_system = !st.app_show_system;
                st.app_view_rev = st.app_view_rev.wrapping_add(1);
                st.app_show_system
            };
            if now_show_system {
                platform.load_installed_apps_filtered(true);
            }
            if let Some(w) = weak.upgrade() {
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_reload_installed_apps(move || {
            let include_system = state.lock().app_show_system;
            platform.load_installed_apps_filtered(include_system);
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_apply_per_app_preset(move |preset_id| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let snap = ctrl.snapshot_clone();
            let lang = state.lock().effective_config.language;

            if preset_id != 3 && snap.installed_apps.is_empty() {
                let include_system = state.lock().app_show_system;
                platform.load_installed_apps_filtered(include_system);
                let msg = match lang {
                    AppLanguage::En => "Loading installed apps, please try again shortly",
                    AppLanguage::Ja => {
                        "アプリ一覧を読み込み中です。しばらくしてから再試行してください"
                    }
                    AppLanguage::ZhCn => "正在加载已安装应用列表，请稍后重试",
                };
                show_local_notice(&w, &state, NoticeTone::Info, msg);
                return;
            }

            match preset_id {
                0 => {
                    let selected = select_recommended_proxy_packages(&snap.installed_apps);
                    let count = selected.len();
                    mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                        cfg.per_app_mode = PerAppProxyMode::Allowlist;
                        cfg.per_app_packages = selected;
                    });
                    {
                        let mut st = state.lock();
                        st.app_view_rev = st.app_view_rev.wrapping_add(1);
                    }
                    sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
                    let msg = match lang {
                        AppLanguage::En => {
                            format!("Selected {count} proxy apps (Allowlist mode)")
                        }
                        AppLanguage::Ja => {
                            format!("推奨プロキシアプリ {count} 件を選択（許可のみ）")
                        }
                        AppLanguage::ZhCn => {
                            format!("已一键勾选 {count} 个需代理应用（仅代理选中）")
                        }
                    };
                    show_local_notice(&w, &state, NoticeTone::Success, msg);
                }
                1 => {
                    let bypassed = select_china_bypass_packages(&snap.installed_apps);
                    let count = bypassed.len();
                    mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                        cfg.per_app_mode = PerAppProxyMode::Disallowlist;
                        cfg.per_app_packages = bypassed;
                    });
                    {
                        let mut st = state.lock();
                        st.app_view_rev = st.app_view_rev.wrapping_add(1);
                    }
                    sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
                    let msg = match lang {
                        AppLanguage::En => {
                            format!("Selected {count} CN apps to bypass (Disallowlist mode)")
                        }
                        AppLanguage::Ja => {
                            format!("国内アプリ {count} 件を除外選択（除外指定）")
                        }
                        AppLanguage::ZhCn => {
                            format!("已一键勾选 {count} 个国内应用绕过代理（绕过选中）")
                        }
                    };
                    show_local_notice(&w, &state, NoticeTone::Success, msg);
                }
                2 => {
                    let visible_pkgs: Vec<String> = {
                        let st = state.lock();
                        build_installed_app_rows(&snap, &st)
                            .into_iter()
                            .map(|row| row.package_name.to_string())
                            .collect()
                    };
                    let mut count = 0usize;
                    mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                        let mut set: HashSet<String> = cfg.per_app_packages.drain(..).collect();
                        for pkg in visible_pkgs {
                            if !set.remove(&pkg) {
                                set.insert(pkg);
                            }
                        }
                        let mut next: Vec<String> = set.into_iter().collect();
                        next.sort();
                        count = next.len();
                        cfg.per_app_packages = next;
                    });
                    {
                        let mut st = state.lock();
                        st.app_view_rev = st.app_view_rev.wrapping_add(1);
                    }
                    sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
                    let msg = match lang {
                        AppLanguage::En => format!("Inverted selection ({count} selected)"),
                        AppLanguage::Ja => format!("選択を反転しました（{count} 件）"),
                        AppLanguage::ZhCn => format!("已反选当前列表（共 {count} 项）"),
                    };
                    show_local_notice(&w, &state, NoticeTone::Info, msg);
                }
                _ => {
                    mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                        cfg.per_app_packages.clear();
                    });
                    {
                        let mut st = state.lock();
                        st.app_view_rev = st.app_view_rev.wrapping_add(1);
                    }
                    sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
                    let msg = match lang {
                        AppLanguage::En => "Cleared all selected apps",
                        AppLanguage::Ja => "選択をすべてクリアしました",
                        AppLanguage::ZhCn => "已清空分应用勾选列表",
                    };
                    show_local_notice(&w, &state, NoticeTone::Info, msg);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_toggle_app_package(move |pkg| {
            if let Some(w) = weak.upgrade() {
                let target = pkg.to_string();
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    if let Some(pos) = cfg.per_app_packages.iter().position(|p| p == &target) {
                        cfg.per_app_packages.remove(pos);
                    } else {
                        cfg.per_app_packages.push(target);
                        cfg.per_app_packages.sort();
                    }
                });
                {
                    let mut st = state.lock();
                    st.app_view_rev = st.app_view_rev.wrapping_add(1);
                }
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_bypass_lan(move |enabled| {
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.bypass_lan = enabled;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_allow_bypass(move |enabled| {
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.allow_bypass = enabled;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_ipv6(move |enabled| {
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.ipv6 = enabled;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_auto_connect_on_boot(move |enabled| {
            platform.set_boot_auto_start(enabled);
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.auto_connect_on_boot = enabled;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_hide_from_recents(move |enabled| {
            platform.set_hide_from_recents(enabled);
            state.lock().last_applied_hide_from_recents = Some(enabled);
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.hide_from_recents = enabled;
                });
            }
        });
    }

    {
        let platform = Arc::clone(&platform);
        window.on_request_battery_exemption(move || {
            platform.request_ignore_battery_optimizations();
        });
    }

    {
        let platform = Arc::clone(&platform);
        window.on_open_system_vpn_settings(move || {
            platform.open_system_vpn_settings();
        });
    }

    {
        let platform = Arc::clone(&platform);
        window.on_open_private_dns_settings(move || {
            platform.open_system_network_settings();
        });
    }

    {
        let weak = window.as_weak();
        window.on_dismiss_private_dns_banner(move || {
            if let Some(w) = weak.upgrade() {
                w.set_private_dns_banner_dismissed(true);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_allow_lan(move |enabled| {
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.allow_lan = enabled;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_mixed_port(move |raw| {
            if let Some(w) = weak.upgrade() {
                match raw.trim().parse::<u16>() {
                    Ok(port) if port >= 1024 => {
                        mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                            cfg.mixed_port = port;
                        });
                        show_local_notice(
                            &w,
                            &state,
                            NoticeTone::Success,
                            format!("Mixed port updated to {port}"),
                        );
                    }
                    _ => {
                        show_local_notice(
                            &w,
                            &state,
                            NoticeTone::Error,
                            "Mixed port must be between 1024 and 65535",
                        );
                    }
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_delay_test_method(move |method_idx| {
            if let Some(w) = weak.upgrade() {
                let method = int_to_delay_test_method(method_idx);
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.delay_test_method = method;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_delay_test_url(move |raw| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let lang = state.lock().effective_config.language;
            let cleaned_raw = sanitize_single_line_input(raw.as_str());
            match normalize_delay_test_url(&cleaned_raw) {
                Ok(valid) => {
                    mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                        cfg.delay_test_url = valid.clone();
                    });
                    w.set_delay_test_url_text(SharedString::from(valid.as_str()));
                    let msg = match lang {
                        AppLanguage::En => format!("True URL target updated: {valid}"),
                        AppLanguage::Ja => format!("実接続テスト URL を更新しました: {valid}"),
                        AppLanguage::ZhCn => format!("真连接测速网址已更新：{valid}"),
                    };
                    show_local_notice(&w, &state, NoticeTone::Success, msg);
                }
                Err(_) => {
                    let msg = match lang {
                        AppLanguage::En => {
                            "Invalid delay test URL: enter a valid http:// or https:// URL"
                        }
                        AppLanguage::Ja => {
                            "テスト URL が無効です: http:// または https:// で始まる有効な URL を入力してください"
                        }
                        AppLanguage::ZhCn => {
                            "测速网址无效：请填写以 http:// 或 https:// 开头的有效地址"
                        }
                    };
                    show_local_notice(&w, &state, NoticeTone::Error, msg);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_delay_test_concurrency(move |raw| {
            if let Some(w) = weak.upgrade() {
                let concurrency = normalize_delay_concurrency(raw);
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.delay_test_concurrency = concurrency;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_log_level(move |raw| {
            if let Some(w) = weak.upgrade() {
                let normalized = cm_types::normalize_log_level(raw.as_str()).to_string();
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.log_level = normalized;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_log_max_entries(move |raw| {
            if let Some(w) = weak.upgrade() {
                let clamped = cm_types::clamp_log_max_entries(raw.max(0) as u32);
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.log_max_entries = clamped;
                });
                {
                    let mut st = state.lock();
                    st.log_view_rev = st.log_view_rev.wrapping_add(1);
                }
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_theme_mode(move |mode_idx| {
            if let Some(w) = weak.upgrade() {
                let theme = int_to_theme(mode_idx);
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.theme = theme;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_language(move |code| {
            if let Some(w) = weak.upgrade() {
                let lang = parse_language_code(code.as_str());
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.language = lang;
                });
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_reduce_animations(move |enabled| {
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.reduce_animations = enabled;
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_auto_check_update(move |enabled| {
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.auto_check_update = enabled;
                    if enabled && cfg.update_check_interval_hours == 0 {
                        cfg.update_check_interval_hours =
                            cm_types::DEFAULT_UPDATE_CHECK_INTERVAL_HOURS;
                    }
                });
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_update_check_interval(move |hours| {
            let clean = hours.max(0) as u32;
            if let Some(w) = weak.upgrade() {
                mutate_app_config(&w, &ctrl, platform.as_ref(), &state, |cfg| {
                    cfg.auto_check_update = clean > 0;
                    cfg.update_check_interval_hours = clean;
                });
            }
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_check_app_update(move || {
            ctrl.dispatch(CoreCommand::CheckAppUpdate { manual: true });
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_ignore_update_version(move || {
            ctrl.dispatch(CoreCommand::IgnoreUpdateVersion(String::new()));
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_download_install_update(move || {
            ctrl.dispatch(CoreCommand::DownloadAndInstallUpdate);
        });
    }

    // Diagnostics Overlay
    {
        let ctrl = Arc::clone(&controller);
        window.on_close_connection(move |id| {
            ctrl.dispatch(CoreCommand::CloseConnection(id.to_string()));
        });
    }

    {
        let ctrl = Arc::clone(&controller);
        window.on_close_all_connections(move || {
            ctrl.dispatch(CoreCommand::CloseAllConnections);
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_set_log_filter(move |filter| {
            {
                let mut st = state.lock();
                st.log_level_filter = filter;
                st.log_view_rev = st.log_view_rev.wrapping_add(1);
            }
            if let Some(w) = weak.upgrade() {
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let platform = Arc::clone(&platform);
        let state = Arc::clone(&state);
        window.on_refresh_diagnostics(move || {
            ctrl.set_diagnostics_open(true);
            {
                let mut st = state.lock();
                st.last_connections_sync = None;
                st.last_logs_sync = None;
            }
            if let Some(w) = weak.upgrade() {
                sync_window_from_snapshot(&w, &ctrl, platform.as_ref(), &state);
            }
            ctrl.dispatch(CoreCommand::RefreshAll);
        });
    }

    {
        let weak = window.as_weak();
        let ctrl = Arc::clone(&controller);
        let state = Arc::clone(&state);
        window.on_close_diagnostics_overlay(move || {
            if let Some(w) = weak.upgrade() {
                close_diagnostics_overlay_impl(&w, &ctrl, &state);
            }
        });
    }
}
