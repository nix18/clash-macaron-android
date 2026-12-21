#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod android_fonts;
#[cfg(target_os = "android")]
mod jni_bridge;

use anyhow::{Context, Result};
use cm_core::CoreController;
use cm_types::{CoreCommand, InstalledAppInfo, OutboundMode, PerAppProxyMode};
use parking_lot::Mutex;
use serde::Deserialize;
use std::path::Path;
use tokio::sync::mpsc;

#[cfg(target_os = "android")]
use cm_ui::PlatformActions;
#[cfg(target_os = "android")]
use std::cell::RefCell;
#[cfg(target_os = "android")]
use std::rc::Rc;
#[cfg(target_os = "android")]
use std::sync::{Arc, Once};

const MAX_BUFFERED_EVENTS: usize = 64;

/// Events delivered asynchronously from Kotlin (`ClashActivity` / `NativeBridge`) into Rust.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformEvent {
    VpnStateChanged {
        running: bool,
        status_message: String,
        socket_path: String,
        secret: String,
        mode: String,
        started_at_ms: i64,
    },
    DeepLink {
        url: String,
    },
    YamlImported {
        name: String,
        content: String,
    },
    InstalledAppsLoaded {
        apps_json: String,
    },
    ClipboardText {
        text: String,
    },
    SystemThemeChanged {
        is_dark: bool,
    },
    LifecyclePause {
        paused: bool,
    },
    IgnoreUpdateVersion {
        version: String,
    },
    OpenUpdateSettings,
}

/// Thread-safe event hub that buffers early cold-start JNI callbacks until `android_main`
/// attaches its receiver, then replays them in FIFO order without dropping events.
pub struct EventHub {
    inner: Mutex<EventHubInner>,
}

struct EventHubInner {
    sender: Option<mpsc::UnboundedSender<PlatformEvent>>,
    pending: Vec<PlatformEvent>,
}

impl EventHub {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(EventHubInner {
                sender: None,
                pending: Vec::new(),
            }),
        }
    }

    pub fn send(&self, event: PlatformEvent) {
        let mut guard = self.inner.lock();
        if let Some(ref tx) = guard.sender {
            if tx.send(event).is_ok() {
                return;
            }
            guard.sender = None;
            return;
        }
        if guard.pending.len() >= MAX_BUFFERED_EVENTS {
            guard.pending.remove(0);
        }
        guard.pending.push(event);
    }

    pub fn attach(&self, sender: mpsc::UnboundedSender<PlatformEvent>) {
        let mut guard = self.inner.lock();
        for event in guard.pending.drain(..) {
            let _ = sender.send(event);
        }
        guard.sender = Some(sender);
    }

    pub fn detach(&self) {
        let mut guard = self.inner.lock();
        guard.sender = None;
    }
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

static PLATFORM_EVENTS: EventHub = EventHub::new();

pub fn global_event_hub() -> &'static EventHub {
    &PLATFORM_EVENTS
}

/// Returns whether the strictly read-only live UI geometry probe is enabled for this build.
pub const fn geometry_probe_enabled() -> bool {
    cfg!(any(debug_assertions, feature = "ci-walkthrough"))
}

/// Maps `PerAppProxyMode` to the exact intent extra string expected by `ClashVpnService.kt`.
pub const fn per_app_mode_to_android_extra(mode: PerAppProxyMode) -> &'static str {
    match mode {
        PerAppProxyMode::All => "all",
        PerAppProxyMode::Allowlist => "whitelist",
        PerAppProxyMode::Disallowlist => "blacklist",
    }
}

/// Distinguishes normal localized stopped labels (`Disconnected` / `未连接` / `未接続`)
/// from genuine VPN error messages so normal startup/disconnect never shows an error banner.
pub fn classify_stopped_error(status_message: &str) -> Option<String> {
    let trimmed = status_message.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("disconnected")
        || trimmed.eq_ignore_ascii_case("stopped")
        || trimmed == "未连接"
        || trimmed == "未接続"
    {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInstalledApp {
    package_name: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    is_system: bool,
}

/// Parses the JSON array produced by `ClashActivity.loadInstalledAppsAsync()` into `InstalledAppInfo`.
pub fn parse_installed_apps_json(raw_json: &str) -> Result<Vec<InstalledAppInfo>> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: Vec<RawInstalledApp> =
        serde_json::from_str(trimmed).context("parse installed apps JSON array")?;
    Ok(parsed
        .into_iter()
        .filter(|entry| !entry.package_name.trim().is_empty())
        .map(|entry| {
            let pkg = entry.package_name.trim().to_string();
            let label = if entry.label.trim().is_empty() {
                pkg.clone()
            } else {
                entry.label.trim().to_string()
            };
            InstalledAppInfo::from_package_and_label(pkg, label, entry.is_system)
        })
        .collect())
}

/// Tracks the currently attached live IPC target so idempotent `onResume` sync broadcasts
/// refresh live data without resetting the running VPN uptime clock.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AttachedIpcKey {
    pub socket_path: String,
    pub secret: String,
}

/// Dispatches a decoded [`PlatformEvent`] into `CoreController` and optional UI hooks.
pub fn apply_platform_event<FClip, FTheme>(
    event: PlatformEvent,
    controller: &CoreController,
    data_dir: &Path,
    attached_ipc: &mut Option<AttachedIpcKey>,
    mut on_clipboard_text: FClip,
    mut on_system_theme: FTheme,
) where
    FClip: FnMut(String),
    FTheme: FnMut(bool),
{
    match event {
        PlatformEvent::VpnStateChanged {
            running,
            status_message,
            socket_path,
            secret,
            mode,
            started_at_ms,
        } => {
            if !mode.trim().is_empty() {
                controller.sync_external_mode(OutboundMode::parse_lossy(&mode));
            }
            if running {
                let resolved_sock = if socket_path.trim().is_empty() {
                    cm_core::dirs::ipc_socket_path(data_dir)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    socket_path.trim().to_string()
                };
                let key = AttachedIpcKey {
                    socket_path: resolved_sock.clone(),
                    secret: secret.clone(),
                };
                let already_running_same = attached_ipc.as_ref() == Some(&key)
                    && controller.snapshot_clone().vpn_state.is_running();

                if already_running_same {
                    controller.dispatch(CoreCommand::RefreshAll);
                } else {
                    #[cfg(unix)]
                    {
                        let endpoint = cm_core::IpcEndpoint::UnixSocket(std::path::PathBuf::from(
                            resolved_sock,
                        ));
                        let secret_opt = (!secret.is_empty()).then_some(secret);
                        let started_opt = (started_at_ms > 0).then_some(started_at_ms as u64);
                        controller.attach_live_core_with_started_at(
                            endpoint,
                            secret_opt,
                            started_opt,
                        );
                        *attached_ipc = Some(key);
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = (resolved_sock, started_at_ms);
                        *attached_ipc = Some(key);
                        controller.dispatch(CoreCommand::RefreshAll);
                    }
                }
            } else {
                *attached_ipc = None;
                let err_opt = classify_stopped_error(&status_message);
                controller.detach_live_core(err_opt);
            }
        }
        PlatformEvent::DeepLink { url } => {
            if let Some((name, sub_url)) = cm_core::parse_deep_link_url(&url) {
                tracing::info!(%name, "importing profile from deep link");
                controller.dispatch(CoreCommand::ImportProfileUrl { name, url: sub_url });
            } else {
                tracing::warn!(%url, "ignored invalid or disallowed deep link URL");
            }
        }
        PlatformEvent::YamlImported { name, content } => {
            controller.dispatch(CoreCommand::ImportProfileYaml {
                name,
                yaml: content,
            });
        }
        PlatformEvent::InstalledAppsLoaded { apps_json } => {
            match parse_installed_apps_json(&apps_json) {
                Ok(apps) => controller.set_installed_apps(apps),
                Err(err) => tracing::warn!(%err, "failed to parse installed apps JSON"),
            }
        }
        PlatformEvent::ClipboardText { text } => {
            on_clipboard_text(text);
        }
        PlatformEvent::SystemThemeChanged { is_dark } => {
            on_system_theme(is_dark);
        }
        PlatformEvent::LifecyclePause { paused } => {
            controller.set_ui_hibernating(paused);
        }
        PlatformEvent::IgnoreUpdateVersion { version } => {
            controller.dispatch(CoreCommand::IgnoreUpdateVersion(version));
        }
        PlatformEvent::OpenUpdateSettings => {}
    }
}

#[cfg(target_os = "android")]
thread_local! {
    static ACTIVE_UI: RefCell<Option<Rc<cm_ui::MobileUiHandle>>> = const { RefCell::new(None) };
}

#[cfg(target_os = "android")]
pub(crate) fn with_active_ui<R>(f: impl FnOnce(&cm_ui::MobileUiHandle) -> R) -> Option<R> {
    ACTIVE_UI.with(|slot| slot.borrow().as_ref().map(|ui| f(ui.as_ref())))
}

#[cfg(target_os = "android")]
static LOGGER_INIT: Once = Once::new();

#[cfg(target_os = "android")]
fn init_android_logging() {
    LOGGER_INIT.call_once(|| {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(tracing::log::LevelFilter::Info)
                .with_tag("ClashMacaron"),
        );
    });
}

#[cfg(target_os = "android")]
fn purge_android_native_heap() {
    // Android Bionic Scudo mallopt constants (<malloc.h>):
    // M_PURGE = -101 (API 30+), M_PURGE_ALL = -104 (API 34+).
    const M_PURGE: libc::c_int = -101;
    const M_PURGE_ALL: libc::c_int = -104;
    type MalloptFn = unsafe extern "C" fn(libc::c_int, libc::c_int) -> libc::c_int;

    // SAFETY: `dlsym(RTLD_DEFAULT, "mallopt")` resolves Bionic's `mallopt` symbol if present
    // (API 26+) and Bionic safely returns 0 for unsupported option codes on older Android versions.
    let sym = unsafe { libc::dlsym(libc::RTLD_DEFAULT, b"mallopt\0".as_ptr().cast()) };
    if sym.is_null() {
        return;
    }
    let mallopt: MalloptFn = unsafe { std::mem::transmute::<*mut libc::c_void, MalloptFn>(sym) };
    let purged = unsafe { mallopt(M_PURGE_ALL, 0) };
    if purged == 0 {
        unsafe {
            let _ = mallopt(M_PURGE, 0);
        }
    }
}

#[cfg(target_os = "android")]
static APP_IN_BACKGROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "android")]
fn schedule_memory_trim(evict_ui_models: bool) {
    let posted = slint::invoke_from_event_loop(move || {
        if evict_ui_models {
            with_active_ui(|ui| ui.evict_background_caches());
        }
        cm_core::geoip::clear_mmdb_cache();
        purge_android_native_heap();
    });
    if posted.is_err() {
        cm_core::geoip::clear_mmdb_cache();
        purge_android_native_heap();
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnTrimMemory<'local>(
    _env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    level: jni::sys::jint,
) {
    // ComponentCallbacks2.TRIM_MEMORY_UI_HIDDEN = 20
    if level >= 20 {
        if level == 20 {
            APP_IN_BACKGROUND.store(true, std::sync::atomic::Ordering::Release);
        }
        let evict_ui = level == 20 || APP_IN_BACKGROUND.load(std::sync::atomic::Ordering::Acquire);
        schedule_memory_trim(evict_ui);
    }
}

#[cfg(target_os = "android")]
struct FilteredAndroidPlatformActions {
    inner: jni_bridge::AndroidPlatformActions,
    jni_target: Option<(jni::JavaVM, jni::objects::GlobalRef)>,
}

#[cfg(target_os = "android")]
impl FilteredAndroidPlatformActions {
    fn new(inner: jni_bridge::AndroidPlatformActions, app: &slint::android::AndroidApp) -> Self {
        let jni_target = Self::attach_activity_handle(app);
        Self { inner, jni_target }
    }

    fn attach_activity_handle(
        app: &slint::android::AndroidApp,
    ) -> Option<(jni::JavaVM, jni::objects::GlobalRef)> {
        let vm_ptr = app.vm_as_ptr() as *mut jni::sys::JavaVM;
        let activity_ptr = app.activity_as_ptr() as jni::sys::jobject;
        if vm_ptr.is_null() || activity_ptr.is_null() {
            return None;
        }
        // SAFETY: `AndroidApp` guarantees valid `JavaVM*` and `jobject` pointers for the activity.
        let vm = unsafe { jni::JavaVM::from_raw(vm_ptr) }.ok()?;
        let activity = {
            let env = vm.attach_current_thread().ok()?;
            let local_activity = unsafe { jni::objects::JObject::from_raw(activity_ptr) };
            env.new_global_ref(&local_activity).ok()?
        };
        Some((vm, activity))
    }

    fn try_call_filtered_apps_method(&self, method: &str, include_system: bool) -> bool {
        let Some((ref vm, ref activity)) = self.jni_target else {
            return false;
        };
        let Ok(mut env) = vm.attach_current_thread() else {
            return false;
        };
        let obj = activity.as_obj();
        env.with_local_frame(8, |env| {
            let res = env.call_method(
                obj,
                method,
                "(Z)V",
                &[jni::objects::JValue::Bool(u8::from(include_system))],
            );
            if matches!(env.exception_check(), Ok(true)) {
                let _ = env.exception_clear();
                return Ok::<bool, jni::errors::Error>(false);
            }
            Ok(res.and_then(|v| v.v()).is_ok())
        })
        .unwrap_or(false)
    }
}

#[cfg(target_os = "android")]
impl cm_ui::PlatformActions for FilteredAndroidPlatformActions {
    fn read_clipboard(&self) -> Option<String> {
        self.inner.read_clipboard()
    }

    fn write_clipboard(&self, text: &str) -> bool {
        self.inner.write_clipboard(text)
    }

    fn open_yaml_picker(&self) {
        self.inner.open_yaml_picker();
    }

    fn load_installed_apps(&self) {
        self.inner.load_installed_apps();
    }

    fn load_installed_apps_filtered(&self, include_system: bool) {
        if self.try_call_filtered_apps_method("loadInstalledAppsAsync", include_system) {
            return;
        }
        if self.try_call_filtered_apps_method("requestInstalledApps", include_system) {
            return;
        }
        self.inner.load_installed_apps();
    }

    fn set_boot_auto_start(&self, enabled: bool) {
        self.inner.set_boot_auto_start(enabled);
    }

    fn set_hide_from_recents(&self, enabled: bool) {
        self.inner.set_hide_from_recents(enabled);
    }

    fn is_ignoring_battery_optimizations(&self) -> bool {
        self.inner.is_ignoring_battery_optimizations()
    }

    fn request_ignore_battery_optimizations(&self) {
        self.inner.request_ignore_battery_optimizations();
    }

    fn open_system_vpn_settings(&self) {
        self.inner.open_system_vpn_settings();
    }

    fn private_dns_mode(&self) -> i32 {
        self.inner.private_dns_mode()
    }

    fn private_dns_hostname(&self) -> String {
        self.inner.private_dns_hostname()
    }

    fn open_system_network_settings(&self) {
        self.inner.open_system_network_settings();
    }

    fn set_system_bars_dark(&self, is_dark: bool) {
        self.inner.set_system_bars_dark(is_dark);
    }

    fn move_to_back(&self) {
        self.inner.move_to_back();
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub fn android_main(app: slint::android::AndroidApp) {
    use slint::android::android_activity::{MainEvent, PollEvent};
    use slint::ComponentHandle;

    init_android_logging();

    if let Err(err) = slint::android::init_with_event_listener(app.clone(), |event| match event {
        PollEvent::Main(MainEvent::TerminateWindow { .. }) => {
            APP_IN_BACKGROUND.store(true, std::sync::atomic::Ordering::Release);
            schedule_memory_trim(true);
        }
        PollEvent::Main(MainEvent::LowMemory) => {
            let evict_ui = APP_IN_BACKGROUND.load(std::sync::atomic::Ordering::Acquire);
            schedule_memory_trim(evict_ui);
        }
        _ => {}
    }) {
        tracing::warn!(%err, "slint::android::init_with_event_listener returned non-fatal status (possibly re-entry)");
    }

    let bridge = match jni_bridge::AndroidBridge::from_android_app(&app) {
        Ok(b) => Arc::new(b),
        Err(err) => {
            tracing::error!(%err, "failed to initialize AndroidBridge from AndroidApp");
            return;
        }
    };
    jni_bridge::set_active_bridge(Some(Arc::clone(&bridge)));

    let data_dir = bridge.no_backup_dir_path();
    let initial_dark = bridge.is_system_dark_mode();
    let initial_locale = bridge.system_locale_tag();
    android_fonts::register_android_system_font_fallbacks(&initial_locale);

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(10)
        .thread_keep_alive(std::time::Duration::from_secs(10))
        .thread_stack_size(768 * 1024)
        .thread_name("cm-core-worker")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            tracing::error!(%err, "failed to create Tokio runtime");
            jni_bridge::set_active_bridge(None);
            return;
        }
    };

    let vpn_backend = Arc::new(jni_bridge::AndroidVpnBackend::new(
        Arc::clone(&bridge),
        data_dir.clone(),
    ));
    let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {
        let _ = slint::invoke_from_event_loop(|| {
            with_active_ui(|ui| ui.sync_from_snapshot());
        });
    });

    let controller = Arc::new(CoreController::new_with_hooks(
        data_dir.clone(),
        runtime.handle().clone(),
        Some(vpn_backend.clone()),
        Some(on_change),
    ));
    vpn_backend.attach_snapshot(controller.snapshot());

    let platform_actions: Arc<dyn cm_ui::PlatformActions> =
        Arc::new(FilteredAndroidPlatformActions::new(
            jni_bridge::AndroidPlatformActions::new(Arc::clone(&bridge)),
            &app,
        ));

    let ui = match cm_ui::MobileUiHandle::create(
        Arc::clone(&controller),
        platform_actions,
        initial_dark,
        &initial_locale,
    ) {
        Ok(handle) => Rc::new(handle),
        Err(err) => {
            tracing::error!(%err, "failed to create MobileUiHandle");
            controller.shutdown();
            jni_bridge::set_active_bridge(None);
            return;
        }
    };

    let window = match ui.window_weak().upgrade() {
        Some(w) => w,
        None => {
            tracing::error!("MainWindow weak reference expired immediately after creation");
            controller.shutdown();
            jni_bridge::set_active_bridge(None);
            return;
        }
    };

    ACTIVE_UI.with(|slot| {
        *slot.borrow_mut() = Some(Rc::clone(&ui));
    });

    let (evt_tx, mut evt_rx) = mpsc::unbounded_channel::<PlatformEvent>();
    global_event_hub().attach(evt_tx);
    // Explicitly sync live :vpn state once EventHub is attached so cold relaunch
    // never misses an early onCreate broadcast while native code was initializing.
    bridge.request_vpn_state_sync();

    let pump_ctrl = Arc::clone(&controller);
    let pump_dir = data_dir.clone();
    let pump_task = runtime.spawn(async move {
        let mut attached_ipc: Option<AttachedIpcKey> = None;
        while let Some(evt) = evt_rx.recv().await {
            if let PlatformEvent::LifecyclePause { paused } = evt {
                APP_IN_BACKGROUND.store(paused, std::sync::atomic::Ordering::Release);
            }
            let resumed = matches!(evt, PlatformEvent::LifecyclePause { paused: false });
            let open_settings = matches!(evt, PlatformEvent::OpenUpdateSettings);
            apply_platform_event(
                evt,
                &pump_ctrl,
                &pump_dir,
                &mut attached_ipc,
                |text| {
                    let _ = slint::invoke_from_event_loop(move || {
                        with_active_ui(|ui| ui.set_import_url_text(&text));
                    });
                },
                |is_dark| {
                    let _ = slint::invoke_from_event_loop(move || {
                        with_active_ui(|ui| ui.set_system_dark(is_dark));
                    });
                },
            );
            if resumed {
                let _ = slint::invoke_from_event_loop(|| {
                    with_active_ui(|ui| ui.restore_after_resume());
                });
            }
            if open_settings {
                let _ = slint::invoke_from_event_loop(|| {
                    with_active_ui(|ui| ui.open_settings_tab());
                });
            }
        }
    });

    if let Err(err) = window.run() {
        tracing::error!(%err, "Slint MainWindow event loop exited with error");
    }

    // Clean teardown in reverse order so Activity recreate starts fresh.
    global_event_hub().detach();
    pump_task.abort();
    ACTIVE_UI.with(|slot| {
        slot.borrow_mut().take();
    });
    drop(window);
    drop(ui);
    controller.shutdown();
    jni_bridge::set_active_bridge(None);
    runtime.shutdown_timeout(std::time::Duration::from_millis(500));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir(tag: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "cm_android_test_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn installed_apps_json_parsing_handles_valid_fallback_and_errors() {
        let json = r#"[
            {"packageName": "org.mozilla.firefox", "label": "Firefox", "isSystem": false},
            {"packageName": "com.android.settings", "label": "", "isSystem": true},
            {"packageName": "jp.co.example.app", "label": "日本語アプリ", "isSystem": false},
            {"packageName": "   ", "label": "Ignored", "isSystem": false}
        ]"#;
        let apps = parse_installed_apps_json(json).expect("parse installed apps");
        assert_eq!(apps.len(), 3);

        assert_eq!(apps[0].package_name, "org.mozilla.firefox");
        assert_eq!(apps[0].label, "Firefox");
        assert_eq!(apps[0].monogram, "F");
        assert!(!apps[0].is_system);

        assert_eq!(apps[1].package_name, "com.android.settings");
        assert_eq!(apps[1].label, "com.android.settings");
        assert!(apps[1].is_system);

        assert_eq!(apps[2].monogram, "日");

        assert!(parse_installed_apps_json("   ").unwrap().is_empty());
        assert!(parse_installed_apps_json("[]").unwrap().is_empty());
        assert!(parse_installed_apps_json("{not-an-array}").is_err());
    }

    #[test]
    fn per_app_mode_and_stopped_status_classification_match_android_contract() {
        assert_eq!(per_app_mode_to_android_extra(PerAppProxyMode::All), "all");
        assert_eq!(
            per_app_mode_to_android_extra(PerAppProxyMode::Allowlist),
            "whitelist"
        );
        assert_eq!(
            per_app_mode_to_android_extra(PerAppProxyMode::Disallowlist),
            "blacklist"
        );

        assert_eq!(classify_stopped_error(""), None);
        assert_eq!(classify_stopped_error("Disconnected"), None);
        assert_eq!(classify_stopped_error("stopped"), None);
        assert_eq!(classify_stopped_error("未连接"), None);
        assert_eq!(classify_stopped_error("未接続"), None);
        assert_eq!(
            classify_stopped_error("VPN permission denied"),
            Some("VPN permission denied".to_string())
        );
    }

    #[test]
    fn event_hub_buffers_cold_start_events_and_supports_reattach() {
        let hub = EventHub::new();
        hub.send(PlatformEvent::SystemThemeChanged { is_dark: true });
        hub.send(PlatformEvent::ClipboardText {
            text: "https://example.com/sub.yaml".to_string(),
        });

        let (tx1, mut rx1) = mpsc::unbounded_channel();
        hub.attach(tx1);
        assert_eq!(
            rx1.try_recv().unwrap(),
            PlatformEvent::SystemThemeChanged { is_dark: true }
        );
        assert_eq!(
            rx1.try_recv().unwrap(),
            PlatformEvent::ClipboardText {
                text: "https://example.com/sub.yaml".to_string()
            }
        );

        hub.send(PlatformEvent::LifecyclePause { paused: true });
        assert_eq!(
            rx1.try_recv().unwrap(),
            PlatformEvent::LifecyclePause { paused: true }
        );

        // Simulate Activity teardown + recreate
        hub.detach();
        hub.send(PlatformEvent::LifecyclePause { paused: false });
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        hub.attach(tx2);
        assert_eq!(
            rx2.try_recv().unwrap(),
            PlatformEvent::LifecyclePause { paused: false }
        );
    }

    #[tokio::test]
    async fn platform_event_marshaling_updates_controller_and_ui_hooks() {
        let dir = temp_dir("marshal");
        let controller = CoreController::new(dir.clone(), tokio::runtime::Handle::current());
        let mut attached_ipc = None;
        let mut clip_seen = Vec::new();
        let mut theme_seen = Vec::new();

        apply_platform_event(
            PlatformEvent::InstalledAppsLoaded {
                apps_json: r#"[{"packageName":"org.telegram.messenger","label":"Telegram","isSystem":false}]"#
                    .to_string(),
            },
            &controller,
            &dir,
            &mut attached_ipc,
            |c| clip_seen.push(c),
            |d| theme_seen.push(d),
        );
        assert_eq!(controller.snapshot_clone().installed_apps.len(), 1);
        assert_eq!(
            controller.snapshot_clone().installed_apps[0].package_name,
            "org.telegram.messenger"
        );

        apply_platform_event(
            PlatformEvent::ClipboardText {
                text: "https://demo.invalid/sub.yaml".to_string(),
            },
            &controller,
            &dir,
            &mut attached_ipc,
            |c| clip_seen.push(c),
            |d| theme_seen.push(d),
        );
        apply_platform_event(
            PlatformEvent::SystemThemeChanged { is_dark: true },
            &controller,
            &dir,
            &mut attached_ipc,
            |c| clip_seen.push(c),
            |d| theme_seen.push(d),
        );
        apply_platform_event(
            PlatformEvent::LifecyclePause { paused: true },
            &controller,
            &dir,
            &mut attached_ipc,
            |c| clip_seen.push(c),
            |d| theme_seen.push(d),
        );
        assert_eq!(clip_seen, vec!["https://demo.invalid/sub.yaml"]);
        assert_eq!(theme_seen, vec![true]);
        assert!(controller.ui_hibernating().load(Ordering::Relaxed));

        apply_platform_event(
            PlatformEvent::YamlImported {
                name: "Demo".to_string(),
                content: "proxies:\n  - name: \"🇭🇰 HK 01\"\n    type: ss\n    server: 1.2.3.4\n    port: 443\nproxy-groups:\n  - name: Proxy\n    type: select\n    proxies:\n      - \"🇭🇰 HK 01\"\n      - DIRECT\nrules:\n  - MATCH,Proxy\n".to_string(),
            },
            &controller,
            &dir,
            &mut attached_ipc,
            |c| clip_seen.push(c),
            |d| theme_seen.push(d),
        );

        for _ in 0..40 {
            if !controller.snapshot_clone().profiles.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert_eq!(controller.snapshot_clone().profiles.len(), 1);
        assert_eq!(controller.snapshot_clone().groups.len(), 1);

        // Normal stopped status leaves state Stopped (not Error)
        apply_platform_event(
            PlatformEvent::VpnStateChanged {
                running: false,
                status_message: "Disconnected".to_string(),
                socket_path: String::new(),
                secret: String::new(),
                mode: "global".to_string(),
                started_at_ms: 0,
            },
            &controller,
            &dir,
            &mut attached_ipc,
            |_| {},
            |_| {},
        );
        assert_eq!(
            controller.snapshot_clone().vpn_state,
            cm_types::VpnRuntimeState::Stopped
        );
        assert_eq!(
            controller.snapshot_clone().outbound_mode,
            OutboundMode::Global
        );

        // Error message transitions to Error
        apply_platform_event(
            PlatformEvent::VpnStateChanged {
                running: false,
                status_message: "VPN permission denied".to_string(),
                socket_path: String::new(),
                secret: String::new(),
                mode: String::new(),
                started_at_ms: 0,
            },
            &controller,
            &dir,
            &mut attached_ipc,
            |_| {},
            |_| {},
        );
        assert_eq!(
            controller.snapshot_clone().vpn_state,
            cm_types::VpnRuntimeState::Error("VPN permission denied".to_string())
        );

        controller.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
