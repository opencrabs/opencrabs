use crate::window_platform::{
    DecorationChoice, decoration_choice, resize_edge, wayland_client_resize_enabled,
};
use gpui::{ResizeEdge, Tiling, point, px, size};

#[test]
fn x11_gets_native_chrome_and_wayland_keeps_client_controls() {
    assert_eq!(
        decoration_choice(None, Some(":0")),
        DecorationChoice::Server
    );
    assert_eq!(
        decoration_choice(Some("wayland-0"), None),
        DecorationChoice::Client
    );
    assert_eq!(
        decoration_choice(Some("wayland-0"), Some(":0")),
        DecorationChoice::Client
    );
    assert_eq!(decoration_choice(None, None), DecorationChoice::Client);
    assert_eq!(
        decoration_choice(Some(" "), Some(":0")),
        DecorationChoice::Server
    );
}

#[test]
fn the_window_options_use_the_session_choice() {
    let app = include_str!("../app.rs");
    let linux = app
        .split("#[cfg(target_os = \"linux\")]")
        .find_map(|part| {
            part.split("#[cfg(not(target_os = \"linux\"))]")
                .next()
                .filter(|part| {
                    part.contains("window_decorations: Some(window_platform::current())")
                })
        })
        .expect("Linux decoration choice");
    assert!(linux.contains("window_decorations:"));
    assert!(
        app.contains(
            "#[cfg(not(target_os = \"linux\"))]\n                window_decorations: None,"
        )
    );
}

#[test]
fn resize_hit_test_identifies_each_edge_and_corner() {
    let size = size(px(100.0), px(80.0));
    let grip = px(8.0);
    let tiling = Tiling::default();
    let edge = |x, y| resize_edge(point(px(x), px(y)), size, grip, tiling, false);

    assert_eq!(edge(0.0, 40.0), Some(ResizeEdge::Left));
    assert_eq!(edge(99.0, 40.0), Some(ResizeEdge::Right));
    assert_eq!(edge(50.0, 0.0), Some(ResizeEdge::Top));
    assert_eq!(edge(50.0, 79.0), Some(ResizeEdge::Bottom));
    assert_eq!(edge(0.0, 0.0), Some(ResizeEdge::TopLeft));
    assert_eq!(edge(99.0, 0.0), Some(ResizeEdge::TopRight));
    assert_eq!(edge(99.0, 79.0), Some(ResizeEdge::BottomRight));
    assert_eq!(edge(0.0, 79.0), Some(ResizeEdge::BottomLeft));
}

#[test]
fn resize_hit_test_excludes_inside_and_includes_grip_boundaries() {
    let size = size(px(100.0), px(80.0));
    let grip = px(8.0);
    let tiling = Tiling::default();
    let edge = |x, y| resize_edge(point(px(x), px(y)), size, grip, tiling, false);

    assert_eq!(edge(8.0, 40.0), None);
    assert_eq!(edge(50.0, 8.0), None);
    assert_eq!(edge(92.0, 40.0), Some(ResizeEdge::Right));
    assert_eq!(edge(50.0, 72.0), Some(ResizeEdge::Bottom));
    assert_eq!(edge(50.0, 40.0), None);
}

#[test]
fn resize_hit_test_suppresses_tiled_and_maximized_windows() {
    let size = size(px(100.0), px(80.0));
    let point = point(px(0.0), px(40.0));
    assert_eq!(
        resize_edge(point, size, px(8.0), Tiling::default(), true),
        None
    );
    assert_eq!(
        resize_edge(
            point,
            size,
            px(8.0),
            Tiling {
                left: true,
                ..Tiling::default()
            },
            false
        ),
        None
    );
}

#[test]
fn resize_interaction_is_enabled_only_for_wayland_client_decorations() {
    assert!(wayland_client_resize_enabled(Some("wayland-0"), None));
    assert!(!wayland_client_resize_enabled(None, Some(":0")));
    assert!(!wayland_client_resize_enabled(Some(" "), Some(":0")));
    assert!(!wayland_client_resize_enabled(None, None));
}
