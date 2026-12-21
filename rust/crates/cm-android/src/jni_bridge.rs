#![cfg(target_os = "android")]

use crate::{
    geometry_probe_enabled, global_event_hub, per_app_mode_to_android_extra, with_active_ui,
    PlatformEvent,
};
use anyhow::{anyhow, Context, Result};
use cm_core::VpnBackend;
use cm_types::UiSnapshot;
use cm_ui::PlatformActions;
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::{jboolean, jint, jlong, jstring};
use jni::{JNIEnv, JavaVM};
use parking_lot::{Mutex, RwLock};
use std::path::{Path, PathBuf};
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::Duration;

static ACTIVE_BRIDGE: Mutex<Option<Arc<AndroidBridge>>> = Mutex::new(None);

pub fn set_active_bridge(bridge: Option<Arc<AndroidBridge>>) {
    *ACTIVE_BRIDGE.lock() = bridge;
}

pub struct AndroidBridge {
    vm: JavaVM,
    activity: GlobalRef,
}

impl AndroidBridge {
    pub fn from_android_app(app: &slint::android::AndroidApp) -> Result<Self> {
        let vm_ptr = app.vm_as_ptr() as *mut jni::sys::JavaVM;
        if vm_ptr.is_null() {
            anyhow::bail!("AndroidApp JavaVM pointer is null");
        }
        let activity_ptr = app.activity_as_ptr() as jni::sys::jobject;
        if activity_ptr.is_null() {
            anyhow::bail!("AndroidApp activity pointer is null");
        }

        // SAFETY: `AndroidApp` guarantees valid `JavaVM*` and `jobject` pointers for the activity.
        let vm = unsafe { JavaVM::from_raw(vm_ptr) }.context("construct JavaVM from raw ptr")?;
        let activity_ref = {
            let env = vm
                .attach_current_thread()
                .context("attach current thread for ClashActivity GlobalRef")?;
            let local_activity = unsafe { JObject::from_raw(activity_ptr) };
            env.new_global_ref(&local_activity)
                .context("create GlobalRef for ClashActivity")?
        };

        Ok(Self {
            vm,
            activity: activity_ref,
        })
    }

    fn with_env<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> Result<T>,
    {
        let mut env = self
            .vm
            .attach_current_thread()
            .context("attach JNI current thread")?;
        let obj = self.activity.as_obj();
        env.with_local_frame(24, |env| {
            let res = f(env, obj);
            if matches!(env.exception_check(), Ok(true)) {
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
            res
        })
    }

    fn call_string_no_args(&self, method: &str) -> Result<String> {
        self.with_env(|env, obj| {
            let val = env
                .call_method(obj, method, "()Ljava/lang/String;", &[])
                .with_context(|| format!("JNI call ClashActivity.{method}() failed"))?;
            let j_obj = val.l().context("expected String object return")?;
            if j_obj.is_null() {
                return Ok(String::new());
            }
            let j_str = JString::from(j_obj);
            let text: String = env
                .get_string(&j_str)
                .context("decode Java String return")?
                .into();
            Ok(text)
        })
    }

    fn call_bool_no_args(&self, method: &str) -> Result<bool> {
        self.with_env(|env, obj| {
            let val = env
                .call_method(obj, method, "()Z", &[])
                .with_context(|| format!("JNI call ClashActivity.{method}() failed"))?;
            val.z().context("expected boolean return")
        })
    }

    fn call_void_no_args(&self, method: &str) -> Result<()> {
        self.with_env(|env, obj| {
            let val = env
                .call_method(obj, method, "()V", &[])
                .with_context(|| format!("JNI call ClashActivity.{method}() failed"))?;
            val.v().context("expected void return")
        })
    }

    pub fn no_backup_dir_path(&self) -> PathBuf {
        match self.call_string_no_args("getNoBackupDirPath") {
            Ok(path) if !path.trim().is_empty() => PathBuf::from(path),
            Ok(_) => PathBuf::from("/data/local/tmp/clash-macaron"),
            Err(err) => {
                tracing::error!(%err, "getNoBackupDirPath failed");
                PathBuf::from("/data/local/tmp/clash-macaron")
            }
        }
    }

    pub fn is_system_dark_mode(&self) -> bool {
        self.call_bool_no_args("isSystemDarkMode").unwrap_or(false)
    }

    pub fn system_locale_tag(&self) -> String {
        self.call_string_no_args("getSystemLocaleTag")
            .unwrap_or_else(|_| "zh-CN".to_string())
    }

    pub fn primary_abi(&self) -> Option<String> {
        self.call_string_no_args("getPrimaryAbi")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn install_apk_file(&self, apk_path: &str) -> Result<bool> {
        self.with_env(|env, obj| {
            let j_path = env
                .new_string(apk_path)
                .context("allocate apkPath JString")?;
            let val = env
                .call_method(
                    obj,
                    "installApkFile",
                    "(Ljava/lang/String;)Z",
                    &[JValue::Object(&j_path)],
                )
                .context("JNI call ClashActivity.installApkFile failed")?;
            val.z()
                .context("expected boolean return from installApkFile")
        })
    }

    pub fn show_update_notification(&self, version: &str, size_text: &str) {
        let res = self.with_env(|env, obj| {
            let j_ver = env
                .new_string(version)
                .context("allocate version JString")?;
            let j_size = env
                .new_string(size_text)
                .context("allocate sizeText JString")?;
            let val = env
                .call_method(
                    obj,
                    "showUpdateNotification",
                    "(Ljava/lang/String;Ljava/lang/String;)V",
                    &[JValue::Object(&j_ver), JValue::Object(&j_size)],
                )
                .context("JNI call ClashActivity.showUpdateNotification failed")?;
            val.v().context("expected void return")
        });
        if let Err(err) = res {
            tracing::warn!(%err, version, "showUpdateNotification failed");
        }
    }

    pub fn cancel_update_notification(&self) {
        if let Err(err) = self.call_void_no_args("cancelUpdateNotification") {
            tracing::warn!(%err, "cancelUpdateNotification failed");
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn request_start_vpn(
        &self,
        config_path: &str,
        socket_path: &str,
        secret: &str,
        per_app_mode: &str,
        per_app_packages_csv: &str,
        ipv6: bool,
        bypass_lan: bool,
        allow_bypass: bool,
        mixed_port: i32,
    ) -> Result<bool> {
        self.with_env(|env, obj| {
            let j_cfg = env
                .new_string(config_path)
                .context("allocate configPath JString")?;
            let j_sock = env
                .new_string(socket_path)
                .context("allocate socketPath JString")?;
            let j_sec = env.new_string(secret).context("allocate secret JString")?;
            let j_mode = env
                .new_string(per_app_mode)
                .context("allocate perAppMode JString")?;
            let j_pkgs = env
                .new_string(per_app_packages_csv)
                .context("allocate perAppPackagesCsv JString")?;

            let args = [
                JValue::Object(&j_cfg),
                JValue::Object(&j_sock),
                JValue::Object(&j_sec),
                JValue::Object(&j_mode),
                JValue::Object(&j_pkgs),
                JValue::Bool(u8::from(ipv6)),
                JValue::Bool(u8::from(bypass_lan)),
                JValue::Bool(u8::from(allow_bypass)),
                JValue::Int(mixed_port as jint),
            ];
            let val = env
                .call_method(
                    obj,
                    "requestStartVpn",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZZI)Z",
                    &args,
                )
                .context("JNI call ClashActivity.requestStartVpn failed")?;
            val.z().context("expected boolean return from requestStartVpn")
        })
    }

    pub fn request_stop_vpn(&self) -> Result<()> {
        self.call_void_no_args("requestStopVpn")
    }

    pub fn request_vpn_state_sync(&self) {
        if let Err(err) = self.call_void_no_args("requestVpnStateSync") {
            tracing::warn!(%err, "requestVpnStateSync failed");
        }
    }

    pub fn read_clipboard_text(&self) -> Option<String> {
        self.call_string_no_args("readClipboardText")
            .ok()
            .filter(|s| !s.is_empty())
    }

    pub fn write_clipboard_text(&self, text: &str) -> bool {
        self.with_env(|env, obj| {
            let j_text = env.new_string(text).context("allocate clipboard JString")?;
            let val = env
                .call_method(
                    obj,
                    "writeClipboardText",
                    "(Ljava/lang/String;)Z",
                    &[JValue::Object(&j_text)],
                )
                .context("JNI call ClashActivity.writeClipboardText failed")?;
            val.z().context("expected boolean return")
        })
        .unwrap_or(false)
    }

    pub fn open_yaml_file_picker(&self) {
        if let Err(err) = self.call_void_no_args("openYamlFilePicker") {
            tracing::warn!(%err, "openYamlFilePicker failed");
        }
    }

    pub fn load_installed_apps_async(&self) {
        if let Err(err) = self.call_void_no_args("loadInstalledAppsAsync") {
            tracing::warn!(%err, "loadInstalledAppsAsync failed");
        }
    }

    pub fn set_boot_auto_start_enabled(&self, enabled: bool) {
        let res = self.with_env(|env, obj| {
            let val = env
                .call_method(
                    obj,
                    "setBootAutoStartEnabled",
                    "(Z)V",
                    &[JValue::Bool(u8::from(enabled))],
                )
                .context("JNI call ClashActivity.setBootAutoStartEnabled failed")?;
            val.v().context("expected void return")
        });
        if let Err(err) = res {
            tracing::warn!(%err, enabled, "setBootAutoStartEnabled failed");
        }
    }

    pub(crate) fn apply_theme_system_bars(&self, is_dark: bool) {
        let res = self.with_env(|env, obj| {
            let val = env
                .call_method(
                    obj,
                    "applyThemeSystemBars",
                    "(Z)V",
                    &[JValue::Bool(u8::from(is_dark))],
                )
                .context("JNI call ClashActivity.applyThemeSystemBars failed")?;
            val.v().context("expected void return")
        });
        if let Err(err) = res {
            tracing::warn!(%err, is_dark, "applyThemeSystemBars failed");
        }
    }

    pub fn move_app_to_back(&self) {
        if let Err(err) = self.call_void_no_args("moveAppToBack") {
            tracing::warn!(%err, "moveAppToBack failed");
        }
    }

    pub fn set_hide_from_recents_enabled(&self, enabled: bool) {
        let res = self.with_env(|env, obj| {
            let val = env
                .call_method(
                    obj,
                    "setHideFromRecentsEnabled",
                    "(Z)V",
                    &[JValue::Bool(u8::from(enabled))],
                )
                .context("JNI call ClashActivity.setHideFromRecentsEnabled failed")?;
            val.v().context("expected void return")
        });
        if let Err(err) = res {
            tracing::warn!(%err, enabled, "setHideFromRecentsEnabled failed");
        }
    }

    pub fn is_ignoring_battery_optimizations(&self) -> bool {
        self.call_bool_no_args("isIgnoringBatteryOptimizations")
            .unwrap_or(false)
    }

    pub fn request_ignore_battery_optimizations(&self) {
        if let Err(err) = self.call_void_no_args("requestIgnoreBatteryOptimizations") {
            tracing::warn!(%err, "requestIgnoreBatteryOptimizations failed");
        }
    }

    pub fn open_system_vpn_settings(&self) {
        if let Err(err) = self.call_void_no_args("openSystemVpnSettings") {
            tracing::warn!(%err, "openSystemVpnSettings failed");
        }
    }

    pub fn get_private_dns_mode(&self) -> i32 {
        match self
            .call_string_no_args("getPrivateDnsMode")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("hostname") => 2,
            Some("opportunistic") => 1,
            _ => 0,
        }
    }

    pub fn get_private_dns_specifier(&self) -> String {
        self.call_string_no_args("getPrivateDnsSpecifier")
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    pub fn open_system_network_settings(&self) {
        if let Err(err) = self.call_void_no_args("openSystemNetworkSettings") {
            tracing::warn!(%err, "openSystemNetworkSettings failed");
        }
    }
}

pub struct AndroidVpnBackend {
    bridge: Arc<AndroidBridge>,
    data_dir: PathBuf,
    snapshot: RwLock<Option<Arc<RwLock<UiSnapshot>>>>,
}

impl AndroidVpnBackend {
    pub fn new(bridge: Arc<AndroidBridge>, data_dir: PathBuf) -> Self {
        Self {
            bridge,
            data_dir,
            snapshot: RwLock::new(None),
        }
    }

    pub fn attach_snapshot(&self, snapshot: Arc<RwLock<UiSnapshot>>) {
        *self.snapshot.write() = Some(snapshot);
    }
}

impl VpnBackend for AndroidVpnBackend {
    fn start_vpn(&self, compiled_config_path: &Path, ipc_secret: &str) -> Result<()> {
        let socket_path = cm_core::dirs::ipc_socket_path(&self.data_dir)
            .context("resolve private Unix domain socket path")?;
        let app_cfg = self
            .snapshot
            .read()
            .as_ref()
            .map(|snap| snap.read().app_config.clone())
            .unwrap_or_else(|| {
                cm_core::dirs::load_or_init_app_config(&self.data_dir).unwrap_or_default()
            });

        let per_app_mode = per_app_mode_to_android_extra(app_cfg.per_app_mode);
        let per_app_csv = app_cfg.per_app_packages.join(",");

        let started_immediately = self.bridge.request_start_vpn(
            &compiled_config_path.to_string_lossy(),
            &socket_path.to_string_lossy(),
            ipc_secret,
            per_app_mode,
            &per_app_csv,
            app_cfg.ipv6,
            app_cfg.bypass_lan,
            app_cfg.allow_bypass,
            i32::from(app_cfg.mixed_port),
        )?;

        if !started_immediately {
            tracing::info!("awaiting Android VpnService user consent dialog");
        }
        Ok(())
    }

    fn stop_vpn(&self) -> Result<()> {
        self.bridge
            .request_stop_vpn()
            .map_err(|err| anyhow!("requestStopVpn failed: {err}"))
    }

    fn primary_abi(&self) -> Option<String> {
        self.bridge.primary_abi()
    }

    fn install_apk(&self, apk_path: &Path) -> Result<bool> {
        self.bridge
            .install_apk_file(&apk_path.to_string_lossy())
            .map_err(|err| anyhow!("installApkFile failed: {err}"))
    }

    fn auto_update_enabled(&self) -> bool {
        !cfg!(feature = "ci-walkthrough")
    }

    fn show_update_notification(&self, version: &str, size_text: &str) {
        if !cfg!(feature = "ci-walkthrough") {
            self.bridge.show_update_notification(version, size_text);
        }
    }

    fn cancel_update_notification(&self) {
        self.bridge.cancel_update_notification();
    }
}

pub struct AndroidPlatformActions {
    bridge: Arc<AndroidBridge>,
}

impl AndroidPlatformActions {
    pub fn new(bridge: Arc<AndroidBridge>) -> Self {
        Self { bridge }
    }
}

impl PlatformActions for AndroidPlatformActions {
    fn read_clipboard(&self) -> Option<String> {
        self.bridge.read_clipboard_text()
    }

    fn write_clipboard(&self, text: &str) -> bool {
        self.bridge.write_clipboard_text(text)
    }

    fn open_yaml_picker(&self) {
        self.bridge.open_yaml_file_picker();
    }

    fn load_installed_apps(&self) {
        self.bridge.load_installed_apps_async();
    }

    fn set_boot_auto_start(&self, enabled: bool) {
        self.bridge.set_boot_auto_start_enabled(enabled);
    }

    fn set_hide_from_recents(&self, enabled: bool) {
        self.bridge.set_hide_from_recents_enabled(enabled);
    }

    fn is_ignoring_battery_optimizations(&self) -> bool {
        self.bridge.is_ignoring_battery_optimizations()
    }

    fn request_ignore_battery_optimizations(&self) {
        self.bridge.request_ignore_battery_optimizations();
    }

    fn open_system_vpn_settings(&self) {
        self.bridge.open_system_vpn_settings();
    }

    fn private_dns_mode(&self) -> i32 {
        self.bridge.get_private_dns_mode()
    }

    fn private_dns_hostname(&self) -> String {
        self.bridge.get_private_dns_specifier()
    }

    fn open_system_network_settings(&self) {
        self.bridge.open_system_network_settings();
    }

    fn set_system_bars_dark(&self, is_dark: bool) {
        self.bridge.apply_theme_system_bars(is_dark);
    }

    fn move_to_back(&self) {
        self.bridge.move_app_to_back();
    }
}

fn read_jstring(env: &mut JNIEnv<'_>, value: &JString<'_>) -> String {
    if value.is_null() {
        return String::new();
    }
    match env.get_string(value) {
        Ok(s) => s.into(),
        Err(err) => {
            let _ = env.exception_clear();
            tracing::warn!(%err, "failed to read JNI string");
            String::new()
        }
    }
}

// ============================================================================
// Exact JNI NativeBridge exports matching `NativeBridge.kt` verbatim
// ============================================================================

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnVpnStateChanged<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    running: jboolean,
    status_message: JString<'local>,
    socket_path: JString<'local>,
    secret: JString<'local>,
    mode: JString<'local>,
    started_at_ms: jlong,
) {
    let status_message = read_jstring(&mut env, &status_message);
    let socket_path = read_jstring(&mut env, &socket_path);
    let secret = read_jstring(&mut env, &secret);
    let mode = read_jstring(&mut env, &mode);
    global_event_hub().send(PlatformEvent::VpnStateChanged {
        running: running != 0,
        status_message,
        socket_path,
        secret,
        mode,
        started_at_ms,
    });
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnDeepLink<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    url: JString<'local>,
) {
    let url = read_jstring(&mut env, &url);
    if !url.trim().is_empty() {
        global_event_hub().send(PlatformEvent::DeepLink { url });
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnYamlImported<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    name: JString<'local>,
    content: JString<'local>,
) {
    let name = read_jstring(&mut env, &name);
    let content = read_jstring(&mut env, &content);
    global_event_hub().send(PlatformEvent::YamlImported { name, content });
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnInstalledAppsLoaded<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    apps_json: JString<'local>,
) {
    let apps_json = read_jstring(&mut env, &apps_json);
    global_event_hub().send(PlatformEvent::InstalledAppsLoaded { apps_json });
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnClipboardText<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) {
    let text = read_jstring(&mut env, &text);
    global_event_hub().send(PlatformEvent::ClipboardText { text });
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnSystemThemeChanged<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    is_dark: jboolean,
) {
    global_event_hub().send(PlatformEvent::SystemThemeChanged {
        is_dark: is_dark != 0,
    });
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnLifecyclePause<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    paused: jboolean,
) {
    global_event_hub().send(PlatformEvent::LifecyclePause {
        paused: paused != 0,
    });
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnIgnoreUpdateVersion<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    version: JString<'local>,
) {
    let version = read_jstring(&mut env, &version);
    if !version.trim().is_empty() {
        global_event_hub().send(PlatformEvent::IgnoreUpdateVersion { version });
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeOnOpenUpdateSettings<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    global_event_hub().send(PlatformEvent::OpenUpdateSettings);
}

#[no_mangle]
pub extern "system" fn Java_io_github_nix18_clashmacaron_NativeBridge_nativeQueryGeometryJson<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let json = if !geometry_probe_enabled() {
        "{}".to_string()
    } else {
        let (tx, rx) = std_mpsc::sync_channel::<String>(1);
        let queued = slint::invoke_from_event_loop(move || {
            let report =
                with_active_ui(|ui| ui.export_geometry_json()).unwrap_or_else(|| "{}".to_string());
            let _ = tx.send(report);
        });
        match queued {
            Ok(()) => rx
                .recv_timeout(Duration::from_millis(1500))
                .unwrap_or_else(|_| "{}".to_string()),
            Err(_) => "{}".to_string(),
        }
    };

    match env.new_string(&json) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}
