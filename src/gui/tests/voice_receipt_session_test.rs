// Every slice below goes through `get`: find offsets are boundary-safe by
// construction, and the byte-slice ratchet counts bare indexing as a site
// (scripts/check-byte-slice-ratchet.py).

//! The /voice dialog's save reports to the pane that opened it, not the
//! window's chat leaf (#3572). A quick-jump save from a split pane used to
//! post the "Voice active:" receipt into whichever conversation the primary
//! leaf held, so an idle chat gained a row the reader never asked for.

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
/// stops reaching the binding once the save grows, so the pins read the
/// method instead of a byte count.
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

/// The OpenOnboard door passes the dispatch session into open_onboard, the
/// way the Text arm below it already does (#2672). Dropping it is what let
/// the receipt fall back to the chat leaf.
#[test]
fn the_voice_door_passes_the_dispatch_session() {
    let src = include_str!("../dashboard_commands.rs");
    assert!(
        src.contains("self.open_onboard(name, arg, session, cx);"),
        "the OpenOnboard arm carries the session the dispatch resolved (#3572)"
    );
}

/// open_onboard stores that session on the wizard so the save seam can read
/// it back after the dialog closes.
#[test]
fn open_onboard_captures_the_origin_session() {
    let src = include_str!("../dashboard_models.rs");
    let open = method(src, "pub(crate) fn open_onboard(");
    assert!(
        open.contains("session: Option<Uuid>,"),
        "open_onboard takes the asking pane's session (#3572)"
    );
    assert!(
        open.contains("wizard.origin_session = session;"),
        "and parks it on the wizard for the save to read (#3572)"
    );
}

/// finish_onboard binds the receipt to the origin pane, falling back to the
/// chat leaf only when there is no origin (a first run). Binding the bare
/// chat leaf is the bug: that is the window's primary conversation, not the
/// pane that ran /voice.
#[test]
fn the_receipt_binds_the_origin_not_the_chat_leaf() {
    let src = include_str!("../dashboard_models.rs");
    let finish = method(src, "pub(crate) fn finish_onboard(");
    assert!(
        finish.contains("let origin = ob.origin_session;"),
        "the save reads the pane that opened the dialog (#3572)"
    );
    assert!(
        finish.contains("let receipt_session = origin.or_else(|| self.chat_state.session());"),
        "the receipt rides the origin, the chat leaf only a first-run fallback (#3572)"
    );
    assert!(
        finish.contains("receipt_session,"),
        "and the pending confirmation is bound to that session (#3572)"
    );
}

/// The saved event re-reads the bound pane when it is not the primary, so the
/// row shows in the conversation it was written to instead of staying invisible.
#[test]
fn the_saved_event_reloads_the_bound_pane() {
    let src = include_str!("../dashboard_turns.rs");
    let saved = window(
        src,
        "agent_bridge::TurnEvent::VoiceConfirmationSaved { id, session } => {",
        1000,
    );
    assert!(
        saved.contains("self.reload_transcript(session, cx);"),
        "the primary chat still reloads its transcript (#3572)"
    );
    assert!(
        saved.contains("} else if self.pane_states.contains_key(&session) {"),
        "a bound pane that is not the primary is re-read too (#3572)"
    );
    assert!(
        saved.contains("self.reload_pane(session, cx);"),
        "through the pane reload, so the receipt shows where it landed (#3572)"
    );
}

/// The live confirmation card draws only on the pane that owns the receipt,
/// so it does not flash on the window's chat leaf while a split pane saves.
#[test]
fn the_confirmation_card_is_guarded_by_its_session() {
    let src = include_str!("../dashboard_render.rs");
    let trailing = method(src, "fn chat_trailing(");
    assert!(
        trailing.contains(".is_none_or(|sid| self.chat_session == Some(sid))"),
        "the card stands down on a leaf that does not own the receipt (#3572)"
    );
}
