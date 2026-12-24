// Every slice below goes through `get`: find offsets are boundary-safe by
// construction, and the byte-slice ratchet counts bare indexing as a site
// (scripts/check-byte-slice-ratchet.py).

//! The send path resolves its target from the focused pane, not the chat leaf
//! (#3538). A skill fired from the seeker or a prompt command must land in the
//! session the user is looking at, not whichever one the transcript holds.

/// Extract a window of source text starting at an anchor.
fn window<'a>(src: &'a str, anchor: &str, len: usize) -> &'a str {
    let at = src
        .find(anchor)
        .unwrap_or_else(|| panic!("{anchor} exists"));
    src.get(at..)
        .and_then(|tail| tail.get(..len.min(tail.len())))
        .expect("find lands on a char boundary")
}

/// One whole method, from its signature to the next one. A fixed byte window
/// stopped reaching the busy queue and the turn spawn once the send path grew
/// past 4000 bytes, so the pins read the method instead of a byte count.
fn method<'a>(src: &'a str, anchor: &str) -> &'a str {
    let at = src
        .find(anchor)
        .unwrap_or_else(|| panic!("{anchor} exists"));
    let tail = src.get(at..).expect("find lands on a char boundary");
    let rest = tail.get(1..).expect("the signature is not empty");
    let end = ["\n    fn ", "\n    pub fn ", "\n    pub(crate) fn "]
        .iter()
        .filter_map(|boundary| rest.find(*boundary))
        .min()
        .map(|n| n + 1)
        .unwrap_or(tail.len());
    tail.get(..end)
        .expect("the method boundary lands on a char boundary")
}

/// `send_message_showing` resolves the session from `focused_pane()` and never
/// reads `chat_state.session()` for the turn target.
#[test]
fn send_resolves_session_from_focused_pane() {
    let src = include_str!("../dashboard_turns.rs");
    let send = method(src, "pub(crate) fn send_message_showing(");

    assert!(
        send.contains("let session = self.focused_pane();"),
        "the send path resolves its target from the focused pane (#3538)"
    );
    assert!(
        !send.contains("self.chat_state.session()"),
        "the send path must not read the chat leaf's session; it uses the \
         focused pane so a skill lands in the pane the user is looking at"
    );
}

/// The turn spawn uses the resolved session, not a fresh chat_state read.
#[test]
fn turn_spawn_uses_resolved_session() {
    let src = include_str!("../dashboard_turns.rs");
    let send = method(src, "pub(crate) fn send_message_showing(");

    assert!(
        send.contains("let Some(sid) = session else {"),
        "the turn spawn destructures the resolved session (#3538)"
    );
}

/// The busy-queue path also uses the resolved session.
#[test]
fn busy_queue_uses_resolved_session() {
    let src = include_str!("../dashboard_turns.rs");
    let send = method(src, "pub(crate) fn send_message_showing(");

    // The match on session for the busy queue must not re-read chat_state.
    let busy = window(send, "if self.turn.busy {", 1600);
    assert!(
        busy.contains("match session {"),
        "the busy queue routes to the resolved session (#3538)"
    );
}
