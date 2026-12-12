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
    let rest = source.get(start..).expect("find lands on a char boundary");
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
    rest.get(..end).expect("a marker starts on a char boundary")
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

// ── the row menu, reactions and quotes ─────────────────────────────────────

const PANEL: &str = include_str!("../remote_panel.rs");

/// `RowActions::install`, named by its receiver: the panel also has a free
/// `install` (#3381) that keeps the reader's folds across a re-read, and a bare
/// `fn install(` found that one first and read no hooks at all.
const ROW_INSTALL: &str = "fn install(self, hooks: &mut transcript::ViewHooks)";
const MESSAGES: &str = include_str!("../dashboard_messages.rs");
const TRANSCRIPT: &str = include_str!("../transcript.rs");

/// A right press on a paired crab's row opens the chat's own message menu,
/// with the pane's session as the row's surface, so its actions know where
/// the row lives.
#[test]
fn a_remote_row_opens_the_chats_message_menu() {
    let leaf = flat(fn_body(INSTANCES, "pub(crate) fn remote_leaf_element("));
    assert!(
        leaf.contains("this.msg_menu_open(row,Some(sid),ev.position,cx)"),
        "the press opens the one message menu: {leaf}"
    );
    assert!(
        leaf.contains("remote_panel::RowActions{"),
        "and the pane hands the panel its row actions"
    );
    let install = flat(fn_body(PANEL, ROW_INSTALL));
    for hook in [
        "hooks.message_press=self.press;",
        "hooks.menu_dismiss=self.menu_dismiss;",
        "hooks.reactions=self.reactions;",
        "hooks.reaction_click=self.reaction_click;",
    ] {
        assert!(install.contains(hook), "{hook} is installed: {install}");
    }
    let view = flat(fn_body(PANEL, "pub(crate) fn view("));
    assert!(
        view.contains("rows.install(&muthooks);"),
        "the transcript draws with them: {view}"
    );
}

/// The chips are minted by one builder for the chat and for a paired crab,
/// and the read that fills a remote pane carries the host's chips.
#[test]
fn the_chips_are_one_builder_fed_by_the_host() {
    let render = flat(RENDER);
    assert!(
        render.contains("Self::reaction_clicks(&self.chat_state.transcript.reactions,None,cx)"),
        "the chat mints its chips through the shared builder"
    );
    let leaf = flat(fn_body(INSTANCES, "pub(crate) fn remote_leaf_element("));
    assert!(
        leaf.contains("Self::reaction_clicks(&t.state.reactions,Some(sid),cx)"),
        "and so does the remote pane: {leaf}"
    );
    assert_eq!(
        flat(INSTANCES)
            .matches("remote_panel::state_for(session_id,read.messages,read.reactions)")
            .count(),
        2,
        "the open and the tail read both hand the host's chips to the state"
    );
}

/// A pick toggles the reaction on the crab the row lives on, through the one
/// switch both crabs answer, and lands on the pane that drew the row.
#[test]
fn a_reaction_is_written_where_the_row_lives() {
    let pick = flat(fn_body(MESSAGES, "pub(crate) fn msg_react_pick("));
    assert!(
        pick.contains("crab.toggle_reaction(id,&picked)"),
        "the toggle goes through the crab switch: {pick}"
    );
    assert!(
        pick.contains("self.remote_crab()") && pick.contains("CrabSource::local("),
        "a paired crab's row reacts on the host, a local one here"
    );
    assert!(
        pick.contains("this.remote_leaf_mut(session)"),
        "the chip lands on the remote pane that drew the row"
    );
    assert!(
        !TRANSCRIPT.contains("pub async fn toggle_reaction("),
        "the window keeps no second toggle beside the switch's"
    );
}

/// Reply on a paired crab's row quotes it into the field that sends to that
/// crab, and Forward is offered on it like on a local row (#3412): the picker
/// lists that crab's own sessions, so one test of "somewhere to go" holds for
/// both. It used to be gated off with `!remote_row`, because the picker only
/// knew this machine's sessions.
#[test]
fn a_remote_quote_lands_in_the_remote_field() {
    let composer = flat(fn_body(MESSAGES, "fn composer_for("));
    assert!(
        composer.contains("self.remote_field_of(Some(session))"),
        "the quote rides the remote composer: {composer}"
    );
    let reply = flat(fn_body(MESSAGES, "fn reply_rows("));
    assert!(
        reply.contains("self.focus_remote_leaf(session,cx)"),
        "and the pane the row is in takes the caret: {reply}"
    );
    let items = flat(fn_body(MESSAGES, "pub(crate) fn msg_menu_items("));
    assert!(
        items.contains("if!self.forward_destinations_from(row.session_id).is_empty(){"),
        "Forward is offered wherever the picker has somewhere to go: {items}"
    );
    assert!(
        !items.contains("!remote_row&&"),
        "and no remote gate stands in front of it: {items}"
    );
}

// ── the pencil ─────────────────────────────────────────────────────────────

/// A paired crab's own rows carry the chat's pencil, and the open rewrite is
/// drawn in its row by the transcript's own field, the way the chat draws it.
#[test]
fn a_remote_user_row_carries_the_pencil() {
    let install = flat(fn_body(PANEL, ROW_INSTALL));
    for hook in ["hooks.edit=self.edit;", "hooks.edit_row=self.edit_row;"] {
        assert!(install.contains(hook), "{hook} is installed: {install}");
    }
    let leaf = flat(fn_body(INSTANCES, "pub(crate) fn remote_leaf_element("));
    assert!(
        leaf.contains("this.remote_edit_begin(sid,id,cx)"),
        "the pencil opens the field in the row: {leaf}"
    );
    assert!(
        leaf.contains("Self::remote_inline_edit(open,sid,cx)"),
        "and the open field is drawn with its two clicks"
    );
    let begin = flat(fn_body(MESSAGES, "pub(crate) fn remote_edit_begin("));
    assert!(
        begin.contains("self.new_inline_editor(text,cx)"),
        "the field is the one the chat's pencil opens: {begin}"
    );
}

/// The rewrite runs the local edit's order on the crab (#2826): stop the turn
/// that is running, cut every row after the edited one on the host, then send
/// the new words as the next message. The cut is the switch's, the send is
/// the remote composer's own.
#[test]
fn a_remote_rewrite_stops_cuts_and_sends_on_the_crab() {
    let confirm = flat(fn_body(MESSAGES, "pub(crate) fn remote_edit_confirm("));
    let stop = confirm
        .find("stop_turn(&task)")
        .unwrap_or_else(|| panic!("the running turn is stopped first: {confirm}"));
    let cut = confirm
        .find("crab.truncate_after(session,id)")
        .unwrap_or_else(|| panic!("the host's rows are cut through the switch: {confirm}"));
    let send = confirm
        .find("this.send_remote_text(text")
        .unwrap_or_else(|| panic!("the rewrite goes out as the next message: {confirm}"));
    assert!(stop < cut && cut < send, "stop, cut, send: {confirm}");
    assert!(
        confirm.contains("this.reload_remote_tail(session,cx)"),
        "the rows the cut dropped leave the screen"
    );
}

const KEYS: &str = include_str!("../dashboard_keys.rs");

/// The field a rewrite opens on a paired crab's row keeps the keyboard until
/// it is sent or closed, the way the chat's does (#3414). The window's key
/// handler sees every key the field types, and its crab branch used to read
/// "the crab's composer is not focused" as "the frame before the composer
/// takes the keys" and ask the composer for the caret: the first key landed
/// in the row, every key after it in the composer under it. The row's field
/// has to be asked first, and a key it holds is left to it.
#[test]
fn a_remote_rewrite_keeps_the_keyboard_it_was_opened_with() {
    let on_key = flat(fn_body(KEYS, "pub(crate) fn on_key("));
    let branch = on_key
        .find("ifself.screen==Screen::Chat&&self.instance_remote_open(){")
        .unwrap_or_else(|| panic!("the crab's keys have their own branch: {on_key}"));
    let rest = on_key.get(branch..).expect("find lands on a char boundary");
    let reclaim = rest
        .find("editor.focus_pending=true;")
        .unwrap_or_else(|| panic!("the branch hands the composer the caret: {rest}"));
    let held = rest
        .find("ifself.remote_edit_focused(window,cx){return;}")
        .unwrap_or_else(|| panic!("a focused row field keeps its keys: {rest}"));
    assert!(
        held < reclaim,
        "the row's field is asked before the composer takes the caret: {rest}"
    );
    let focused = flat(fn_body(MESSAGES, "pub(crate) fn remote_edit_focused("));
    for needle in [
        "self.remote_transcript.iter()",
        "split.parked.values()",
        "t.edit.as_ref()",
        "open.editor.read(cx).focus_handle.is_focused(window)",
    ] {
        assert!(
            focused.contains(needle),
            "every pane's open rewrite is asked, live or parked ({needle}): {focused}"
        );
    }
}
