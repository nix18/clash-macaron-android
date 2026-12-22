slint::include_modules!();

mod bridge;
mod format;
mod geometry;

#[cfg(test)]
mod tests;

use anyhow::Context;
use bridge::{
    apply_appearance_and_config, evict_background_caches_impl, handle_back_pressed_impl,
    sync_window_from_snapshot, wire_callbacks, UiLocalState,
};
use parking_lot::Mutex;
use slint::{ComponentHandle, SharedString};
use std::sync::Arc;

/// Platform callbacks implemented by `cm-android` (Android JNI/SAF/Clipboard/PackageManager)
/// or mock test harnesses.
pub trait PlatformActions: Send + Sync + 'static {
    fn read_clipboard(&self) -> Option<String> {
        None
    }
    fn write_clipboard(&self, _text: &str) -> bool {
        false
    }
    fn open_yaml_picker(&self) {}
    fn load_installed_apps(&self) {}
    fn load_installed_apps_filtered(&self, _include_system: bool) {
        self.load_installed_apps();
    }
    fn set_boot_auto_start(&self, _enabled: bool) {}
    fn set_hide_from_recents(&self, _enabled: bool) {}
    fn is_ignoring_battery_optimizations(&self) -> bool {
        false
    }
    fn request_ignore_battery_optimizations(&self) {}
    fn open_system_vpn_settings(&self) {}
    /// Read-only Android system Private DNS mode: `0 = Off`, `1 = Automatic (opportunistic)`, `2 = Strict (hostname)`.
    fn private_dns_mode(&self) -> i32 {
        0
    }
    fn private_dns_hostname(&self) -> String {
        String::new()
    }
    fn open_system_network_settings(&self) {}
    fn set_system_bars_dark(&self, _is_dark: bool) {}
    fn move_to_back(&self) {}
}

/// Owns the Slint [`MainWindow`] and binds it to [`cm_core::CoreController`] and [`PlatformActions`].
pub struct MobileUiHandle {
    window: MainWindow,
    controller: Arc<cm_core::CoreController>,
    platform: Arc<dyn PlatformActions>,
    state: Arc<Mutex<UiLocalState>>,
}

impl MobileUiHandle {
    pub fn create(
        controller: Arc<cm_core::CoreController>,
        platform: Arc<dyn PlatformActions>,
        initial_system_dark: bool,
        initial_locale_tag: &str,
    ) -> anyhow::Result<Self> {
        let window = MainWindow::new().context("instantiate Clash Macaron Slint MainWindow")?;
        let initial_snap = controller.snapshot_clone();
        let apply_initial_locale = !controller.has_persisted_config();
        let initial_state = UiLocalState::new(
            &initial_snap,
            initial_system_dark,
            initial_locale_tag,
            apply_initial_locale,
        );
        let initial_locale_override = (apply_initial_locale
            && initial_state.effective_config.language != initial_snap.app_config.language)
            .then(|| initial_state.effective_config.clone());
        let state = Arc::new(Mutex::new(initial_state));
        if let Some(cfg) = initial_locale_override {
            state.lock().pending_config_target = Some((cfg.clone(), std::time::Instant::now()));
            controller.dispatch(cm_types::CoreCommand::UpdateAppConfig(cfg));
        }

        wire_callbacks(
            &window,
            Arc::clone(&controller),
            Arc::clone(&platform),
            Arc::clone(&state),
        );

        let handle = Self {
            window,
            controller,
            platform,
            state,
        };
        handle.sync_from_snapshot();
        Ok(handle)
    }

    pub fn sync_from_snapshot(&self) {
        sync_window_from_snapshot(
            &self.window,
            &self.controller,
            self.platform.as_ref(),
            &self.state,
        );
    }

    pub fn set_system_dark(&self, is_dark: bool) {
        let system_bars_dark = {
            let mut st = self.state.lock();
            st.system_dark = is_dark;
            apply_appearance_and_config(&self.window, &mut st)
        };
        if let Some(dark) = system_bars_dark {
            self.platform.set_system_bars_dark(dark);
        }
    }

    pub fn set_import_url_text(&self, url: &str) {
        self.window.set_import_url_text(SharedString::from(url));
    }

    /// Handles Android back navigation with a 200 ms duplicate-event debounce.
    /// Closes open overlays first, then returns to Tab 0 (Home), or calls `platform.move_to_back()`.
    pub fn handle_back_pressed(&self) -> bool {
        handle_back_pressed_impl(
            &self.window,
            &self.controller,
            self.platform.as_ref(),
            &self.state,
        )
    }

    pub fn open_settings_tab(&self) {
        self.window.set_active_tab(3);
        self.window.set_settings_sub_tab(2);
    }

    /// Evicts heavy Slint `VecModel`s when backgrounded or under memory trim pressure.
    /// Re-populated automatically on the next `sync_from_snapshot()` / `restore_after_resume()`.
    pub fn evict_background_caches(&self) {
        evict_background_caches_impl(&self.window, &self.state);
    }

    /// Re-populates any evicted UI models and refreshes battery-exemption and Private DNS state on resume.
    pub fn restore_after_resume(&self) {
        {
            let mut st = self.state.lock();
            st.force_battery_check = true;
            st.force_private_dns_check = true;
        }
        self.sync_from_snapshot();
    }

    /// Exports read-only live physical-pixel bounding rects and UI status as JSON.
    pub fn export_geometry_json(&self) -> String {
        geometry::export_window_geometry_json(&self.window)
    }

    pub fn window_weak(&self) -> slint::Weak<MainWindow> {
        self.window.as_weak()
    }

    pub fn run(self) -> anyhow::Result<()> {
        self.window.run().context("run Slint MainWindow event loop")
    }
}
