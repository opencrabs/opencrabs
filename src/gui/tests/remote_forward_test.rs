//! Forward and Select on a paired crab's rows (#3412).
//!
//! A remote row's menu offered Copy, React and Reply only: the forward picker
//! listed this machine's sessions, so Forward was gated off and Select had no
//! transcript to count. Both now run on the crab the row lives on, between
//! that crab's own sessions, through the chat's own picker, bar and staging.
//! Cross-crab forward (#3413) widened the picker to every crab; its pins are
//! in `cross_crab_forward_test`.
//!
//! The window has no headless harness, so the wiring is read from source, the
//! way the other remote parity tests do it. What these pins hold is the reuse:
//! one picker, one bar, one staging path, fed from the crab on screen.

const MESSAGES: &str = include_str!("../dashboard_messages.rs");
const INSTANCES: &str = include_str!("../dashboard_instances.rs");
const PANEL: &str = include_str!("../remote_panel.rs");
const SPLIT: &str = include_str!("../dashboard_remote_split.rs");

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

/// Where `needle` sits in `hay`, or a panic that names what is missing.
fn at(hay: &str, needle: &str) -> usize {
    hay.find(needle)
        .unwrap_or_else(|| panic!("`{needle}` is not in: {hay}"))
}

// ── the menu ───────────────────────────────────────────────────────────────

/// A remote row offers Select like a chat row: the pane's own transcript is
/// what the mode counts. A local split leaf still does not.
#[test]
fn a_remote_row_offers_select() {
    let items = flat(fn_body(MESSAGES, "pub(crate) fn msg_menu_items("));
    assert!(
        items.contains("if!self.msg_menu_live&&(self.msg_menu_leaf.is_none()||remote_row){"),
        "Select is offered on the chat and on a paired crab's pane: {items}"
    );
    assert!(
        items.contains("this.msg_select_row(id,leaf,cx)"),
        "and the mode learns which surface it was started on: {items}"
    );
    let begin = flat(fn_body(MESSAGES, "pub(crate) fn msg_select_row("));
    assert!(
        begin.contains("self.msg_select_leaf=leaf.filter(")
            && begin.contains("self.remote_leaf(*session).is_some());"),
        "only a paired crab's pane is remembered; the chat stays `None`: {begin}"
    );
}

// ── the picker ─────────────────────────────────────────────────────────────

/// The picker lists the host's sessions for a remote row: the held crab's
/// group reads the list the switch fetched, through the builder its rail card
/// paints with, topic chips included. Every other crab is a group of its own
/// (#3413), so the held crab's rows no longer stand in for the whole list.
#[test]
fn the_picker_lists_the_hosts_sessions_for_a_remote_row() {
    let from = flat(fn_body(MESSAGES, "fn forward_groups_from("));
    assert!(
        from.contains("self.remote_group_state(&host)")
            && from.contains("self.remote_group_card_rows(&host,sessions,parents)"),
        "a paired crab's group is its rail card's rows: {from}"
    );
    assert!(
        from.contains("*id!=source"),
        "the row's own conversation is never offered: {from}"
    );
    let targets = flat(fn_body(MESSAGES, "pub(crate) fn forward_rail_targets("));
    assert!(
        targets.contains("chips.kids.iter()"),
        "a topic the rail hangs off its parent is still a destination: {targets}"
    );
    let state = flat(fn_body(INSTANCES, "pub(crate) fn remote_group_state("));
    assert!(
        state.contains("ifletSome(remote)=self.instance_remote.as_ref()&&remote.host_id==host_id"),
        "the held crab's group reads the list the switch fetched: {state}"
    );
}

/// Opening the picker on a remote row hands the caret to that crab's pane,
/// the way a local split leaf takes it.
#[test]
fn the_picker_opens_on_the_remote_pane() {
    let open = flat(fn_body(MESSAGES, "pub(crate) fn forward_open("));
    assert!(
        open.contains("ifself.remote_leaf(session).is_some(){self.focus_remote_leaf(session,cx);}"),
        "a remote leaf is focused through the remote split, not `pane_focus`: {open}"
    );
}

// ── the forward ────────────────────────────────────────────────────────────

/// A forward from a remote row opens the destination on the host and stages
/// the quote in the field that sends there, through the chat's own staging.
/// Nothing is written to this machine's database, nor to the host's until the
/// user sends it, which is what a local forward does too (#2924).
#[test]
fn a_remote_forward_stages_in_the_hosts_session() {
    let into = flat(fn_body(MESSAGES, "pub(crate) fn forward_into("));
    // The destination's crab decides the half (#3413), not the source's.
    let remote = at(&into, "ifhost.is_some(){");
    let local = at(&into, "open_picked_in_focused_pane(target,true,cx)");
    assert!(
        remote < local,
        "a paired crab's destination turns off before the local open: {into}"
    );
    assert!(
        into.contains("self.forward_into_remote(target,rows,cx);return;"),
        "and the remote half answers it: {into}"
    );

    let half = flat(fn_body(MESSAGES, "fn forward_into_remote("));
    let open = at(&half, "self.open_remote_session_by_id(target,cx)");
    let stage = at(&half, "self.reply_rows(rows,Some(target),cx)");
    assert!(
        open < stage,
        "the destination is open on the host before its field gets the quote: {half}"
    );
    assert!(
        half.contains("ifself.remote_leaf(target).is_none(){return;}"),
        "a refused open keeps the picks instead of quoting into another field: {half}"
    );
    for forbidden in [
        "cx.spawn",
        "MessageRepository",
        ".forward(",
        "reload_transcript",
        "open_picked_in_focused_pane",
    ] {
        assert!(
            !half.contains(forbidden),
            "a remote forward stages a draft, it does not run `{forbidden}`: {half}"
        );
    }

    // The quote lands on the remote field because `composer_for` already
    // routes a paired crab's session there (#3367).
    let composer = flat(fn_body(MESSAGES, "fn composer_for("));
    assert!(composer.contains("self.remote_field_of(Some(session))"));
}

// ── select mode ────────────────────────────────────────────────────────────

/// Select mode counts the rows of the surface it was started on: a paired
/// crab's pane reads the host's rows, the chat its own.
#[test]
fn select_counts_the_rows_of_the_pane_it_started_on() {
    let state = flat(fn_body(MESSAGES, "pub(crate) fn msg_select_state("));
    assert!(
        state.contains(".and_then(|session|self.remote_leaf(session))")
            && state.contains(".map_or(&self.chat_state.transcript,|t|&t.state)"),
        "the remote pane's state, or the chat's: {state}"
    );
    let picked = flat(fn_body(MESSAGES, "pub(crate) fn msg_picked_rows("));
    assert!(
        picked.contains("letstate=self.msg_select_state();"),
        "the picks resolve against that state: {picked}"
    );
    let toggle = flat(fn_body(MESSAGES, "pub(crate) fn msg_toggle("));
    assert!(
        toggle.contains("self.msg_select_state().message_ids()"),
        "a shift-click extends over that state's order: {toggle}"
    );
    // The bar's Forward and Reply act on the picks' own surface.
    let forward = flat(fn_body(MESSAGES, "pub(crate) fn msg_forward_begin("));
    assert!(
        forward.contains("letleaf=self.msg_select_leaf;self.forward_open(rows,leaf,cx);"),
        "{forward}"
    );
    let reply = flat(fn_body(MESSAGES, "pub(crate) fn msg_reply_begin("));
    assert!(
        reply.contains("letleaf=self.msg_select_leaf;")
            && reply.contains("self.reply_rows(rows,leaf,cx);"),
        "{reply}"
    );
}

/// The remote pane draws the chat's own picker and bar where its field
/// stands, and the chat's pick boxes and toggle on its rows.
#[test]
fn the_remote_pane_draws_the_chats_picker_and_bar() {
    let leaf = flat(fn_body(INSTANCES, "pub(crate) fn remote_leaf_element("));
    let picker = at(&leaf, "Some(self.forward_picker(cx))");
    let bar = at(&leaf, "Some(self.select_bar(cx))");
    assert!(picker < bar, "the picker outranks the bar: {leaf}");
    assert!(
        leaf.contains("self.forward_leaf==Some(sid)")
            && leaf.contains("self.msg_select_leaf==Some(sid)"),
        "each draws on the pane it was opened from: {leaf}"
    );
    assert!(
        leaf.contains("this.msg_toggle(id,ev.modifiers().shift,cx);"),
        "a click toggles a row through the chat's own toggle: {leaf}"
    );
    assert!(
        leaf.contains("selection,click,}"),
        "the pane hands the picks and the toggles to the panel: {leaf}"
    );
    assert!(
        leaf.contains("topics,standin,);"),
        "and the stand-in: {leaf}"
    );

    let install = flat(fn_body(
        PANEL,
        "fn install(self, hooks: &mut transcript::ViewHooks)",
    ));
    for hook in [
        "hooks.selection=self.selection;",
        "hooks.message_click=self.click;",
    ] {
        assert!(install.contains(hook), "{hook} is installed: {install}");
    }
    let view = flat(fn_body(PANEL, "pub(crate) fn view("));
    assert!(
        view.contains("standin:Option<AnyElement>")
            && view.contains("letcomposer:AnyElement=matchstandin{Some(view)=>"),
        "the stand-in takes the composer card's place: {view}"
    );
}

/// A pick or a picker belongs to the rows on screen: leaving the crab, moving
/// the live pane to another session, or closing the pane ends them, the way a
/// chat switch does (#2613).
#[test]
fn leaving_the_rows_ends_a_remote_select_and_picker() {
    let switch = flat(fn_body(INSTANCES, "pub(crate) fn crab_switch("));
    assert!(
        switch.contains("ifself.msg_select_leaf.take().is_some(){self.msg_select.cancel();}"),
        "{switch}"
    );
    assert!(
        switch.contains(".is_some_and(|source|self.remote_leaf(source).is_some())"),
        "a picker holding the old crab's rows closes: {switch}"
    );
    let open = flat(fn_body(INSTANCES, "pub(crate) fn open_remote_session("));
    assert!(
        open.contains("ifleaving.is_some()&&self.msg_select_leaf==leaving{"),
        "{open}"
    );
    assert!(
        open.contains("ifleaving.is_some()&&self.forward_leaf==leaving{"),
        "{open}"
    );
    let close = flat(fn_body(SPLIT, "pub(crate) fn close_remote_leaf("));
    assert!(
        close.contains("ifself.msg_select_leaf==Some(session){")
            && close.contains("ifself.forward_leaf==Some(session){"),
        "a closed pane takes its picks and its picker with it: {close}"
    );
}
