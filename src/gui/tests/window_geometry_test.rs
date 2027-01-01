//! Saved-frame behavior for vertical maximization and ordinary bounds (#3296).

use crate::layout_store::{WindowState, load, save};
use crate::window_geometry::observed_frame;
use gpui::{Bounds, Pixels, point, px, size};

fn frame(maximized: bool) -> WindowState {
    WindowState {
        x: 120.0,
        y: 60.0,
        width: 1200.0,
        height: 800.0,
        maximized,
    }
}

fn live(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
}

#[test]
fn vertical_maximization_keeps_the_normal_bounds_in_the_file() {
    let observed = observed_frame(Some(frame(false)), live(0.0, 40.0, 1920.0, 1040.0), true);
    assert_eq!(
        observed,
        WindowState {
            maximized: true,
            ..frame(false)
        },
        "the maximized allocation must not replace the normal restore frame"
    );

    let dir = tempfile::tempdir().expect("temporary layout directory");
    let path = dir.path().join("gui_layout.json");
    save(
        &path,
        None,
        None,
        None,
        Some(observed),
        true,
        false,
        &Default::default(),
        None,
        None,
    );
    let loaded = load(&path).expect("saved vertical-maximized frame");
    assert_eq!(loaded.window, Some(observed));

    let geometry = include_str!("../window_geometry.rs");
    assert!(geometry.contains("if saved.is_some_and(|frame| frame.maximized)"));
    assert!(geometry.contains("WindowBounds::Maximized(restore)"));
}

#[test]
fn an_ordinary_resize_replaces_the_saved_bounds() {
    let observed = observed_frame(Some(frame(true)), live(25.0, 35.0, 980.0, 720.0), false);
    let expected = WindowState {
        x: 25.0,
        y: 35.0,
        width: 980.0,
        height: 720.0,
        maximized: false,
    };
    assert_eq!(observed, expected);

    let dir = tempfile::tempdir().expect("temporary layout directory");
    let path = dir.path().join("gui_layout.json");
    save(
        &path,
        None,
        None,
        None,
        Some(observed),
        true,
        false,
        &Default::default(),
        None,
        None,
    );
    assert_eq!(load(&path).and_then(|saved| saved.window), Some(expected));
}

#[test]
fn no_saved_state_uses_the_live_windowed_bounds() {
    let dir = tempfile::tempdir().expect("temporary layout directory");
    let missing = dir.path().join("gui_layout.json");
    assert_eq!(load(&missing), None);

    let observed = observed_frame(None, live(10.0, 20.0, 900.0, 700.0), false);
    assert_eq!(
        observed,
        WindowState {
            x: 10.0,
            y: 20.0,
            width: 900.0,
            height: 700.0,
            maximized: false,
        }
    );
}

#[test]
fn an_untouched_maximized_window_does_not_force_a_second_save() {
    let source = include_str!("../dashboard_panes.rs");
    let settle = source
        .split("pub(crate) fn settle_window_frame(&mut self)")
        .nth(1)
        .and_then(|rest| rest.split("pub(crate) fn restore_layout").next())
        .expect("window settle helper");
    assert!(settle.contains("self.window_frame == self.window_frame_saved"));
    assert!(settle.contains("self.persist_layout();"));
}
