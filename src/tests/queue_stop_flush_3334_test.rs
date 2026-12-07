//! A stop-flush keeps the stopped exchange on screen (#3334).
//!
//! Esc with a queue stops the turn AND force-sends the queue as one joined
//! turn (#2631, #2695). The flush's `live.begin` used to wipe the stopped
//! card in the same event tail, and the stop rows raced the reload the
//! Cancelled arm had just spawned: when the read landed before the rows, the
//! exchange was on no surface at all until the flush turn finished or a
//! session switch rebuilt the transcript. The fix snapshots the card into the
//! transcript before the wipe and a reload guard retires the snapshot the
//! moment the rows hold the exchange. The field hint stopped claiming one Esc
//! stops; the first one sends, the second stops.

const DASHBOARD_SESSIONS: &str = include_str!("../gui/dashboard_sessions.rs");
const DASHBOARD_TURNS: &str = include_str!("../gui/dashboard_turns.rs");
const DASHBOARD_MESSAGES: &str = include_str!("../gui/dashboard_messages.rs");
const TRANSCRIPT: &str = include_str!("../gui/transcript.rs");

use crate::gui::composer_view::composer_hint_for;

/// The window's flush, cut where the next doc comment starts.
fn window_drain() -> &'static str {
    DASHBOARD_SESSIONS
        .split_once("    pub(crate) fn drain_pending(")
        .expect("the window flush exists")
        .1
        .split_once("    /// Create a conversation")
        .expect("the next method follows")
        .0
}

/// The leaf's flush, cut the same way.
fn pane_drain() -> &'static str {
    DASHBOARD_TURNS
        .split_once("    pub(crate) fn drain_pane_pending(")
        .expect("the pane flush exists")
        .1
        .split_once("    /// Re-read one pane's rows")
        .expect("the next method follows")
        .0
}

#[test]
fn the_window_flush_snapshots_the_stopped_card_before_the_wipe() {
    let drain = window_drain();
    let snapshot = drain
        .find("transcript::stopped_snapshot(")
        .expect("the flush captures the stopped exchange");
    let begin = drain
        .find("self.turn.live.begin(joined.display_text.clone())")
        .expect("the flush opens its own card");
    assert!(
        snapshot < begin,
        "the capture must precede the begin, or the exchange is gone before it is copied"
    );
    assert!(
        drain.contains("std::mem::take(&mut self.turn.live.notices)"),
        "the stop notice rides the snapshot instead of dying with the card (#3334)"
    );
    assert!(
        drain.contains("if self.turn.live.stopped {"),
        "only a stopped card is captured: a Done drain wipes a settled card whose rows have landed"
    );
    assert!(
        drain.contains("transcript::strip_pending_turn("),
        "the rows' partial copy steps aside the same frame, not at the settle read"
    );
}

#[test]
fn the_pane_flush_snapshots_the_stopped_card_before_the_wipe() {
    let drain = pane_drain();
    let snapshot = drain
        .find("transcript::stopped_snapshot(")
        .expect("the leaf captures the stopped exchange");
    let reset = drain
        .find("pane.live = transcript::LiveTurn::default()")
        .expect("the flush resets the leaf's card");
    assert!(
        snapshot < reset,
        "the capture reads the card the reset below destroys"
    );
    assert!(
        drain.contains("pane.transcript.pending_stopped = Some(snapshot);"),
        "the snapshot lands on the leaf's own transcript"
    );
    assert!(
        drain.contains("pane.live.stopped"),
        "only a stopped card is captured, the window's gate one leaf down"
    );
    let strip = drain
        .find("transcript::strip_pending_turn(")
        .expect("the rows' partial copy steps aside the same frame");
    assert!(
        reset < strip,
        "the strip runs inside the leaf update, after the reset that wipes the card"
    );
}

#[test]
fn every_reload_run_runs_the_stopgap_guard() {
    assert!(
        DASHBOARD_MESSAGES.contains("transcript::apply_pending_stopped("),
        "the window's reload apply owns the guard"
    );
    let pane_reload = DASHBOARD_TURNS
        .split_once("    pub(crate) fn reload_pane(")
        .expect("the pane reload exists")
        .1
        .split_once("    /// Send one turn to the session it belongs to")
        .expect("the next method follows")
        .0;
    assert!(
        pane_reload.contains("transcript::apply_pending_stopped("),
        "the leaf's reload apply owns the guard too"
    );
    assert!(
        TRANSCRIPT.contains("state.turns.iter().chain(pending_turn)"),
        "the frame draws the stopgap after every persisted turn"
    );
    assert!(
        TRANSCRIPT.contains("state.session == Some(p.session)"),
        "a stopgap parked for another conversation stays out of this one"
    );
}

#[test]
fn the_queued_hint_says_the_first_esc_sends_and_the_second_stops() {
    let queued = composer_hint_for(true, 2, false);
    assert!(
        queued.contains("esc sends") && queued.contains("x2 stops"),
        "a queued line names both presses: {queued}"
    );
    assert!(
        !queued.contains("esc stops"),
        "one Esc is not a stop while a queue waits, the #3334 lie: {queued}"
    );
    let busy = composer_hint_for(true, 0, false);
    assert!(
        busy.contains("esc stops"),
        "with nothing queued one Esc IS the stop: {busy}"
    );
}
