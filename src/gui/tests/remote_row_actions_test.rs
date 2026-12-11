//! A paired crab's conversation answers the reader the way the local chat
//! does (#3367): the follow-up options under the newest answer, and the row
//! menu, the reactions and the pencil on every stored row.
//!
//! The window has no headless harness, so the wiring is read from source, the
//! way the other window tests do it. What these pins hold is the reuse: every
//! piece a remote row gets is the builder the local chat already runs, fed
//! from the crab on screen, never a second copy drawn for the remote panel.

const INSTANCES: &str = include_str!("../dashboard_instances.rs");
const RENDER: &str = include_str!("../dashboard_render.rs");
const SESSIONS: &str = include_str!("../dashboard_sessions.rs");
const APP: &str = include_str!("../app.rs");

/// The body of the item that starts at `signature`, up to the nearest item
/// after it.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is not in the source"));
    let rest = &source[start..];
    let end = [
        "\n    fn ",
        "\n    pub(crate) fn ",
        "\n    pub fn ",
        "\nfn ",
    ]
    .iter()
    .filter_map(|marker| rest.get(1..)?.find(marker))
    .min()
    .map(|i| i + 1)
    .unwrap_or(rest.len());
    &rest[..end]
}

/// The source with its whitespace collapsed, so a pin survives rustfmt
/// writing a call across lines.
fn flat(source: &str) -> String {
    source.split_whitespace().collect()
}

// ── follow-up options ──────────────────────────────────────────────────────

/// The host's `suggest_options` reaches the window on the event stream as a
/// `Turn` step, and lands in the same per-session store the local turn's
/// offer lands in. Folding it into the live card instead dropped it: the
/// card has no row for an offer.
#[test]
fn a_remote_offer_is_kept_in_the_store_the_local_one_uses() {
    let pump = flat(fn_body(INSTANCES, "pub(crate) fn pump_remote_events("));
    assert!(
        pump.contains("ProgressEvent::SuggestedOptions(items)"),
        "the stream's offer has its own arm: {pump}"
    );
    assert!(
        pump.contains("agent_bridge::set_options(session,items)"),
        "and it is stored under the remote session, where the strip reads it"
    );
}

/// One builder draws the offer for the chat and for a paired crab, so the two
/// strips cannot drift.
#[test]
fn the_offer_strip_is_one_builder_for_both_crabs() {
    let builder = flat(fn_body(RENDER, "pub(crate) fn offers_row("));
    assert!(
        builder.contains("agent_bridge::options_snapshot(session)")
            && builder.contains("self.option_rows(session,offers,cx)")
            && builder.contains("options_strip(&buttons,focus)"),
        "the strip is the chat's own: {builder}"
    );
    let chat = flat(fn_body(RENDER, "fn chat_trailing("));
    assert!(
        chat.contains("self.offers_row(sid,cx)"),
        "the chat draws its offer through it"
    );
    let remote = flat(fn_body(INSTANCES, "pub(crate) fn remote_leaf_element("));
    assert!(
        remote.contains("self.offers_row(sid,cx)"),
        "and so does the remote pane, under its last turn: {remote}"
    );
}

/// A pick sends into the conversation the offer belongs to: on a paired crab
/// that is the host, through the remote composer's own send, never this
/// machine's agent.
#[test]
fn a_remote_pick_goes_to_the_crab_that_offered_it() {
    let rows = flat(fn_body(SESSIONS, "pub(crate) fn option_rows("));
    assert!(
        rows.contains("this.send_offer(session,label.clone(),cx)"),
        "a click sends through the one router: {rows}"
    );
    let keys = flat(fn_body(SESSIONS, "pub(crate) fn options_key("));
    assert!(
        keys.contains("self.send_offer(session,label,cx)"),
        "and so does Enter on the ring"
    );
    let route = flat(fn_body(SESSIONS, "pub(crate) fn send_offer("));
    assert!(
        route.contains("self.remote_leaf(session).is_some()")
            && route.contains("self.send_remote_text(label")
            && route.contains("self.send_turn_to(session,label,None,cx)"),
        "a remote session's pick goes to the host, a local one to the agent: {route}"
    );
}

/// A send ends the offer on a paired crab too (#2708): the buttons belonged
/// to the turn that made them.
#[test]
fn a_remote_send_ends_the_offer() {
    let send = flat(fn_body(INSTANCES, "pub(crate) fn send_remote_text("));
    assert!(
        send.contains("agent_bridge::options_take(session)"),
        "the stale offer leaves with the send: {send}"
    );
}

/// Up from the remote field reaches the offer above it, the chat's own key
/// (#3101).
#[test]
fn up_from_the_remote_field_reaches_the_offer() {
    let app = flat(APP);
    assert!(
        app.contains("editor::EditorEvent::Above=>{ifletSome(session)=this.remote_transcript.as_ref().map(|t|t.session_id){this.focus_options(session,cx);}}"),
        "the remote field hands Up to the offer like the chat's does"
    );
    // The field only asks when it knows its conversation has an offer
    // waiting, so it has to be told which conversation it types into.
    let leaf = flat(fn_body(INSTANCES, "pub(crate) fn remote_leaf_element("));
    assert!(
        leaf.contains("editor.update(cx,|field,_|field.set_session(session));"),
        "the remote field names the session on screen: {leaf}"
    );
}
