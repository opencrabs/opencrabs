//! A paired crab's composer queues while the far side works (#3365).
//!
//! The local chat takes a message typed during a turn into the session's
//! queue, shows it over the field and sends it when the turn ends. The remote
//! panel refused a second send while the first was in flight, and the field
//! had already emptied itself, so the words were lost. The remote path now
//! uses the local queue itself: `agent_bridge`'s store keyed by the session on
//! screen, `PendingMessage::join` for the flush, and one strip builder in the
//! composer chrome for every surface that draws it. The join is plain data and
//! is tested as such; the wiring is pinned as text, because the window has no
//! headless harness.

use crate::agent_bridge::PendingMessage;
use crate::composer_chrome::queued_then;

/// What waited goes out first, oldest first, then the words just typed,
/// joined the way the local flush joins a queue.
#[test]
fn a_remote_send_carries_what_waited_before_it() {
    let waiting = vec![
        PendingMessage::plain("first".to_string()),
        PendingMessage::plain("second".to_string()),
    ];
    assert_eq!(
        queued_then(waiting, "third".to_string()),
        "first\nsecond\nthird",
        "the queue rides out ahead of the new words, in the order typed"
    );
    assert_eq!(
        queued_then(Vec::new(), "only".to_string()),
        "only",
        "with nothing waiting the send is the words as typed"
    );
}

/// The body of one `impl Dashboard` method, read from the source.
fn method<'a>(source: &'a str, signature: &str) -> &'a str {
    let (_, rest) = source
        .split_once(signature)
        .unwrap_or_else(|| panic!("{signature} is gone"));
    rest.split("\n    }\n").next().expect("the method closes")
}

/// A send while the crab works joins the session's queue instead of being
/// dropped: the field has emptied itself by the time the send runs.
#[test]
fn a_send_while_the_crab_works_joins_the_queue() {
    let source = include_str!("../dashboard_instances.rs");
    let send = method(source, "pub(crate) fn send_remote_text(");
    assert!(
        !send.contains("is_some_and(|t| t.sending) {\n            return;"),
        "a second send while the first is in flight is dropped again"
    );
    assert!(
        send.contains("agent_bridge::queue_push("),
        "a send while the crab works does not join the session's queue"
    );
    assert!(
        send.contains("queued_then(agent_bridge::queue_take("),
        "an idle send does not carry what waited ahead of it"
    );
}

/// The queue flushes when the followed turn settles, the way the local queue
/// drains when its turn ends.
#[test]
fn the_remote_queue_flushes_when_the_turn_settles() {
    let source = include_str!("../dashboard_instances.rs");
    let drain = method(source, "pub(crate) fn drain_remote_pending(");
    assert!(
        drain.contains("agent_bridge::queue_take(") && drain.contains("PendingMessage::join("),
        "the remote flush is not the local queue's take and join"
    );
    let (_, settled) = source
        .split_once("Ok(snapshot) if snapshot.settled() => {")
        .expect("the follow loop reads a settled task");
    let (settled, _) = settled
        .split_once("return;")
        .expect("the settled arm ends the follow");
    assert!(
        settled.contains("this.drain_remote_pending(follow_session, cx);"),
        "a settled remote turn does not send what queued behind it"
    );
}

/// One strip builder for every composer that draws a queue: the chat, both
/// split pane paths and the remote panel. A surface calling the bare strip
/// would be a second copy of the fold click.
#[test]
fn every_queue_strip_comes_from_the_composer_chrome() {
    let chrome = include_str!("../composer_chrome.rs");
    assert!(
        chrome.contains("pub(crate) fn queue_card("),
        "the composer chrome owns no queue strip"
    );
    for (name, source) in [
        (
            "dashboard_render.rs",
            include_str!("../dashboard_render.rs"),
        ),
        ("dashboard_panes.rs", include_str!("../dashboard_panes.rs")),
        ("pane_view.rs", include_str!("../pane_view.rs")),
        (
            "dashboard_instances.rs",
            include_str!("../dashboard_instances.rs"),
        ),
    ] {
        assert!(
            !source.contains("queue_strip("),
            "{name} draws the queue strip by hand"
        );
        assert!(
            source.contains("queue_card("),
            "{name} does not draw the shared queue strip"
        );
    }
    let panel = include_str!("../remote_panel.rs");
    assert!(
        panel.contains(".children(queue"),
        "the remote panel does not draw the queue over its composer"
    );
}
