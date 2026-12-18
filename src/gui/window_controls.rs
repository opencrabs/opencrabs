//! The window controls the app draws itself when the platform draws none
//! (#2813, #2966).
//!
//! This half is the drawing: it needs a `Window` and the view's own `cx`, so it
//! lives in the GUI binary. The decision of which controls a window has to draw
//! lives in `opencrabs::ui_core::window_controls`, where the test suite can
//! execute it.
//!
//! The controls are an overlay and not a title row on purpose: the owner
//! removed the chat screen's title row in #2596 and does not want it back.

use std::rc::Rc;

use gpui::{
    App, ClickEvent, Decorations, Div, MouseButton, Stateful, Window, WindowControlArea, div,
    prelude::*, rgb,
};
#[cfg(target_os = "linux")]
use gpui::{CursorStyle, ResizeEdge, Tiling};
/// The window's own `match` names the controls, so the type is re-exported
/// rather than reached through the library path at every use.
pub use opencrabs::ui_core::window_controls::Control;
use opencrabs::ui_core::window_controls::{
    APP_RUNS_DRAG_HANDLE, HandlePress, controls, glyph, handle_press,
};

use crate::palette;

/// One control button, styled but without its click handler: only the view's
/// own `cx` can mint one, so the caller attaches it.
pub fn button(control: Control) -> Stateful<Div> {
    let shown = palette::current();
    let (label, area) = glyph(control);
    // Close is the one control that reads as destructive, so it takes the red
    // wash on hover instead of the panel's neutral one.
    let hover = match control {
        Control::Close => shown.red,
        Control::Minimize | Control::Maximize => shown.panel_hi,
    };
    div()
        .id(match control {
            Control::Minimize => "window-control-min",
            Control::Maximize => "window-control-max",
            Control::Close => "window-control-close",
        })
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(gpui::px(22.0))
        .h(gpui::px(22.0))
        .rounded_sm()
        .text_sm()
        .text_color(rgb(shown.text_muted))
        .cursor_pointer()
        .window_control_area(area)
        .hover(move |d| d.bg(rgb(hover)).text_color(rgb(shown.text)))
        .child(label)
}

/// Make `element` a handle the window is moved by (#3014).
///
/// The chat screen has no title row (#2596) and on Linux the compositor draws
/// no title bar either (#2813), so without a handle of the app's own the
/// window can only be moved with the compositor's modifier gesture. The area
/// is what Windows reads from its hit test; the listener is what moves the
/// window on Linux, where that hit test is never asked.
pub fn drag_handle<E: InteractiveElement>(element: E) -> E {
    element
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |ev, window, _cx| {
            match handle_press(ev.click_count, APP_RUNS_DRAG_HANDLE) {
                HandlePress::Move => window.start_window_move(),
                HandlePress::Zoom => window.zoom_window(),
                HandlePress::Platform => {}
            }
        })
}

/// Keep a control that sits inside a drag handle a control (#3014): its press
/// stops here, so pressing a button never starts a window move under it. The
/// element's own click still fires, because gpui arms a click before it runs
/// the element's mouse-down listeners.
pub fn inside_drag_handle<E: InteractiveElement>(element: E) -> E {
    element.on_mouse_down(MouseButton::Left, |_ev, _window, cx| cx.stop_propagation())
}

/// A control's click, type-erased, so a caller that draws a cluster the
/// platform runs itself can pass `None` without naming a closure type.
pub type Handler = Rc<dyn Fn(Control, &ClickEvent, &mut Window, &mut App)>;

/// The Wayland-only resize hit areas. Their CSS cursors track each edge.
#[cfg(target_os = "linux")]
pub fn resize_overlay(decorations: Decorations, window: &Window) -> Option<Div> {
    let Decorations::Client { tiling } = decorations else {
        return None;
    };
    if !crate::window_platform::wayland_client_resize_enabled(
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    ) || window.is_maximized()
        || window.is_fullscreen()
        || tiling.is_tiled()
    {
        return None;
    }

    Some(
        div()
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .left_0()
            .child(
                resize_grip()
                    .top_0()
                    .left_0()
                    .w(gpui::px(8.0))
                    .h(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeUpLeftDownRight),
            )
            // The cluster is rendered after this overlay, above the grip.
            .child(
                resize_grip()
                    .top_0()
                    .right_0()
                    .w(gpui::px(8.0))
                    .h(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeUpRightDownLeft),
            )
            .child(
                resize_grip()
                    .bottom_0()
                    .right_0()
                    .w(gpui::px(8.0))
                    .h(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeUpLeftDownRight),
            )
            .child(
                resize_grip()
                    .bottom_0()
                    .left_0()
                    .w(gpui::px(8.0))
                    .h(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeUpRightDownLeft),
            )
            .child(
                resize_grip()
                    .top_0()
                    .left(gpui::px(8.0))
                    .right(gpui::px(8.0))
                    .h(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeUpDown),
            )
            .child(
                resize_grip()
                    .bottom_0()
                    .left(gpui::px(8.0))
                    .right(gpui::px(8.0))
                    .h(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeUpDown),
            )
            .child(
                resize_grip()
                    .left_0()
                    .top(gpui::px(8.0))
                    .bottom(gpui::px(8.0))
                    .w(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeLeftRight),
            )
            .child(
                resize_grip()
                    .right_0()
                    .top(gpui::px(28.0))
                    .bottom(gpui::px(8.0))
                    .w(gpui::px(8.0))
                    .cursor(CursorStyle::ResizeLeftRight),
            ),
    )
}

#[cfg(target_os = "linux")]
fn resize_grip() -> Div {
    div().on_mouse_down(MouseButton::Left, |event, window, cx| {
        let tiling = match window.window_decorations() {
            Decorations::Server => Tiling::tiled(),
            Decorations::Client { tiling } => tiling,
        };
        if crate::window_platform::wayland_client_resize_enabled(
            std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
            std::env::var("DISPLAY").ok().as_deref(),
        ) && let Some(edge) = crate::window_platform::resize_edge(
            event.position,
            window.viewport_size(),
            gpui::px(8.0),
            tiling,
            window.is_maximized() || window.is_fullscreen(),
        ) {
            window.start_window_resize(edge);
        }
        cx.stop_propagation();
    })
}

/// The cluster for a window, or `None` when the platform draws its own.
///
/// Absolute, in the top-right corner, above the header's own padding: the
/// header is a row of the window and the controls belong to the frame, so they
/// do not take a slot in any screen's layout.
///
/// `on_control` is `None` only for a platform that runs the buttons from its
/// own non-client hit test. Windows does that when the app keeps the frame:
/// a control area answers `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`, and
/// `WM_NCLBUTTONUP` clicks the button (`gpui-0.2.2/src/platform/windows/events.rs:1033`).
/// A listener there would consume the mouse-up before that runs. That path is
/// only reachable for a window with a transparent title bar, and the GUI does
/// not create one, so in practice the caller always passes a handler (#3083).
pub fn cluster(decorations: Decorations, on_control: Option<Handler>) -> Option<Div> {
    let list = controls(decorations);
    if list.is_empty() {
        return None;
    }
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .absolute()
        .top_0()
        .right_0()
        .p(gpui::px(6.0));
    for control in list.iter().copied() {
        let mut element = button(control);
        if let Some(on_control) = on_control.clone() {
            element = element.on_click(move |ev, window, cx| on_control(control, ev, window, cx));
        }
        row = row.child(element);
    }
    Some(row)
}
