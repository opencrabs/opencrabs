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

/// #3444: the leaf's settle keeps the stopped exchange before it waits.
///
/// A plain Esc stop has no flush to park the card, so the settle takes the
/// snapshot itself: captured while the card still holds the exchange, keyed
/// as the wait's identity, and only then is the first read kicked off. The
/// card is not cleared here. It stays until a read sees the marker.
#[test]
fn the_pane_settle_keeps_the_stopped_exchange_before_its_read() {
    let settle = DASHBOARD_TURNS
        .split_once("    pub(crate) fn settle_stopped_pane(")
        .expect("the pane settle exists")
        .1
        .split_once("    /// Read a stopped leaf's rows again one tick from now")
        .expect("the next method follows")
        .0;
    assert!(
        settle.contains("!pane.live.stopped"),
        "only a stopped card waits for a marker: a hand-back writes none"
    );
    let snapshot = settle
        .find("transcript::stopped_snapshot(")
        .expect("the settle captures the stopped exchange");
    let arm = settle
        .find("pane.stop_settle = Some(")
        .expect("the settle arms the wait");
    let read = settle
        .find("self.reload_pane(session, cx)")
        .expect("the wait ends with a read, not with a cleared card");
    assert!(
        snapshot < arm && arm < read,
        "the snapshot is taken first, the wait is keyed on it, the read comes last"
    );
    assert!(
        settle.contains("pane.transcript.pending_stopped = Some(snapshot);"),
        "the exchange is parked on the leaf's own transcript (#3334)"
    );
    assert!(
        settle.contains("sent_at: pane.live.sent_at")
            && settle.contains("landed: pane.live.landed"),
        "the wait is keyed the way the live card is: the question and its second"
    );
    assert!(
        !settle.contains("pane.live.clear()")
            && !settle.contains("pane.live = transcript::LiveTurn::default()"),
        "the card stays until the marker row is in the ledger"
    );
}
