use crate::{I18n, MobileUiHandle, PlatformActions, Theme};
use cm_core::CoreController;
use cm_types::{AppLanguage, CoreCommand, DelayTestMethod, InstalledAppInfo};
use slint::{ComponentHandle, Model};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn run_on_slint_test_thread<F: FnOnce() + Send + 'static>(f: F) {
    type Job = (
        Box<dyn FnOnce() + Send + 'static>,
        mpsc::Sender<std::thread::Result<()>>,
    );
    static TX: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("cm-ui-slint-test".to_string())
            .spawn(move || {
                i_slint_backend_testing::init_integration_test_with_mock_time();
                while let Ok((job, reply)) = rx.recv() {
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    let _ = reply.send(res);
                }
            })
            .expect("spawn slint test thread");
        tx
    });
    let (reply_tx, reply_rx) = mpsc::channel();
    tx.send((Box::new(f), reply_tx))
        .expect("send job to slint test thread");
    if let Err(payload) = reply_rx.recv().expect("receive slint test result") {
        std::panic::resume_unwind(payload);
    }
}

struct MockPlatform {
    clipboard: parking_lot::Mutex<Option<String>>,
    yaml_picker_calls: AtomicUsize,
    load_apps_calls: AtomicUsize,
    boot_autostart_calls: AtomicUsize,
    system_bars_dark_calls: parking_lot::Mutex<Vec<bool>>,
    move_to_back_calls: AtomicUsize,
    private_dns_mode: std::sync::atomic::AtomicI32,
    private_dns_hostname: parking_lot::Mutex<String>,
    open_network_settings_calls: AtomicUsize,
}

impl Default for MockPlatform {
    fn default() -> Self {
        Self {
            clipboard: parking_lot::Mutex::new(Some(
                "https://example.com/macaron-sub.yaml".to_string(),
            )),
            yaml_picker_calls: AtomicUsize::new(0),
            load_apps_calls: AtomicUsize::new(0),
            boot_autostart_calls: AtomicUsize::new(0),
            system_bars_dark_calls: parking_lot::Mutex::new(Vec::new()),
            move_to_back_calls: AtomicUsize::new(0),
            private_dns_mode: std::sync::atomic::AtomicI32::new(0),
            private_dns_hostname: parking_lot::Mutex::new(String::new()),
            open_network_settings_calls: AtomicUsize::new(0),
        }
    }
}

impl PlatformActions for MockPlatform {
    fn read_clipboard(&self) -> Option<String> {
        self.clipboard.lock().clone()
    }
    fn write_clipboard(&self, text: &str) -> bool {
        *self.clipboard.lock() = Some(text.to_string());
        true
    }
    fn open_yaml_picker(&self) {
        self.yaml_picker_calls.fetch_add(1, Ordering::SeqCst);
    }
    fn load_installed_apps(&self) {
        self.load_apps_calls.fetch_add(1, Ordering::SeqCst);
    }
    fn set_boot_auto_start(&self, _enabled: bool) {
        self.boot_autostart_calls.fetch_add(1, Ordering::SeqCst);
    }
    fn private_dns_mode(&self) -> i32 {
        self.private_dns_mode.load(Ordering::SeqCst)
    }
    fn private_dns_hostname(&self) -> String {
        self.private_dns_hostname.lock().clone()
    }
    fn open_system_network_settings(&self) {
        self.open_network_settings_calls
            .fetch_add(1, Ordering::SeqCst);
    }
    fn set_system_bars_dark(&self, is_dark: bool) {
        self.system_bars_dark_calls.lock().push(is_dark);
    }
    fn move_to_back(&self) {
        self.move_to_back_calls.fetch_add(1, Ordering::SeqCst);
    }
}

fn wait_until(mut cond: impl FnMut() -> bool) {
    for _ in 0..200 {
        if cond() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn temp_data_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("cm_ui_test_{tag}_{}_{}", std::process::id(), nanos));
    let _ = fs::remove_dir_all(&dir);
    dir
}

#[test]
fn full_mobile_ui_headless_walkthrough() {
    run_on_slint_test_thread(|| {
        full_mobile_ui_headless_walkthrough_inner();
    });
}

fn full_mobile_ui_headless_walkthrough_inner() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let data_dir = temp_data_dir("walkthrough");
    let controller = Arc::new(CoreController::new(data_dir.clone(), rt.handle().clone()));
    let platform = Arc::new(MockPlatform::default());

    let ui = MobileUiHandle::create(
        Arc::clone(&controller),
        Arc::clone(&platform) as Arc<dyn PlatformActions>,
        false,
        "zh-CN",
    )
    .expect("create MobileUiHandle");

    let win = ui.window_weak().upgrade().expect("upgrade MainWindow");
    win.window().set_size(slint::LogicalSize::new(390.0, 844.0));
    win.show().expect("show headless window");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));

    // Verify branding, initial Light Vanilla Oat theme, system bars sync, and zh-CN locale
    assert!(!win.global::<Theme>().get_is_dark());
    assert_eq!(*platform.system_bars_dark_calls.lock(), vec![false]);
    assert_eq!(win.global::<I18n>().get_lang().as_str(), "zh-CN");
    assert_eq!(win.get_active_tab(), 0);

    // Regression guard: bottom navigation bar MUST remain pinned at the bottom of the 844px
    // window even when 0 profiles / 0 proxy rows are loaded, and Proxies search/chip controls
    // MUST NEVER vertically stretch to fill the viewport.
    let geo_home_bar = win.get_geo_tab_home();
    assert!(
        (770.0..=800.0).contains(&geo_home_bar.y),
        "bottom nav bar floated upward on empty state: tab_home.y={} (expected ~790 on 844px window)",
        geo_home_bar.y
    );

    // 1. All 4 tab switches via real ElementHandle clicks (Home -> Proxies -> Profiles -> Settings -> Home)
    let find_by_label = |label: &str| {
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&win, label)
            .next()
            .unwrap_or_else(|| panic!("expected element with accessible label '{label}'"))
    };

    find_by_label("tab-proxies").invoke_accessible_default_action();
    assert_eq!(win.get_active_tab(), 1);
    let search_h = find_by_label("proxy-search-input").size().height;
    let sort_h = find_by_label("btn-proxy-sort").size().height;
    let tab_y_proxies = win.get_geo_tab_proxies().y;
    assert!(
        (40.0..=52.0).contains(&search_h),
        "proxy-search-input stretched vertically: height={search_h}"
    );
    assert!(
        (40.0..=52.0).contains(&sort_h),
        "btn-proxy-sort stretched vertically: height={sort_h}"
    );
    assert!(
        (770.0..=800.0).contains(&tab_y_proxies),
        "bottom nav bar floated upward on Proxies tab: tab_proxies.y={tab_y_proxies}"
    );
    find_by_label("tab-home").invoke_accessible_default_action();
    assert_eq!(win.get_active_tab(), 0);

    find_by_label("tab-proxies").invoke_accessible_default_action();
    assert_eq!(win.get_active_tab(), 1);
    find_by_label("tab-profiles").invoke_accessible_default_action();
    assert_eq!(win.get_active_tab(), 2);
    find_by_label("tab-settings").invoke_accessible_default_action();
    assert_eq!(win.get_active_tab(), 3);
    find_by_label("tab-home").invoke_accessible_default_action();
    assert_eq!(win.get_active_tab(), 0);

    // 1b. Outbound Mode switches via ElementHandle (Global -> Direct -> Rule)
    find_by_label("btn-mode-global").invoke_accessible_default_action();
    assert_eq!(win.get_outbound_mode(), 1);
    find_by_label("btn-mode-direct").invoke_accessible_default_action();
    assert_eq!(win.get_outbound_mode(), 2);
    find_by_label("btn-mode-rule").invoke_accessible_default_action();
    assert_eq!(win.get_outbound_mode(), 0);

    // 2. Theme toggle (Light -> Dark -> Light) syncs Android system bars & Language cycle
    find_by_label("btn-theme-toggle").invoke_accessible_default_action();
    assert!(win.global::<Theme>().get_is_dark());
    assert_eq!(*platform.system_bars_dark_calls.lock(), vec![false, true]);
    // Redundant sync with same resolved theme does NOT re-invoke JNI system bar sync
    ui.sync_from_snapshot();
    assert_eq!(*platform.system_bars_dark_calls.lock(), vec![false, true]);
    find_by_label("btn-theme-toggle").invoke_accessible_default_action();
    assert!(!win.global::<Theme>().get_is_dark());
    assert_eq!(
        *platform.system_bars_dark_calls.lock(),
        vec![false, true, false]
    );
    // While explicitly Light, system dark mode flips do not override resolved theme
    ui.set_system_dark(true);
    assert!(!win.global::<Theme>().get_is_dark());
    assert_eq!(
        *platform.system_bars_dark_calls.lock(),
        vec![false, true, false]
    );
    // Switching back to System theme follows system_dark=true, then restores false
    win.invoke_set_theme_mode(0);
    assert!(win.global::<Theme>().get_is_dark());
    assert_eq!(
        *platform.system_bars_dark_calls.lock(),
        vec![false, true, false, true]
    );
    ui.set_system_dark(false);
    assert!(!win.global::<Theme>().get_is_dark());
    assert_eq!(
        *platform.system_bars_dark_calls.lock(),
        vec![false, true, false, true, false]
    );

    find_by_label("btn-lang-cycle").invoke_accessible_default_action();
    assert_eq!(win.global::<I18n>().get_lang().as_str(), "en");
    find_by_label("btn-lang-cycle").invoke_accessible_default_action();
    assert_eq!(win.global::<I18n>().get_lang().as_str(), "ja");
    find_by_label("btn-lang-cycle").invoke_accessible_default_action();
    assert_eq!(win.global::<I18n>().get_lang().as_str(), "zh-CN");

    // 3. Profile YAML import -> offline groups & rules populate immediately; only Group 0 expanded!
    let sample_yaml = r#"
proxies:
  - name: "🇭🇰 Hong Kong IEPL 01"
    type: ss
    server: 1.2.3.4
    port: 443
    udp: true
  - name: "🇯🇵 Tokyo Direct 02"
    type: trojan
    server: 5.6.7.8
    port: 443
proxy-groups:
  - name: "PROXY"
    type: select
    proxies:
      - "🇭🇰 Hong Kong IEPL 01"
      - "🇯🇵 Tokyo Direct 02"
      - DIRECT
  - name: "Streaming"
    type: select
    proxies:
      - "🇯🇵 Tokyo Direct 02"
      - "🇭🇰 Hong Kong IEPL 01"
rules:
  - DOMAIN-SUFFIX,google.com,PROXY
  - DOMAIN-SUFFIX,netflix.com,Streaming
  - MATCH,DIRECT
"#;
    controller.dispatch(CoreCommand::ImportProfileYaml {
        name: "Patisserie Demo".to_string(),
        yaml: sample_yaml.to_string(),
    });
    wait_until(|| {
        let snap = controller.snapshot_clone();
        !snap.groups.is_empty() && snap.active_notice.is_some()
    });
    ui.sync_from_snapshot();

    assert_eq!(win.get_total_profile_count(), 1);
    assert_eq!(win.get_total_group_count(), 2);
    assert_eq!(win.get_total_rule_count(), 3);
    assert_eq!(win.get_active_profile_name().as_str(), "Patisserie Demo");

    // Check notice banner appeared from import (6s success duration) & test manual dismiss X button!
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_total_ms(), 6_000);
    find_by_label("btn-dismiss-notice").invoke_accessible_default_action();
    assert!(!win.get_notice_visible());

    // Check default-collapsed accordions: Group 0 ("PROXY") expanded, Group 1 ("Streaming") collapsed
    let rows = win.get_proxy_rows();
    let headers: Vec<_> = (0..rows.row_count())
        .filter_map(|i| rows.row_data(i))
        .filter(|r| r.is_header)
        .collect();
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[0].group_name.as_str(), "PROXY");
    assert!(headers[0].group_expanded, "first group should be expanded");
    assert_eq!(headers[1].group_name.as_str(), "Streaming");
    assert!(
        !headers[1].group_expanded,
        "second group should start collapsed"
    );

    // Expanding Group 1 stays preserved across delay_update_seq bumps (same groups_structure_epoch!)
    win.invoke_toggle_group_expand("Streaming".into());
    {
        let snap_arc = controller.snapshot();
        let mut snap = snap_arc.write();
        snap.delay_update_seq = snap.delay_update_seq.saturating_add(1);
    }
    ui.sync_from_snapshot();
    let rows_after_delay = win.get_proxy_rows();
    let streaming_header = (0..rows_after_delay.row_count())
        .filter_map(|i| rows_after_delay.row_data(i))
        .find(|r| r.is_header && r.group_name.as_str() == "Streaming")
        .expect("Streaming header present");
    assert!(
        streaming_header.group_expanded,
        "manual expand state must survive delay_update_seq updates"
    );

    // 4. Proxy search with bilingual alias ("香港" matches "🇭🇰 Hong Kong IEPL 01"!) & node selection
    find_by_label("tab-proxies").invoke_accessible_default_action();
    // Collapse "Streaming" and verify its header Locate button (>= 44x44) auto-expands,
    // activates highlight, and auto-clears via the 1200ms one-shot Timer.
    win.invoke_toggle_group_expand("Streaming".into());
    {
        let rows_collapsed = win.get_proxy_rows();
        let streaming = (0..rows_collapsed.row_count())
            .filter_map(|i| rows_collapsed.row_data(i))
            .find(|r| r.is_header && r.group_name.as_str() == "Streaming")
            .expect("Streaming header present");
        assert!(!streaming.group_expanded, "Streaming should be collapsed");
    }
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    let locate_btn = find_by_label("btn-locate-group:Streaming");
    assert!(
        locate_btn.size().width >= 44.0 && locate_btn.size().height >= 44.0,
        "locate button must be >= 44x44, got {:?}",
        locate_btn.size()
    );
    locate_btn.invoke_accessible_default_action();
    {
        let rows_located = win.get_proxy_rows();
        let streaming = (0..rows_located.row_count())
            .filter_map(|i| rows_located.row_data(i))
            .find(|r| r.is_header && r.group_name.as_str() == "Streaming")
            .expect("Streaming header present after locate");
        assert!(
            streaming.group_expanded,
            "locate button must auto-expand collapsed group"
        );
    }
    assert!(win.get_locate_highlight_active());
    assert_eq!(win.get_locate_highlight_group().as_str(), "Streaming");
    assert_eq!(
        win.get_locate_highlight_node().as_str(),
        "🇯🇵 Tokyo Direct 02"
    );
    // First tick evaluates Timer.running binding; verify highlight stays active mid-duration,
    // then auto-clears after 1200ms.
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(600));
    assert!(
        win.get_locate_highlight_active(),
        "locate highlight should remain active before 1200ms"
    );
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(650));
    assert!(
        !win.get_locate_highlight_active(),
        "locate highlight must auto-clear after 1200ms timer"
    );
    assert_eq!(win.get_locate_highlight_group().as_str(), "");
    assert_eq!(win.get_locate_highlight_node().as_str(), "");

    win.invoke_proxy_search_changed("香港".into());
    let filtered_rows = win.get_proxy_rows();
    let matched_nodes: Vec<_> = (0..filtered_rows.row_count())
        .filter_map(|i| filtered_rows.row_data(i))
        .filter(|r| !r.is_header)
        .collect();
    assert!(!matched_nodes.is_empty());
    assert!(matched_nodes
        .iter()
        .all(|n| n.region_badge.as_str() == "HK" && n.node_display_name.contains("Hong Kong")));

    // Clear search and select Tokyo node in PROXY
    win.invoke_proxy_search_changed("".into());
    win.invoke_select_proxy("PROXY".into(), "🇯🇵 Tokyo Direct 02".into());
    wait_until(|| controller.snapshot_clone().groups[0].now == "🇯🇵 Tokyo Direct 02");
    ui.sync_from_snapshot();
    assert_eq!(win.get_primary_exit_region().as_str(), "JP");
    assert_eq!(win.get_primary_exit_name().as_str(), "Tokyo Direct 02");

    // 5. Route preview evaluation (www.google.com:443 TCP -> matched rule + final exit!)
    find_by_label("tab-profiles").invoke_accessible_default_action();
    win.set_profiles_sub_tab(1);
    win.invoke_evaluate_route_preview("www.google.com".into(), "443".into(), false);
    wait_until(|| controller.snapshot_clone().route_preview.is_some());
    ui.sync_from_snapshot();
    assert!(win.get_route_preview_has_result());
    assert!(win.get_route_matched_badge().contains("DOMAIN-SUFFIX"));
    assert!(win.get_route_matched_badge().contains("google.com"));
    assert_eq!(win.get_route_final_exit().as_str(), "JP · Tokyo Direct 02");

    // 6. Per-App Proxy mode toggle + allowBypass toggle + Latency Test settings + 500-app list search filter
    find_by_label("tab-settings").invoke_accessible_default_action();
    find_by_label("btn-per-app-allow").invoke_accessible_default_action();
    assert_eq!(win.get_per_app_mode(), 1);

    assert!(!win.get_allow_bypass());
    find_by_label("switch-allow-bypass").invoke_accessible_default_action();
    assert!(win.get_allow_bypass());
    wait_until(|| controller.snapshot_clone().app_config.allow_bypass);
    assert!(controller.snapshot_clone().app_config.allow_bypass);
    find_by_label("switch-allow-bypass").invoke_accessible_default_action();
    assert!(!win.get_allow_bypass());
    wait_until(|| !controller.snapshot_clone().app_config.allow_bypass);
    assert!(!controller.snapshot_clone().app_config.allow_bypass);

    // 6a. Switch to Settings -> Test & Logs sub-tab: Latency Test + Log Level & Capacity controls
    find_by_label("subtab-settings-tools").invoke_accessible_default_action();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(win.get_settings_sub_tab(), 1);
    assert_eq!(win.get_delay_test_method(), 0);
    assert_eq!(
        win.get_delay_test_url().as_str(),
        cm_types::DEFAULT_DELAY_TEST_URL
    );
    assert_eq!(
        win.get_delay_test_url_text().as_str(),
        cm_types::DEFAULT_DELAY_TEST_URL
    );
    assert_eq!(win.get_delay_test_concurrency(), 8);

    // Preset switching: Cloudflare -> Google
    find_by_label("delay-url-preset-cloudflare").invoke_accessible_default_action();
    assert_eq!(
        win.get_delay_test_url().as_str(),
        "https://cp.cloudflare.com/generate_204"
    );
    assert_eq!(
        win.get_delay_test_url_text().as_str(),
        "https://cp.cloudflare.com/generate_204"
    );
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_total_ms(), 6_000);
    find_by_label("btn-dismiss-notice").invoke_accessible_default_action();
    wait_until(|| {
        controller.snapshot_clone().app_config.delay_test_url
            == "https://cp.cloudflare.com/generate_204"
    });
    assert_eq!(
        controller.snapshot_clone().app_config.delay_test_url,
        "https://cp.cloudflare.com/generate_204"
    );

    find_by_label("delay-url-preset-google").invoke_accessible_default_action();
    assert_eq!(
        win.get_delay_test_url().as_str(),
        cm_types::DEFAULT_DELAY_TEST_URL
    );
    find_by_label("btn-dismiss-notice").invoke_accessible_default_action();
    wait_until(|| {
        controller.snapshot_clone().app_config.delay_test_url == cm_types::DEFAULT_DELAY_TEST_URL
    });

    // Custom valid URL: full-width auto-expanding input + 1 Hz telemetry sync must NOT clobber draft
    let url_input_width = find_by_label("input-delay-test-url").size().width;
    assert!(
        url_input_width >= 300.0,
        "delay test URL input must span full card width on 390px screen, got {url_input_width}"
    );
    find_by_label("input-delay-test-url")
        .set_accessible_value("  https://connectivitycheck.gstatic.com/generate_204\n");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    ui.sync_from_snapshot();
    assert_eq!(
        win.get_delay_test_url_text().as_str(),
        "  https://connectivitycheck.gstatic.com/generate_204\n"
    );
    find_by_label("btn-apply-delay-test-url").invoke_accessible_default_action();
    assert_eq!(
        win.get_delay_test_url().as_str(),
        "https://connectivitycheck.gstatic.com/generate_204"
    );
    assert_eq!(
        win.get_delay_test_url_text().as_str(),
        "https://connectivitycheck.gstatic.com/generate_204"
    );
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_total_ms(), 6_000);
    find_by_label("btn-dismiss-notice").invoke_accessible_default_action();
    wait_until(|| {
        controller.snapshot_clone().app_config.delay_test_url
            == "https://connectivitycheck.gstatic.com/generate_204"
    });
    assert_eq!(
        controller.snapshot_clone().app_config.delay_test_url,
        "https://connectivitycheck.gstatic.com/generate_204"
    );

    // Invalid URL rejected with 12s Error notice without mutating AppConfig
    find_by_label("input-delay-test-url").set_accessible_value("ftp://invalid.example/204");
    find_by_label("btn-apply-delay-test-url").invoke_accessible_default_action();
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_tone(), 3);
    assert_eq!(win.get_notice_total_ms(), 12_000);
    assert_eq!(
        win.get_delay_test_url().as_str(),
        "https://connectivitycheck.gstatic.com/generate_204"
    );
    assert_eq!(
        controller.snapshot_clone().app_config.delay_test_url,
        "https://connectivitycheck.gstatic.com/generate_204"
    );
    find_by_label("btn-dismiss-notice").invoke_accessible_default_action();
    assert!(!win.get_notice_visible());

    find_by_label("delay-method-tcping").invoke_accessible_default_action();
    assert_eq!(win.get_delay_test_method(), 1);
    wait_until(|| {
        controller.snapshot_clone().app_config.delay_test_method == DelayTestMethod::Tcping
    });
    assert_eq!(
        controller.snapshot_clone().app_config.delay_test_method,
        DelayTestMethod::Tcping
    );

    find_by_label("delay-method-ping").invoke_accessible_default_action();
    assert_eq!(win.get_delay_test_method(), 2);
    wait_until(|| {
        controller.snapshot_clone().app_config.delay_test_method == DelayTestMethod::Ping
    });
    assert_eq!(
        controller.snapshot_clone().app_config.delay_test_method,
        DelayTestMethod::Ping
    );

    find_by_label("delay-method-url").invoke_accessible_default_action();
    assert_eq!(win.get_delay_test_method(), 0);
    wait_until(|| {
        controller.snapshot_clone().app_config.delay_test_method == DelayTestMethod::UrlTest
    });
    assert_eq!(
        controller.snapshot_clone().app_config.delay_test_method,
        DelayTestMethod::UrlTest
    );

    find_by_label("delay-concurrency-16").invoke_accessible_default_action();
    assert_eq!(win.get_delay_test_concurrency(), 16);
    wait_until(|| {
        controller
            .snapshot_clone()
            .app_config
            .delay_test_concurrency
            == 16
    });
    assert_eq!(
        controller
            .snapshot_clone()
            .app_config
            .delay_test_concurrency,
        16
    );

    // Kernel Log Level (default info -> debug -> info) and Log Storage Capacity (default 250 -> 1000 -> 250)
    assert_eq!(win.get_log_level().as_str(), "info");
    assert_eq!(win.get_log_max_entries(), 250);
    find_by_label("log-level-debug").invoke_accessible_default_action();
    assert_eq!(win.get_log_level().as_str(), "debug");
    wait_until(|| controller.snapshot_clone().app_config.log_level == "debug");
    assert_eq!(controller.snapshot_clone().app_config.log_level, "debug");
    let mihomo_debug_yaml =
        fs::read_to_string(data_dir.join("mihomo.yaml")).expect("read persisted mihomo.yaml");
    assert!(
        mihomo_debug_yaml.contains("log-level: debug"),
        "expected debug log-level synced to mihomo.yaml, got:\n{mihomo_debug_yaml}"
    );
    find_by_label("log-level-info").invoke_accessible_default_action();
    assert_eq!(win.get_log_level().as_str(), "info");
    wait_until(|| controller.snapshot_clone().app_config.log_level == "info");
    assert_eq!(controller.snapshot_clone().app_config.log_level, "info");

    find_by_label("log-capacity-1000").invoke_accessible_default_action();
    assert_eq!(win.get_log_max_entries(), 1000);
    wait_until(|| controller.snapshot_clone().app_config.log_max_entries == 1000);
    assert_eq!(controller.snapshot_clone().app_config.log_max_entries, 1000);

    // Switch to Settings -> General & About sub-tab: Auto-check update interval & Ignore version
    find_by_label("subtab-settings-general").invoke_accessible_default_action();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(win.get_settings_sub_tab(), 2);
    assert_eq!(win.get_update_check_interval_hours(), 12);
    find_by_label("update-interval-0").invoke_accessible_default_action();
    assert_eq!(win.get_update_check_interval_hours(), 0);
    wait_until(|| {
        let cfg = &controller.snapshot_clone().app_config;
        !cfg.auto_check_update && cfg.update_check_interval_hours == 0
    });
    assert!(!controller.snapshot_clone().app_config.auto_check_update);
    assert_eq!(
        controller
            .snapshot_clone()
            .app_config
            .update_check_interval_hours,
        0
    );
    find_by_label("update-interval-12").invoke_accessible_default_action();
    assert_eq!(win.get_update_check_interval_hours(), 12);
    wait_until(|| {
        let cfg = &controller.snapshot_clone().app_config;
        cfg.auto_check_update && cfg.update_check_interval_hours == 12
    });
    assert!(controller.snapshot_clone().app_config.auto_check_update);
    assert_eq!(
        controller
            .snapshot_clone()
            .app_config
            .update_check_interval_hours,
        12
    );

    // Ignore available update clears status and persists ignored_update_version
    {
        let snap_arc = controller.snapshot();
        let mut snap = snap_arc.write();
        snap.update_state.status = cm_types::UpdateStatus::Available;
        snap.update_state.latest_version = "v9.9.9".to_string();
    }
    ui.sync_from_snapshot();
    assert_eq!(win.get_update_status(), 2);
    find_by_label("btn-ignore-update").invoke_accessible_default_action();
    wait_until(|| {
        controller
            .snapshot_clone()
            .app_config
            .ignored_update_version
            == "v9.9.9"
    });
    assert_eq!(
        controller
            .snapshot_clone()
            .app_config
            .ignored_update_version,
        "v9.9.9"
    );
    ui.sync_from_snapshot();
    assert_eq!(win.get_update_status(), 0);
    find_by_label("subtab-settings-network").invoke_accessible_default_action();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(win.get_settings_sub_tab(), 0);
    let persisted_cfg =
        cm_core::dirs::load_or_init_app_config(&data_dir).expect("reload persisted config.yaml");
    assert_eq!(persisted_cfg.delay_test_method, DelayTestMethod::UrlTest);
    assert_eq!(
        persisted_cfg.delay_test_url,
        "https://connectivitycheck.gstatic.com/generate_204"
    );
    assert_eq!(persisted_cfg.delay_test_concurrency, 16);

    let mut apps = Vec::with_capacity(500);
    for i in 0..500 {
        let is_sys = i % 5 == 0;
        let (pkg, label) = if i == 321 {
            ("org.telegram.messenger".to_string(), "Telegram".to_string())
        } else {
            (
                format!("com.macaron.app{i:03}"),
                format!("Macaron App {i:03}"),
            )
        };
        apps.push(InstalledAppInfo::from_package_and_label(pkg, label, is_sys));
    }
    controller.set_installed_apps(apps);
    ui.sync_from_snapshot();
    assert_eq!(win.get_installed_app_count(), 500);
    // System apps hidden by default -> 400 non-system apps
    assert_eq!(win.get_installed_apps().row_count(), 400);

    // Open Per-App overlay & filter by "tele"
    find_by_label("btn-open-per-app-picker").invoke_accessible_default_action();
    assert!(win.get_per_app_overlay_open());
    win.invoke_app_search_changed("tele".into());
    assert_eq!(win.get_installed_apps().row_count(), 1);
    assert_eq!(
        win.get_installed_apps()
            .row_data(0)
            .unwrap()
            .package_name
            .as_str(),
        "org.telegram.messenger"
    );
    win.invoke_toggle_app_package("org.telegram.messenger".into());
    assert_eq!(win.get_per_app_selected_count(), 1);

    // 7. Notice auto-dismiss settle via bounded 100ms Timer (6s info notice + 12s error duration check)
    win.set_per_app_overlay_open(false);
    win.invoke_paste_clipboard_url();
    assert_eq!(
        win.get_import_url_text().as_str(),
        "https://example.com/macaron-sub.yaml"
    );
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_total_ms(), 6_000);
    // Mid-countdown at 3s: still visible and progressing
    for _ in 0..30 {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
    }
    assert!(win.get_notice_visible());
    assert!(win.get_notice_elapsed_ms() >= 2_500);
    // Remaining 3.5s: timer auto-dismisses notice and stops at 0 Hz
    for _ in 0..35 {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(100));
    }
    assert!(
        !win.get_notice_visible(),
        "notice banner should auto-dismiss after 6s"
    );

    // Invalid mixed port triggers 12s error notice
    win.invoke_set_mixed_port("80".into());
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_total_ms(), 12_000);
    find_by_label("btn-dismiss-notice").invoke_accessible_default_action();
    assert!(!win.get_notice_visible());

    // 8. 200ms Back debounce: Overlay -> Settings -> Home, rapid duplicate ignored, >200ms on Home calls move_to_back
    win.set_active_tab(3);
    win.set_diagnostics_overlay_open(true);
    assert!(ui.handle_back_pressed(), "back closes open overlay first");
    assert!(!win.get_diagnostics_overlay_open());
    assert_eq!(win.get_active_tab(), 3);

    std::thread::sleep(Duration::from_millis(220));
    assert!(
        ui.handle_back_pressed(),
        "back from Settings returns to Home"
    );
    assert_eq!(win.get_active_tab(), 0);
    assert_eq!(platform.move_to_back_calls.load(Ordering::SeqCst), 0);

    // Immediate duplicate within 200ms must be ignored!
    assert!(
        !ui.handle_back_pressed(),
        "duplicate back press within 200ms must be debounced"
    );
    assert_eq!(platform.move_to_back_calls.load(Ordering::SeqCst), 0);

    // Wait > 200ms and press Back on root Home -> calls platform.move_to_back()
    std::thread::sleep(Duration::from_millis(220));
    assert!(!ui.handle_back_pressed());
    assert_eq!(platform.move_to_back_calls.load(Ordering::SeqCst), 1);

    // 9. Read-only live geometry probe JSON validation
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(16));
    let geo_raw = ui.export_geometry_json();
    let geo: serde_json::Value = serde_json::from_str(&geo_raw).expect("valid geometry JSON");
    assert!(geo["window_width_px"].as_f64().unwrap_or(0.0) > 300.0);
    assert!(geo["window_height_px"].as_f64().unwrap_or(0.0) > 700.0);
    assert_eq!(geo["active_tab"].as_i64(), Some(0));
    assert_eq!(geo["profile_count"].as_i64(), Some(1));
    assert_eq!(geo["group_count"].as_i64(), Some(2));
    assert_eq!(geo["rule_count"].as_i64(), Some(3));
    for key in [
        "tab_home",
        "tab_proxies",
        "tab_profiles",
        "tab_settings",
        "btn_connect",
        "btn_mode_rule",
        "btn_mode_global",
        "btn_mode_direct",
        "btn_theme_toggle",
        "btn_lang_cycle",
    ] {
        let elem = &geo["elements"][key];
        assert!(
            elem["width"].as_f64().unwrap_or(0.0) >= 44.0,
            "control '{key}' width should be >= 44px, got {elem}"
        );
        assert!(
            elem["height"].as_f64().unwrap_or(0.0) >= 44.0,
            "control '{key}' height should be >= 44px, got {elem}"
        );
        assert_eq!(
            elem["visible"].as_bool(),
            Some(true),
            "control '{key}' should be visible on Home"
        );
    }

    // 10. Proactive Private DNS reminder banner on Home & Settings + resume refresh
    win.set_active_tab(0);
    platform.private_dns_mode.store(2, Ordering::SeqCst);
    *platform.private_dns_hostname.lock() = "doh.pub".to_string();
    ui.restore_after_resume();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(win.get_private_dns_mode(), 2);
    assert_eq!(win.get_private_dns_hostname().as_str(), "doh.pub");
    assert!(!win.get_private_dns_banner_dismissed());

    find_by_label("btn-open-private-dns-settings").invoke_accessible_default_action();
    assert_eq!(
        platform.open_network_settings_calls.load(Ordering::SeqCst),
        1
    );

    // Tapping Connect while Private DNS is active emits a proactive Warning notice
    find_by_label("btn-connect").invoke_accessible_default_action();
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_tone(), 2);
    find_by_label("btn-dismiss-notice").invoke_accessible_default_action();
    assert!(!win.get_notice_visible());

    find_by_label("btn-dismiss-private-dns").invoke_accessible_default_action();
    assert!(win.get_private_dns_banner_dismissed());

    // Turning Private DNS off and resuming clears the warning and resets dismissal
    platform.private_dns_mode.store(0, Ordering::SeqCst);
    platform.private_dns_hostname.lock().clear();
    ui.restore_after_resume();
    assert_eq!(win.get_private_dns_mode(), 0);
    assert!(!win.get_private_dns_banner_dismissed());

    // 11. Background cache eviction & clean restore on sync_from_snapshot
    assert!(win.get_proxy_rows().row_count() > 0);
    assert_eq!(win.get_rules().row_count(), 3);
    ui.evict_background_caches();
    assert_eq!(win.get_proxy_rows().row_count(), 0);
    assert_eq!(win.get_rules().row_count(), 0);
    assert_eq!(win.get_connections().row_count(), 0);
    assert_eq!(win.get_logs().row_count(), 0);
    assert_eq!(win.get_installed_apps().row_count(), 0);
    ui.sync_from_snapshot();
    assert!(
        win.get_proxy_rows().row_count() > 0,
        "evicted proxy_rows should rebuild cleanly on sync_from_snapshot"
    );
    assert_eq!(
        win.get_rules().row_count(),
        3,
        "evicted rules should rebuild cleanly on sync_from_snapshot"
    );

    controller.shutdown();
    let _ = fs::remove_dir_all(&data_dir);
}

#[test]
fn persisted_language_in_config_yaml_is_preserved_across_launch_locale() {
    run_on_slint_test_thread(|| {
        persisted_language_in_config_yaml_is_preserved_across_launch_locale_inner();
    });
}

fn persisted_language_in_config_yaml_is_preserved_across_launch_locale_inner() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");

    // 1. Existing config.yaml with language: ja must NOT be overwritten by system en-US locale
    let persisted_dir = temp_data_dir("persisted_lang");
    fs::create_dir_all(&persisted_dir).expect("create persisted dir");
    fs::write(persisted_dir.join("config.yaml"), "language: ja\n").expect("write config.yaml");

    let controller = Arc::new(CoreController::new(
        persisted_dir.clone(),
        rt.handle().clone(),
    ));
    assert!(controller.has_persisted_config());
    assert_eq!(
        controller.snapshot_clone().app_config.language,
        AppLanguage::Ja
    );

    let platform = Arc::new(MockPlatform::default());
    let ui = MobileUiHandle::create(
        Arc::clone(&controller),
        Arc::clone(&platform) as Arc<dyn PlatformActions>,
        false,
        "en-US",
    )
    .expect("create MobileUiHandle with persisted config");

    let win = ui.window_weak().upgrade().expect("upgrade MainWindow");
    assert_eq!(win.global::<I18n>().get_lang().as_str(), "ja");
    assert_eq!(
        controller.snapshot_clone().app_config.language,
        AppLanguage::Ja
    );

    controller.shutdown();
    let _ = fs::remove_dir_all(&persisted_dir);

    // 2. First launch (no config.yaml yet) applies initial system locale en-US and persists it
    let fresh_dir = temp_data_dir("fresh_lang");
    let fresh_ctrl = Arc::new(CoreController::new(fresh_dir.clone(), rt.handle().clone()));
    assert!(!fresh_ctrl.has_persisted_config());

    let fresh_ui = MobileUiHandle::create(
        Arc::clone(&fresh_ctrl),
        Arc::clone(&platform) as Arc<dyn PlatformActions>,
        false,
        "en-US",
    )
    .expect("create MobileUiHandle on first launch");

    let fresh_win = fresh_ui
        .window_weak()
        .upgrade()
        .expect("upgrade fresh MainWindow");
    assert_eq!(fresh_win.global::<I18n>().get_lang().as_str(), "en");

    wait_until(|| fresh_ctrl.snapshot_clone().app_config.language == AppLanguage::En);
    assert_eq!(
        fresh_ctrl.snapshot_clone().app_config.language,
        AppLanguage::En
    );
    let saved_yaml = fs::read_to_string(fresh_dir.join("config.yaml")).expect("read saved config");
    assert!(
        saved_yaml.contains("language: en"),
        "expected persisted language: en, got:\n{saved_yaml}"
    );

    fresh_ctrl.shutdown();
    let _ = fs::remove_dir_all(&fresh_dir);
}

#[test]
fn locate_selected_proxy_expands_clears_filters_and_scrolls_pixel_exact() {
    run_on_slint_test_thread(|| {
        locate_selected_proxy_expands_clears_filters_and_scrolls_pixel_exact_inner();
    });
}

fn locate_selected_proxy_expands_clears_filters_and_scrolls_pixel_exact_inner() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("build tokio runtime");
    let data_dir = temp_data_dir("locate_exact");
    let controller = Arc::new(CoreController::new(data_dir.clone(), rt.handle().clone()));
    let platform = Arc::new(MockPlatform::default());

    let ui = MobileUiHandle::create(
        Arc::clone(&controller),
        Arc::clone(&platform) as Arc<dyn PlatformActions>,
        false,
        "zh-CN",
    )
    .expect("create MobileUiHandle");

    let win = ui.window_weak().upgrade().expect("upgrade MainWindow");
    win.window().set_size(slint::LogicalSize::new(390.0, 844.0));
    win.show().expect("show headless window");
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));

    let mut yaml = String::from("proxies:\n");
    for i in 0..2 {
        yaml.push_str(&format!(
            "  - name: \"Main {i:02}\"\n    type: ss\n    server: 10.0.0.{}\n    port: 443\n",
            i + 1
        ));
    }
    for i in 0..30 {
        yaml.push_str(&format!(
            "  - name: \"Node {i:02}\"\n    type: trojan\n    server: 10.0.1.{}\n    port: 443\n",
            i + 1
        ));
    }
    yaml.push_str("proxy-groups:\n  - name: \"Main\"\n    type: select\n    proxies:\n      - \"Main 00\"\n      - \"Main 01\"\n");
    yaml.push_str("  - name: \"TargetGroup\"\n    type: select\n    proxies:\n");
    for i in 0..30 {
        yaml.push_str(&format!("      - \"Node {i:02}\"\n"));
    }
    yaml.push_str("rules:\n  - MATCH,Main\n");

    controller.dispatch(CoreCommand::ImportProfileYaml {
        name: "30-Node Locate Profile".to_string(),
        yaml,
    });
    wait_until(|| controller.snapshot_clone().groups.len() >= 2);
    controller.dispatch(CoreCommand::SelectProxy {
        group: "TargetGroup".to_string(),
        node: "Node 22".to_string(),
    });
    wait_until(|| {
        controller
            .snapshot_clone()
            .groups
            .iter()
            .find(|g| g.name == "TargetGroup")
            .is_some_and(|g| g.now == "Node 22")
    });
    ui.sync_from_snapshot();

    let find_by_label = |label: &str| {
        i_slint_backend_testing::ElementHandle::find_by_accessible_label(&win, label)
            .next()
            .unwrap_or_else(|| panic!("expected element with accessible label '{label}'"))
    };

    find_by_label("tab-proxies").invoke_accessible_default_action();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(20));

    // Exact expected scroll for TargetGroup -> Node 22 with viewport_h = 600.0:
    // Row 0: Main header (64, y=0)
    // Row 1..2: Main 00 (60, y=72), Main 01 (60, y=140)
    // Row 3: TargetGroup header (64, y=208)
    // Row 4..33: Node 00..29 (60 each, y = 280 + k * 68)
    // Node 22: ty = 280 + 22 * 68 = 1776.0, center = 1806.0
    // total_content_h = 280 + 29 * 68 + 60 + 16 = 2328.0
    // max_scroll = 2328.0 - 600.0 = 1728.0
    // desired_scroll_y = (1806.0 - 300.0).clamp(0.0, 1728.0) = 1506.0 -> viewport_y = -1506.0
    const EXPECTED_VIEWPORT_Y_600: f32 = -1506.0;

    // 1. Collapsed group auto-expands and scrolls pixel-exact
    {
        let rows = win.get_proxy_rows();
        let target_hdr = (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .find(|r| r.is_header && r.group_name.as_str() == "TargetGroup")
            .expect("TargetGroup header present");
        assert!(
            !target_hdr.group_expanded,
            "second group should start collapsed"
        );
    }
    let locate_btn = find_by_label("btn-locate-group:TargetGroup");
    assert!(locate_btn.size().width >= 44.0 && locate_btn.size().height >= 44.0);
    locate_btn.invoke_accessible_default_action();
    assert!(
        win.get_proxy_list_viewport_y() < 0.0,
        "locating deep node via header button must scroll viewport-y negative, got {}",
        win.get_proxy_list_viewport_y()
    );
    assert!(win.get_locate_highlight_active());
    assert_eq!(win.get_locate_highlight_group().as_str(), "TargetGroup");
    assert_eq!(win.get_locate_highlight_node().as_str(), "Node 22");

    // Verify exact pixel formula for known viewport_h = 600.0
    win.invoke_locate_selected_proxy("TargetGroup".into(), 600.0);
    assert!(
        (win.get_proxy_list_viewport_y() - EXPECTED_VIEWPORT_Y_600).abs() <= 0.5,
        "expected viewport-y within 0.5px of {EXPECTED_VIEWPORT_Y_600}, got {}",
        win.get_proxy_list_viewport_y()
    );

    // 2. Search filter excluding selected node is cleared and scrolled pixel-exact
    win.set_proxy_search_query("Node 01".into());
    win.invoke_proxy_search_changed("Node 01".into());
    assert_eq!(
        win.get_proxy_list_viewport_y(),
        0.0,
        "changing search must reset viewport-y to 0"
    );
    win.invoke_locate_selected_proxy("TargetGroup".into(), 600.0);
    assert_eq!(
        win.get_proxy_search_query().as_str(),
        "",
        "locate must clear search filter that excludes selected node"
    );
    assert!(
        (win.get_proxy_list_viewport_y() - EXPECTED_VIEWPORT_Y_600).abs() <= 0.5,
        "expected viewport-y within 0.5px of {EXPECTED_VIEWPORT_Y_600} after clearing search, got {}",
        win.get_proxy_list_viewport_y()
    );

    // 3. Hide-offline hiding the selected node is cleared and scrolled pixel-exact
    {
        let snap_arc = controller.snapshot();
        let mut snap = snap_arc.write();
        let groups = Arc::make_mut(&mut snap.groups);
        let tg = groups
            .iter_mut()
            .find(|g| g.name == "TargetGroup")
            .expect("TargetGroup in snapshot");
        let node22 = tg
            .all
            .iter_mut()
            .find(|n| n.name == "Node 22")
            .expect("Node 22 in TargetGroup");
        node22.alive = false;
        node22.delay_ms = Some(0);
        snap.delay_update_seq = snap.delay_update_seq.saturating_add(1);
    }
    ui.sync_from_snapshot();
    win.invoke_toggle_proxy_hide_offline();
    assert!(win.get_proxy_hide_offline());
    assert_eq!(
        win.get_proxy_list_viewport_y(),
        0.0,
        "toggling hide-offline must reset viewport-y to 0"
    );
    {
        let rows = win.get_proxy_rows();
        let has_node22 = (0..rows.row_count())
            .filter_map(|i| rows.row_data(i))
            .any(|r| !r.is_header && r.node_name.as_str() == "Node 22");
        assert!(
            !has_node22,
            "offline Node 22 should be hidden when hide-offline is active"
        );
    }
    win.invoke_locate_selected_proxy("TargetGroup".into(), 600.0);
    assert!(
        !win.get_proxy_hide_offline(),
        "locate must disable hide-offline when selected node is offline"
    );
    assert!(
        (win.get_proxy_list_viewport_y() - EXPECTED_VIEWPORT_Y_600).abs() <= 0.5,
        "expected viewport-y within 0.5px of {EXPECTED_VIEWPORT_Y_600} after clearing hide-offline, got {}",
        win.get_proxy_list_viewport_y()
    );

    // 4. Rapid consecutive Locate restarts the 1200ms highlight timer cleanly (no premature clear)
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(50));
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(900));
    assert!(
        win.get_locate_highlight_active(),
        "highlight must still be active at t=950ms before re-trigger"
    );
    win.invoke_locate_selected_proxy("Main".into(), 600.0);
    assert!(win.get_locate_highlight_active());
    assert_eq!(win.get_locate_highlight_group().as_str(), "Main");
    // 600ms after re-trigger (1550ms after first trigger) -> must still be highlighted
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(600));
    assert!(
        win.get_locate_highlight_active(),
        "re-triggered highlight must not expire on the stale first timer deadline"
    );
    // 700ms more (1300ms after re-trigger) -> must auto-clear back to 0 Hz idle
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(700));
    assert!(!win.get_locate_highlight_active());
    assert_eq!(win.get_locate_highlight_group().as_str(), "");
    assert_eq!(win.get_locate_highlight_node().as_str(), "");

    // Missing group shows 6s Info notice
    win.invoke_locate_selected_proxy("NonExistentGroup".into(), 600.0);
    assert!(win.get_notice_visible());
    assert_eq!(win.get_notice_tone(), 0);
    assert_eq!(win.get_notice_total_ms(), 6_000);

    controller.shutdown();
    let _ = fs::remove_dir_all(&data_dir);
}
