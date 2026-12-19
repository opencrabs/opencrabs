//! Native X11 maximize-state decisions (#3296).

use crate::x11_window_state::{rgba_to_argb_icon, state_is_maximized, x11_session};

const VERTICAL: u32 = 11;
const HORIZONTAL: u32 = 12;
const HIDDEN: u32 = 13;

#[test]
fn rgba_icon_pixels_are_packed_for_net_wm_icon() {
    let icon = rgba_to_argb_icon(2, 1, &[0x11, 0x22, 0x33, 0x44, 0xaa, 0xbb, 0xcc, 0xdd]);

    assert_eq!(icon, [2, 1, 0x4411_2233, 0xddaa_bbcc]);
}

#[test]
fn vertical_only_maximization_is_a_real_maximized_state() {
    assert!(state_is_maximized(
        &[VERTICAL],
        VERTICAL,
        HORIZONTAL,
        HIDDEN
    ));
    assert!(state_is_maximized(
        &[HORIZONTAL],
        VERTICAL,
        HORIZONTAL,
        HIDDEN
    ));
    assert!(state_is_maximized(
        &[VERTICAL, HORIZONTAL],
        VERTICAL,
        HORIZONTAL,
        HIDDEN
    ));
}

#[test]
fn ordinary_and_minimized_windows_are_not_saved_as_maximized() {
    assert!(!state_is_maximized(&[], VERTICAL, HORIZONTAL, HIDDEN));
    assert!(!state_is_maximized(
        &[VERTICAL, HIDDEN],
        VERTICAL,
        HORIZONTAL,
        HIDDEN
    ));
}

#[test]
fn only_an_x11_backend_uses_the_native_probe() {
    assert!(x11_session(None, Some(":0")));
    assert!(!x11_session(Some("wayland-0"), Some(":0")));
    assert!(!x11_session(Some("wayland-0"), None));
    assert!(!x11_session(None, None));
    assert!(!x11_session(None, Some("  ")));
}

#[test]
fn the_observer_combines_gpui_with_the_native_state() {
    let source = include_str!("../dashboard_panes.rs");
    assert!(
        source
            .contains("let maximized = crate::x11_window_state::maximized(window.is_maximized());")
    );
    assert!(source.contains("crate::window_geometry::observed_frame("));

    let native = include_str!("../x11_window_state.rs");
    assert!(native.contains("RefCell<Option<platform::Probe>>"));
    assert!(native.contains("self.last_state.unwrap_or(gpui)"));
    assert!(native.contains("const PROPERTY_POLL: Duration"));
}
