//! The stop button on a paired crab's bar speaks the bar's language (#3440).
//!
//! The remote panel's stop read "parar" while every other label on the same
//! bar ("send", "the other crab is working…") is English. The panel is a gpui
//! view this crate does not drive in a test, so the label is read from source,
//! the convention the other remote surface tests follow.

/// The read-only panel that draws a paired crab's conversation.
const PANEL: &str = include_str!("../gui/remote_panel.rs");

/// The `remote-stop` element, from its id to the end of the panel.
fn stop_button() -> &'static str {
    let at = PANEL
        .find("\"remote-stop\"")
        .expect("the remote panel draws a stop button");
    PANEL.get(at..).unwrap_or_default()
}

#[test]
fn the_remote_stop_button_is_labelled_stop() {
    let button = stop_button();
    let label = button
        .find("SharedString::from(\"")
        .and_then(|i| button.get(i..))
        .and_then(|s| s.split('"').nth(1))
        .expect("the stop button carries a literal label");
    assert_eq!(label, "stop");
}

#[test]
fn no_portuguese_label_is_left_on_the_remote_panel() {
    assert!(
        !PANEL.contains("\"parar\""),
        "the remote panel still carries the Portuguese label"
    );
}
