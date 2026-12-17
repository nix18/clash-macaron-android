use crate::{ElementRect, I18n, MainWindow, Theme};
use serde::Serialize;
use slint::ComponentHandle;
use std::collections::BTreeMap;

#[derive(Serialize)]
struct SafeInsetsPx {
    top: f32,
    bottom: f32,
    left: f32,
    right: f32,
}

#[derive(Serialize)]
struct ScaledElementRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    center_x: f32,
    center_y: f32,
    visible: bool,
}

#[derive(Serialize)]
struct GeometryReport {
    scale_factor: f32,
    window_width_px: f32,
    window_height_px: f32,
    safe_insets_px: SafeInsetsPx,
    active_tab: i32,
    is_dark: bool,
    language: String,
    vpn_running: bool,
    vpn_state: String,
    profile_count: i32,
    group_count: i32,
    rule_count: i32,
    notice_visible: bool,
    notice_text: String,
    elements: BTreeMap<&'static str, ScaledElementRect>,
}

fn scale_rect(rect: ElementRect, scale: f32) -> ScaledElementRect {
    let x = rect.x * scale;
    let y = rect.y * scale;
    let width = rect.width * scale;
    let height = rect.height * scale;
    ScaledElementRect {
        x,
        y,
        width,
        height,
        center_x: x + width * 0.5,
        center_y: y + height * 0.5,
        visible: rect.visible,
    }
}

/// Pure read-only live geometry probe exporting physical pixel bounding boxes of key controls.
pub fn export_window_geometry_json(window: &MainWindow) -> String {
    let raw_scale = window.window().scale_factor();
    let scale = if raw_scale.is_finite() && raw_scale > 0.0 {
        raw_scale
    } else {
        1.0
    };

    let mut elements = BTreeMap::new();
    elements.insert("tab_home", scale_rect(window.get_geo_tab_home(), scale));
    elements.insert(
        "tab_proxies",
        scale_rect(window.get_geo_tab_proxies(), scale),
    );
    elements.insert(
        "tab_profiles",
        scale_rect(window.get_geo_tab_profiles(), scale),
    );
    elements.insert(
        "tab_settings",
        scale_rect(window.get_geo_tab_settings(), scale),
    );
    elements.insert(
        "btn_connect",
        scale_rect(window.get_geo_btn_connect(), scale),
    );
    elements.insert(
        "btn_mode_rule",
        scale_rect(window.get_geo_btn_mode_rule(), scale),
    );
    elements.insert(
        "btn_mode_global",
        scale_rect(window.get_geo_btn_mode_global(), scale),
    );
    elements.insert(
        "btn_mode_direct",
        scale_rect(window.get_geo_btn_mode_direct(), scale),
    );
    elements.insert(
        "btn_theme_toggle",
        scale_rect(window.get_geo_btn_theme_toggle(), scale),
    );
    elements.insert(
        "btn_lang_cycle",
        scale_rect(window.get_geo_btn_lang_cycle(), scale),
    );
    elements.insert(
        "btn_dismiss_notice",
        scale_rect(window.get_geo_btn_dismiss_notice(), scale),
    );

    let report = GeometryReport {
        scale_factor: scale,
        window_width_px: window.get_logical_width() * scale,
        window_height_px: window.get_logical_height() * scale,
        safe_insets_px: SafeInsetsPx {
            top: window.get_safe_top() * scale,
            bottom: window.get_safe_bottom() * scale,
            left: window.get_safe_left() * scale,
            right: window.get_safe_right() * scale,
        },
        active_tab: window.get_active_tab(),
        is_dark: window.global::<Theme>().get_is_dark(),
        language: window.global::<I18n>().get_lang().to_string(),
        vpn_running: window.get_vpn_state() == 2,
        vpn_state: window.get_vpn_state_label().to_string(),
        profile_count: window.get_total_profile_count(),
        group_count: window.get_total_group_count(),
        rule_count: window.get_total_rule_count(),
        notice_visible: window.get_notice_visible(),
        notice_text: window.get_notice_text().to_string(),
        elements,
    };

    serde_json::to_string(&report).unwrap_or_else(|_| "{}".to_string())
}
