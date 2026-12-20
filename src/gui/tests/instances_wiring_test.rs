//! Tests for the instance strip's wiring (`crate::dashboard_instances`).
//!
//! The network paths are not exercised here: what is asserted is the shape of
//! the state the window holds, because that is what the paint reads. The
//! client and the store carry their own tests next to the code that parses.

use crate::dashboard_instances::{
    PairingForm, RemoteState, RemoteView, ShareMint, ShareTunnel, ShareView, apply_tunnel,
    follow_reads_tail, parse_pair_link, release_chat_leaf, remote_stream_repaint_due,
    swap_return_session,
};
use opencrabs::config::A2aConfig;
use opencrabs::remote::share::pair_link;
use opencrabs::ui_core::pane_tree::PaneTree;
use opencrabs::ui_core::split::Layout;
use opencrabs::ui_core::text_field::TextField;
use uuid::Uuid;

#[test]
fn a_busy_form_refuses_to_look_idle() {
    // `..Default::default()` on purpose: the form grows fields as the keyboard
    // work lands, and a literal here breaks the test build every time it does.
    let form = PairingForm {
        url: TextField::from_text("http://a:7878"),
        code: TextField::from_text("123456"),
        ..Default::default()
    }
    .busy();
    assert!(form.busy);
    assert_eq!(form.code.text(), "123456");
}

#[test]
fn a_failed_view_carries_the_error_text() {
    let view = RemoteView::failed("a:1".into(), "http://a:1".into(), "timed out".into());
    assert_eq!(view.host_id, "a:1");
    assert!(matches!(view.state, RemoteState::Failed(ref e) if e == "timed out"));
}

#[test]
fn a_loading_view_is_not_ready() {
    let view = RemoteView::loading("a:1".into());
    assert!(matches!(view.state, RemoteState::Loading));
}

#[test]
fn a_pair_link_survives_the_round_trip() {
    // The link is the wire format between two machines: it is built here and
    // read there, so the only thing worth asserting is that what goes in comes
    // back out. The address carries a scheme, a port and a host, all of which
    // need escaping, and the label is the owner's own words.
    use crate::dashboard_instances::parse_pair_link;
    use opencrabs::remote::share::percent_encode;
    let url = "http://192.168.1.114:18790";
    let code = "K7F2MQ9P";
    let label = "portátil do norte";
    let link = format!(
        "opencrabs://pair?url={}&code={}&label={}",
        percent_encode(url),
        percent_encode(code),
        percent_encode(label),
    );
    let (got_url, got_code, got_label) = parse_pair_link(&link).expect("the link parses");
    assert_eq!(got_url, url);
    assert_eq!(got_code, code);
    assert_eq!(got_label.as_deref(), Some(label));
}

#[test]
fn a_link_without_a_code_is_not_a_link() {
    // Half a link is worse than none: it would fill the form with an address
    // and leave the code empty, and the submit would fail with a message about
    // the code rather than about what was pasted.
    use crate::dashboard_instances::parse_pair_link;
    assert!(parse_pair_link("opencrabs://pair?url=http%3A%2F%2Fa").is_none());
    assert!(parse_pair_link("https://example.com").is_none());
    assert!(parse_pair_link("").is_none());
}

#[test]
fn the_card_prints_the_steps_the_other_crab_actually_has() {
    // The card's whole job is to tell the owner what to do on the far side. The
    // steps are pinned here because a menu label that changes on one side and
    // not on the other turns the card into a wrong instruction, which is worse
    // than an empty card: the owner follows it and fails.
    use crate::dashboard_instances::share_steps;
    let steps = share_steps();
    assert_eq!(
        steps.len(),
        3,
        "three steps, one per action on the far side"
    );
    // Step one names the menu row the other crab's mark really offers.
    assert!(
        steps[0].contains("pair a crab"),
        "step 1 must name the menu row: {}",
        steps[0]
    );
    assert!(
        steps[0].contains("right-click"),
        "step 1 must say how the menu opens: {}",
        steps[0]
    );
    // Step two is the paste, which is what makes the code usable without typing.
    assert!(
        steps[1].contains("paste the copied link"),
        "step 2 must be the paste: {}",
        steps[1]
    );
    // Step three ends on the button that submits the form.
    assert!(
        steps[2].contains("pair"),
        "step 3 must end on the submit: {}",
        steps[2]
    );
}

#[test]
fn the_card_says_what_it_cannot_do() {
    // Two expectations the card must kill before they are formed: that the QR
    // is scannable by the other desktop (it is not, there is no reader), and
    // that a crab on the same network shows up on its own (it does not, the
    // discovery pass does not exist yet). Both are one line here and an hour of
    // confusion in the owner's head.
    use crate::dashboard_instances::SHARE_FOOTNOTE;
    assert!(
        SHARE_FOOTNOTE.contains("pasted link"),
        "the footnote must point at the link as the desktop path"
    );
    assert!(
        SHARE_FOOTNOTE.contains("automatic discovery on the network does not exist yet"),
        "the footnote must say discovery does not exist yet"
    );
}

#[test]
fn a_working_config_gets_no_snippet() {
    // A card on a machine that is already reachable must not carry a config
    // block: showing one would suggest something is broken when nothing is, and
    // the owner would go edit a file that is already right.
    use crate::dashboard_instances::share_config_snippet;
    let a2a = A2aConfig {
        enabled: true,
        bind: "0.0.0.0".to_string(),
        port: 18790,
        allowed_origins: vec![],
        advertise_url: Some("https://crab.example".to_string()),
        api_key: Some("uma-chave-longa".to_string()),
    };
    assert_eq!(share_config_snippet(&a2a), None);
}

#[test]
fn a_loopback_crab_gets_the_block_that_opens_it() {
    // The common case on this machine: enabled, bound to loopback, no key. The
    // snippet has to carry all three fixes, because fixing one and not the
    // others leaves the card warning about the next one and the owner looping.
    //
    // Read over a machine with no tailnet: with one, the block binds to the
    // `100.x` address instead of every interface (#3251), so reading the host
    // this test runs on made the expected bind depend on the machine. The
    // tailnet case is pinned in share_address_test.
    use crate::dashboard_instances::share_config_snippet_on;
    use opencrabs::remote::share::HostAddrs;
    let a2a = A2aConfig {
        enabled: false,
        bind: "127.0.0.1".to_string(),
        port: 18790,
        allowed_origins: vec![],
        advertise_url: None,
        api_key: None,
    };
    let lan_only = HostAddrs {
        tailnet: None,
        lan: Some("192.168.1.10".to_string()),
    };
    let snippet =
        share_config_snippet_on(&a2a, &lan_only).expect("a loopback crab needs the block");
    assert!(
        snippet.starts_with("[a2a]"),
        "section header first: {snippet}"
    );
    assert!(
        snippet.contains("enabled = true"),
        "turn the gateway on: {snippet}"
    );
    assert!(
        snippet.contains("bind = \"0.0.0.0\""),
        "open the bind: {snippet}"
    );
    assert!(
        snippet.contains("advertise_url = \"http://"),
        "name the address: {snippet}"
    );
    assert!(
        snippet.contains(":18790"),
        "the port comes from the config: {snippet}"
    );
    assert!(
        snippet.contains("api_key ="),
        "no key means no auth: {snippet}"
    );
}

#[test]
fn the_snippet_leaves_what_is_already_right_alone() {
    // A machine that is open to the network but has no key needs one line, not
    // a rewritten block. Rewriting keys the owner already set is how a snippet
    // becomes a footgun: pasting it would silently reset their address.
    use crate::dashboard_instances::share_config_snippet;
    let a2a = A2aConfig {
        enabled: true,
        bind: "0.0.0.0".to_string(),
        port: 9000,
        allowed_origins: vec![],
        advertise_url: Some("https://crab.example".to_string()),
        api_key: None,
    };
    let snippet = share_config_snippet(&a2a).expect("no key is still a problem");
    assert!(!snippet.contains("enabled = true"), "already on: {snippet}");
    assert!(!snippet.contains("bind ="), "already open: {snippet}");
    assert!(
        !snippet.contains("advertise_url"),
        "already named: {snippet}"
    );
    assert!(
        snippet.contains("api_key ="),
        "the one missing key: {snippet}"
    );
}

/// GPUI only offers `overflow_y_scroll` on `StatefulInteractiveElement`, which
/// is `Stateful<Div>`: a scroll container without an id does not compile at
/// all. That cost a clippy cycle on 2026-11-21, and the same trap is already
/// documented in `topic_tabs.rs`. Scanning the source catches the class, not
/// just the one line, because the next card is where it comes back.
#[test]
fn every_scroll_container_in_the_wiring_carries_an_id() {
    // The dashboard's own cards.
    check_scroll_ids(
        "dashboard_instances.rs",
        include_str!("../dashboard_instances.rs"),
    );

    // The remote panel has no scroll container of its own any more: its body is
    // `transcript::view`, the window's own painter, and that painter owns the
    // scrolling column. What the panel must keep is the handle it hands over,
    // because a handle that stops travelling is the original bug coming back:
    // a 40-row session painted into a box nothing can move. Scanning for
    // `.overflow_y_scroll()` here would now only find nothing and fail, which
    // is what this guard did the moment the panel started delegating
    // (2026-11-21).
    let panel = include_str!("../remote_panel.rs");
    let view = fn_body(panel, "pub(crate) fn view(").expect("the panel has a view");
    assert!(
        view.contains("&ScrollHandle"),
        "the remote panel must take the transcript's scroll handle: {view}"
    );
    assert!(
        view.contains("transcript::view("),
        "the body must be the window's own transcript painter: {view}"
    );
    assert!(
        view.contains("scroll,"),
        "the handle must reach the painter, or the body cannot move: {view}"
    );

    // And the body both views share has to stay scrollable with the id the
    // method needs, since that is the container the remote panel relies on now.
    let body = include_str!("../transcript.rs");
    assert!(
        body.contains(".overflow_y_scroll()"),
        "the shared transcript body must scroll"
    );
    assert!(
        body.contains(".id(\"transcript\")"),
        "and carry the id `overflow_y_scroll` needs to resolve"
    );
}

fn check_scroll_ids(name: &str, source: &str) {
    let lines: Vec<&str> = source.lines().collect();
    let mut checked = 0;
    for (i, line) in lines.iter().enumerate() {
        if !line.contains(".overflow_y_scroll()") && !line.contains(".overflow_scroll()") {
            continue;
        }
        // The id sits above in the same builder chain. Look back far enough to
        // cover a comment block between the two, which is how this one is
        // written: the reason is documented right where it is needed.
        let window = &lines[i.saturating_sub(12)..i];
        assert!(
            window.iter().any(|l| l.contains(".id(")),
            "{name}: scroll container at line {} carries no id, so the method \
             cannot resolve: {}",
            i + 1,
            line.trim()
        );
        checked += 1;
    }
    assert!(
        checked > 0,
        "{name}: the scan found no scroll container to check"
    );
}

/// A card as it comes out on a machine whose gateway only listens on loopback:
/// a code, a link, and the two blocks that explain why the address is useless
/// from anywhere else.
fn card_on_loopback() -> ShareView {
    let code = "K7QP2M4X".to_string();
    ShareView {
        url: "http://127.0.0.1:18790".into(),
        link: pair_link("http://127.0.0.1:18790", &code, "este pc"),
        code,
        qr: Vec::new(),
        width: 0,
        warning: Some("this machine only accepts local connections".into()),
        snippet: Some("[a2a]\nbind = \"0.0.0.0\"".into()),
        tunnel: ShareTunnel::Idle,
        tunnel_blocked: None,
        ttl_secs: 300,
        mint: ShareMint::Full,
    }
}

#[test]
fn a_tunnel_repoints_the_card_at_the_public_url() {
    let mut card = card_on_loopback();
    apply_tunnel(&mut card, "https://x.trycloudflare.com".into(), "este pc");

    assert_eq!(card.url, "https://x.trycloudflare.com");
    assert!(matches!(card.tunnel, ShareTunnel::Up(ref u) if u == "https://x.trycloudflare.com"));
    // The warning and the TOML block described an address that is no longer
    // the one being handed out. Leaving them up would be two lies on one card.
    assert!(card.warning.is_none());
    assert!(card.snippet.is_none());
    assert!(card.width > 0, "the QR is rebuilt around the new link");

    let parsed = parse_pair_link(&card.link).expect("the rebuilt link parses");
    assert_eq!(parsed.0, "https://x.trycloudflare.com");
    assert_eq!(parsed.1, "K7QP2M4X");
    assert_eq!(parsed.2.as_deref(), Some("este pc"));
}

#[test]
fn a_failed_tunnel_keeps_the_bind_address_on_screen() {
    // A tunnel that could not open must not blank the card: the bind address
    // and its warning are still the only true thing it has.
    let mut card = card_on_loopback();
    card.tunnel = ShareTunnel::Failed("cloudflared download failed".into());
    assert_eq!(card.url, "http://127.0.0.1:18790");
    assert!(card.warning.is_some());
}

/// The panel's "desligar" must close the view, not the pairing.
///
/// A code is minted on the far machine and typed in on this one. Losing it to a
/// button that reads like "close this" is the kind of loss the user only
/// notices when the other crab is off and cannot mint another. So the two acts
/// have two controls, and this pins which one the panel's button reaches.
#[test]
fn disconnecting_closes_the_view_and_keeps_the_pairing() {
    let source = include_str!("../dashboard_instances.rs");

    let close = fn_body(source, "pub(crate) fn instance_disconnect")
        .expect("instance_disconnect is where the panel's close lands");
    assert!(
        !close.contains("InstanceStore") && !close.contains(".remove("),
        "desligar must not touch the store: {close}"
    );
    assert!(
        close.contains("self.crab_switch(None, cx)"),
        "it must close the remote view by going home: {close}"
    );

    // The button's listener is wired to it, and nothing else.
    // The listener that reaches the button: from its own `let close` to the
    // call that hands it to the panel.
    let before = source
        .split("remote_panel::view(")
        .next()
        .expect("the panel is drawn somewhere");
    let head = before
        .rsplit("let close = cx.listener")
        .next()
        .unwrap_or(before);
    assert!(
        head.contains("this.instance_disconnect(cx)"),
        "the close button must reach instance_disconnect: {head}"
    );
    assert!(
        !head.contains("this.instance_remove("),
        "the close button must not forget the crab: {head}"
    );
}

/// Forgetting a crab is a right-click on its card in the grouped rail (#3411),
/// and the menu says its name.
#[test]
fn a_badge_right_click_opens_a_menu_that_names_the_crab() {
    let rail = include_str!("../rail_view.rs");
    let row = fn_body(rail, "fn crab_group_header(")
        .expect("a paired crab's card header is built somewhere");
    assert!(
        row.contains("instance_badge_menu("),
        "the crab's card header must open its own menu"
    );
    assert!(
        row.contains(".on_mouse_down(MouseButton::Right, ask)"),
        "a right press is what opens it"
    );
    assert!(
        row.contains("crab_group_toggle("),
        "a left click folds the card; it is not a switch (#3411)"
    );

    let dash = include_str!("../dashboard_instances.rs");
    let items = fn_body(dash, "fn instance_badge_menu_items")
        .expect("the badge's rows are built somewhere");
    assert!(
        items.contains("forget {label}"),
        "the destructive row must carry the crab's name: {items}"
    );
    assert!(
        items.contains("instance_remove(&forget_host"),
        "and it must be the row that forgets: {items}"
    );
    assert!(
        items.contains("menu_item(\"open\")"),
        "with a harmless row above it, so the pointer does not land on the \
         destructive one: {items}"
    );
}

/// The body of one `fn`, from its signature to the next item at the same
/// indent. Enough to assert on what a function does without a parser.
#[test]
fn the_transcript_is_built_off_the_ui_thread() {
    // Building a session is a markdown parse per row, and a real one is 216 KB
    // with rows over 10 KB. That build used to run inside `this.update`, on the
    // UI thread, right before the repaint: the window froze for the whole parse
    // and the switch looked like it was waiting on the network, when the
    // network was answering in 17-55 ms (measured 21 Nov, P4 in
    // perf-switch.md). The build must sit between the executor spawn and the
    // closure that only installs the finished state.
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "pub(crate) fn open_remote_session")
        .expect("open_remote_session is where a switch fetches and builds");
    let spawn_at = body
        .find(".background_executor()")
        .expect("the fetch runs on the background executor");
    let build_at = body
        .find("remote_panel::state_for")
        .expect("the turns are built somewhere in this path");
    let update_at = body
        .find("this.update(cx")
        .expect("the finished state is installed on the window");
    assert!(
        spawn_at < build_at && build_at < update_at,
        "state_for must run between the executor spawn and the update closure, \
         or the parse lands on the UI thread: spawn {spawn_at}, build {build_at}, \
         update {update_at}"
    );
}

fn fn_body<'a>(source: &'a str, signature: &str) -> Option<&'a str> {
    let start = source.find(signature)?;
    // `get` instead of `&source[start..]`: a byte index is only safe while it
    // happens to sit on a char boundary, and this helper is used by every test
    // in the file, so a panic here would read as a broken test rather than a
    // broken helper (2026-11-21).
    let rest = source.get(start..)?;
    // The NEAREST following item ends the body, whichever way it is written.
    // This used to try `\n    fn ` first and only fall back to `pub(crate) fn`
    // when that missed, so a private fn anywhere later in the file widened the
    // window: `instance_disconnect` came back with `instance_glyph_begin` and
    // more glued on, and an assert that the close button never touches the
    // store failed on an `InstanceStore` from three functions away. A helper
    // that silently returns a superset makes every test built on it lie
    // (2026-11-21).
    let end = ["\n    fn ", "\n    pub(crate) fn ", "\n    pub fn "]
        .iter()
        .filter_map(|marker| rest.get(1..)?.find(marker))
        .min()
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    rest.get(..end)
}
#[test]
fn a_local_session_row_is_the_way_home() {
    // With the grouped rail (#3411) every crab's card stays on screen, so the
    // way back to this machine's crab is one of its own session rows: the pick
    // switches home first, then opens the conversation. The old "this crab"
    // home row under the logo is gone; this machine's card header folds, it
    // does not switch.
    let source = include_str!("../dashboard_rail.rs");
    let body = fn_body(source, "pub(crate) fn rail_row_pick(")
        .expect("a rail row's pick is routed by the crab it belongs to");
    let home = body
        .find("self.crab_switch(None, cx)")
        .expect("a local row picked while a remote is open goes home first");
    let open = body
        .find("self.open_picked_in_focused_pane(id, true, cx)")
        .expect("and then the conversation opens");
    assert!(
        home < open,
        "the switch home comes before the open, or the pick would land on the \
         crab the window was holding: {body}"
    );
    assert!(
        body.contains("if self.instance_remote_open()"),
        "only a window holding a remote needs the switch home"
    );
}

#[test]
fn a_local_topic_chip_is_a_way_home_too() {
    // #3516: a chip on this crab's card, picked while a remote held the
    // window, routed on the window instead of on its card's crab and asked the
    // remote for a topic that only exists here. The click did nothing, while a
    // row on the same card went home. The chip now takes its row's host and
    // routes the way the row does.
    let source = include_str!("../dashboard_rail.rs");
    let body = fn_body(source, "pub(crate) fn rail_chip_pick(")
        .expect("a topic chip's pick is routed by the crab its card belongs to");
    assert!(
        body.contains("host: Option<String>"),
        "the chip pick is told its card's crab: {body}"
    );
    let home = body
        .find("self.crab_switch(None, cx)")
        .expect("a local chip picked while a remote is open goes home first");
    let open = body
        .find("self.pick_or_open(id, cx)")
        .expect("and then the topic opens, answering a waiting split like a row");
    assert!(
        home < open,
        "the switch home comes before the open, or the pick lands on the crab \
         the window was holding: {body}"
    );
    // The local arm never fetches: before the fix every chip went to the
    // held crab just because one was open.
    let (_, local) = body
        .split_once("None =>")
        .expect("this crab's chip has an arm of its own");
    assert!(
        !local.contains("open_remote_session"),
        "a chip on this crab's card never fetches from the held crab: {local}"
    );
    // The listener hands the row's host over, for the pick and the menu.
    let rail = include_str!("../rail_view.rs");
    let strip = fn_body(rail, "fn chip_strip(").expect("the chip strip is built in the rail view");
    assert!(
        strip.contains("dash.rail_chip_pick(kid_id, host, cx)")
            && strip.contains("dash.rail_chip_menu(kid_id, host, at, cx)")
            && strip.contains("row.host.clone()"),
        "the chip's pick and menu carry its card's crab: {strip}"
    );
}

#[test]
fn clearing_the_remote_keeps_the_pairing() {
    // Two different acts share a neighbourhood here and must never share a
    // control: going home closes the remote and keeps it paired,
    // `instance_remove` forgets the crab (and costs a fresh code to get
    // back). Forgetting lives in the crab card's right-click menu alone.
    let source = include_str!("../dashboard_rail.rs");
    let body = fn_body(source, "pub(crate) fn rail_row_pick(")
        .expect("the way home is a local row's pick");
    assert!(
        body.contains("crab_switch(None"),
        "going home goes through the switch, which keeps the pairing: \
         forgetting lives in the crab's right-click menu"
    );
    assert!(
        !body.contains("instance_remove"),
        "the way home must never forget the crab: a code is a fresh round trip \
         to the other machine"
    );
}

/// The body of a top-level function in `source`, up to the closing brace at
/// column zero. `fn_body` ends at the next indented item, which a module of
/// free functions does not have.
fn free_fn_body<'a>(source: &'a str, signature: &str) -> Option<&'a str> {
    let (_, rest) = source.split_once(signature)?;
    rest.split_once("\n}\n").map(|(body, _)| body)
}

#[test]
fn the_mark_and_the_badges_are_rounded_squares() {
    // A circle in a column of squares read as a different widget from the rail
    // it sits in. The crab's own box is the square; the health dot inside it
    // stays round, because it is a dot.
    let source = include_str!("../instance_strip.rs");
    let home = free_fn_body(source, "pub(crate) fn home_square(").expect("home_square exists");
    assert!(
        home.contains(".rounded_md()") && !home.contains("rounded_full"),
        "this machine's square is a rounded square, the shape of the session \
         marks and the topic tabs"
    );
    let badge = free_fn_body(source, "pub(crate) fn badge_square(").expect("badge_square exists");
    let square_at = badge
        .find(".rounded_md()")
        .expect("the crab's box is a rounded square");
    let first_round = badge.find("rounded_full()").unwrap_or(usize::MAX);
    assert!(
        square_at < first_round,
        "the crab's box must take its radius before the dot inside it does, \
         or the box itself is being drawn as a circle"
    );
}

#[test]
fn a_remote_send_carries_the_conversation_on_screen() {
    // `send_params` is already pinned next to the client, and it is only half
    // the story: the wire helper can carry a context that the window never
    // passes it. That is exactly the bug the owner hit, because a send without
    // a context still returns a task id and still looks like it worked while
    // the host opens a brand new session (#3133).
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "pub(crate) fn send_remote_text")
        .expect("send_remote is the window's send");
    assert!(
        body.contains(".context_id.clone()"),
        "the send must read the context off the transcript it is showing"
    );
    assert!(
        body.contains(".send_turn(&body, ctx.as_deref(), sid.as_deref())"),
        "the context must reach the client, not be dropped on the way"
    );
}

#[test]
fn a_remote_send_names_the_session_on_screen() {
    // A session born on the host has no context, and a send without one made
    // the host open a new session every time (#3375). The window hands the
    // client the session it is showing, so the host can bind the context to
    // it instead.
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "pub(crate) fn send_remote_text")
        .expect("send_remote is the window's send");
    assert!(
        body.contains("let sid = session_id.map(|s| s.to_string());"),
        "the send must read the session id off the transcript it is showing"
    );
    assert!(
        body.contains(".send_turn(&body, ctx.as_deref(), sid.as_deref())"),
        "the session id must reach the client next to the context"
    );
}

/// A send follows its task all the way to the answer.
///
/// A2A hands back a task id, not the words: the reply is written into the
/// host's own session and is only visible by reading that session again. The
/// panel used to wait 700 ms, read once and stop, so any answer slower than
/// that never appeared and the owner had to leave the session and come back
/// ("o A2A parece funcionar super mal", 22 Nov). This pins the follow, which
/// is what makes the remote pane behave like talking to a machine at all.
#[test]
fn a_remote_send_follows_the_task_to_its_answer() {
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "pub(crate) fn send_remote_text")
        .expect("send_remote is the window's send");
    assert!(
        body.contains("transcript.following = Some(task.id.clone())"),
        "the send claims the follow slot with the id the host handed back"
    );
    assert!(
        body.contains(".turn_state(&id)"),
        "a task id with no poll is a reply nobody ever sees"
    );
    assert!(
        body.contains("snapshot.settled()"),
        "the poll has to stop on the settled state, or it never ends"
    );
    assert!(
        body.contains("reload_remote_tail"),
        "the rows only reach the screen through a tail re-read"
    );
    assert!(
        !body.contains("from_millis(700)"),
        "the fixed wait was the bug: 700 ms cannot know when the far side \
         finished, so it must not come back"
    );
    // A follow tick must not fork the conversation: only a context that was
    // never known is filled in, so the one a send adopted survives every read.
    let tail = fn_body(source, "pub(crate) fn reload_remote_tail")
        .expect("the in-place re-read is what the loop calls");
    assert!(
        tail.contains("if transcript.context_id.is_none()"),
        "a re-read that overwrites a known context forks the next send (#3133)"
    );
    // The rotating working copy reaches the remote editor through the same
    // tick-aware helper as the local composer.
    let sessions = include_str!("../dashboard_sessions.rs");
    assert!(
        sessions.contains("editor.set_placeholder(remote_hint, cx)")
            && sessions.contains("agent_bridge::queue_snapshot(transcript.session_id)"),
        "the busy hint and queued-state wording must reach the remote composer"
    );
    let panel = include_str!("../remote_panel.rs");
    assert!(
        !panel.contains("the other crab is working"),
        "the shared composer hint replaces the static working banner"
    );
    assert!(
        source.contains("running: transcript.is_some_and(|t| t.following.is_some())"),
        "the frame has to carry the follow state to the painter"
    );
}

/// A reply that lands below the fold was never seen.
///
/// The follow loop appends rows while the far side works, and a pane that
/// opened at the top or stayed where it was showed an answer nobody could see,
/// which is the other half of "a experiencia de interacao na outra janela nao e
/// nada igual a estar a falar com a maquina". Both surfaces use the same
/// `Follow` state, so a reader who scrolled back is never yanked away (#2685).
#[test]
fn the_remote_pane_travels_with_the_answer() {
    let source = include_str!("../dashboard_instances.rs");
    let tail = fn_body(source, "pub(crate) fn reload_remote_tail")
        .expect("the in-place re-read is what the loop calls");
    assert!(
        tail.contains("transcript.follow.update("),
        "a follow tick has to judge the reader's place before the rows land"
    );
    assert!(
        tail.contains("scroll_to_bottom()"),
        "and snap when the reader wants the newest row"
    );
    let open = fn_body(source, "pub(crate) fn open_remote_session")
        .expect("opening a remote session is where the first read lands");
    assert!(
        open.contains("scroll_to_bottom()"),
        "opening a conversation must land on the newest row, not the top"
    );
}

#[test]
fn the_remote_composer_takes_the_local_ones_measurements() {
    // The owner's report was not "make it prettier", it was that the remote
    // field did not look like the one in the chat: 13 px of text in a 32 px
    // box against the local 14 px on a 22 px line with a 44 px floor (#3133).
    // Both numbers live in two files that nothing forces together, so a change
    // to the local composer would silently leave the remote one behind. The
    // guard reads both and compares them.
    let panel = include_str!("../remote_panel.rs");
    let composer = fn_body(panel, "pub(crate) fn view(").expect("the panel has a view");

    // Since #3133 the remote composer is not a copy of the local field with
    // matching numbers: it IS the chat's own editor entity, so typing, chords,
    // history, the emoji list and Enter behave identically here and in the
    // chat because it is the same code. A hand-built field re-decided the
    // spans, caret and placeholder and drifted; the guard now insists on the
    // entity mount itself.
    assert!(
        composer.contains("editor.into_any_element()"),
        "the remote composer must mount the chat's own editor entity, not a \
         hand-built field: a second field is how the two drifted apart"
    );
    assert!(
        composer.contains("transcript::surface_fill(p.bg)"),
        "the remote panel stands on the chat's own ground surface"
    );
}

#[test]
fn every_pairing_field_answers_the_mouse() {
    // Reported twice: the form prints three boxes that look editable and only
    // Tab could move between them (2026-11-21, Daniel: "no ecra de adicionar
    // crab nao consigo carregar com o rato noutros inputs"). A source test is
    // the right shape because the wiring is a gpui listener: what regresses is
    // the handler going away while the box still paints.
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "pub(crate) fn instance_pair_modal")
        .expect("instance_pair_modal is the form the owner fills in");
    assert!(
        body.contains("instance-pair-field-{index}"),
        "each row needs its own id, or the click target is the whole card"
    );
    assert!(
        body.contains(".on_click(focus_here)"),
        "the row must answer a left click: the mouse is how a field is found"
    );
    assert!(
        body.contains("form.field = index"),
        "the click must move the caret to the row that was clicked, the same \
         thing Tab does"
    );
}

#[test]
fn the_card_copies_the_whole_pairing_in_one_click() {
    // Reported 2026-11-21: "nao tenho opcao para copiar a configuracao, tem de
    // ser algo facil de copiar idelamente copia tudo e tem de ser so colar e
    // ele cola tudo". Copying one field at a time is a puzzle the user has to
    // solve by hand: the paste target wants the whole block, so the button has
    // to hand over the whole block.
    let source = include_str!("../dashboard_instances.rs");
    // The render function, not `instance_share_tunnel`: the latter only starts
    // the cloudflared process, and anchoring there made this test fail on the
    // first CI run against code that was already correct (2026-11-22). The
    // control lives wherever the card is drawn.
    let body = fn_body(source, "pub(crate) fn instance_share_modal")
        .expect("instance_share_modal is the card that draws the pairing");
    assert!(
        body.contains("instance-share-copy-all"),
        "the card needs a control whose whole job is the one-click copy"
    );
    assert!(
        body.contains("copy_all"),
        "and the control must have a handler, or it paints a button that does nothing"
    );
    assert!(
        !body.contains("instance-share-copy-token"),
        "one button per field is the state the owner complained about"
    );
}

#[test]
fn the_remote_panel_sits_on_the_chats_own_measure() {
    // The owner read a remote session and saw a different product: the text ran
    // edge to edge while the local chat sits on a 760 px column. The panel is a
    // sibling of the chat's column, not a child of it, so nothing above it caps
    // or centres it: it has to do both itself, from the same two facts the
    // local column is laid out by.
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "pub(crate) fn remote_leaf_element(")
        .expect("the panel is the only place that frames a remote");
    assert!(
        body.contains("centred: bool"),
        "the panel has to be told whether the chat is centred, or it cannot match it"
    );
    assert!(
        body.contains(".justify_center()") && body.contains(".w(px(measure))"),
        "a centred remote caps at the measure and centres, the way the local column does"
    );
    // And the window has to hand it the fact it already computes for the chat,
    // or the flag above is always false and the panel stays edge to edge.
    let render = include_str!("../dashboard_render.rs");
    assert!(
        render.contains("remote_panel_element(chat_measure_px, centred_chat, window, cx)"),
        "the render passes the chat's own measure and centring to the remote"
    );
}

#[test]
fn a_remote_transcript_follows_its_own_bottom() {
    // The owner read a remote answer and the panel never moved to it. Two
    // things kept it still: the painter had been told the transcript follows
    // nothing, which turns off its own offset correction, and the only snap was
    // the one taken before the layout had measured the rows.
    let panel = include_str!("../remote_panel.rs");
    assert!(
        panel.contains("following: bool,"),
        "the frame has to carry the reader's place, or the painter cannot use it"
    );
    // The call gained the context and speaking flags, so it is written across
    // lines now; the pin compares the source with its whitespace collapsed.
    let flat: String = panel.split_whitespace().collect();
    assert!(
        flat.contains("read_only_hooks(copy,frame.copied,frame.following,"),
        "and it has to reach the hooks that the transcript reads"
    );
    assert!(
        !panel.contains("following: false,"),
        "a hardcoded false is the bug this test exists for"
    );
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "pub(crate) fn remote_leaf_element(")
        .expect("the panel is the only place that frames a remote");
    assert!(
        body.contains("follow.update(") && body.contains("scroll_to_bottom()"),
        "the follow is re-armed on every pass, the way a split leaf re-arms it"
    );
}

#[test]
fn the_remote_composer_is_the_chats_own_editor() {
    // The owner's report: "parece quase que tu re-escreveste em vez de
    // reutilizar o que ja existe. o look nao parece o mesmo, a forma de
    // funcionar parece muito diferente". He was reading the remote composer,
    // which was a `TextField` painted by hand: its own spans, its own caret, its
    // own chord table, its own character feed. Typing in it could not select,
    // could not wrap onto a second line, and answered none of the editing chords
    // the chat's field answers, because it was a second implementation of the
    // same control.
    //
    // The fix is one `Editor` entity, the same one the chat draws. This test
    // pins the reuse: the panel must take an `Entity<Editor>`, must not paint
    // spans or a caret of its own, and the window must not keep a parallel
    // keyboard for it.
    let panel = include_str!("../remote_panel.rs");
    assert!(
        panel.contains("editor: gpui::Entity<crate::editor::Editor>"),
        "the panel's composer has to be the chat's editor"
    );
    assert!(
        !panel.contains("render_spans"),
        "a painted span run is the second implementation this test forbids"
    );
    assert!(
        !panel.contains("text_field::TextField"),
        "a TextField here is a composer the chat does not have"
    );

    let dash = include_str!("../dashboard_instances.rs");
    assert!(
        !dash.contains("remote_draft"),
        "one field, not two: a stored TextField beside the editor is the drift"
    );
    let keys = fn_body(dash, "pub(crate) fn remote_key(")
        .expect("the remote's own keys live in remote_key");
    assert!(
        !keys.contains("type_char") && !keys.contains("editing_chord"),
        "typing and editing chords are the editor's, not a table re-decided here: {keys}"
    );
    assert!(
        keys.contains("escape"),
        "what is left for the window is the key the field has no opinion about"
    );
    let send = fn_body(dash, "pub(crate) fn send_remote(")
        .expect("the button's send lands in send_remote");
    assert!(
        send.contains("submit(cx)"),
        "the button and Enter must go through the same submit: {send}"
    );
}

#[test]
fn a_remote_rail_row_offers_only_what_the_host_answers() {
    // The owner's report: "as opcoes de enable topics etc nao funcionam". They
    // did not, and could not: a remote row was drawn by the local rail, so its
    // menu was the local one (pin, rename, assign project, enable topics, group
    // topics, split, delete) and every one of those verbs writes to *this*
    // window's database with the other crab's session id. The menu opened, the
    // card closed, and nothing on either machine changed.
    //
    // A menu row that cannot do anything is worse than a row that is not
    // there. Since #3376 the remote row offers the local action set again,
    // in the same card, each verb aimed at the host through the crab switch;
    // what still writes only this machine (pins, projects, split panes) is
    // drawn disabled with its reason and never wired. The branch is the row's
    // own crab (#3411), not which crab the window holds: the grouped rail
    // shows local and remote rows at once, so the press records
    // `rail_menu_host` and the menu follows it.
    let rail = include_str!("../dashboard_rail.rs");
    let popover = fn_body(rail, "pub(crate) fn rail_menu_popover_for(")
        .expect("the rail's menu is built in rail_menu_popover_for");
    let branch = popover
        .find("self.rail_menu_host.is_some()")
        .expect("the row's crab has to be asked before the rows are chosen");
    let remote_rows = popover
        .find("remote_rail_menu_entries(")
        .expect("a remote row takes the rows the host can answer");
    let local_rows = popover
        .find("rail_menu_entries(favorite")
        .expect("a local row takes the local menu");
    assert!(
        branch < remote_rows && remote_rows < local_rows,
        "the remote branch has to come first, or a remote row gets the local menu"
    );
    // The local-only verbs share the card's one match, so what keeps them off
    // a remote row is the refusal: drawn, then skipped before any wiring.
    let refused = popover
        .find("menu_item_refused(entry.label, reason)")
        .expect("a refused row is drawn with its reason");
    let skipped = popover
        .get(refused..)
        .and_then(|rest| rest.find("continue;"))
        .expect("and never reaches the wiring");
    let wired = popover
        .find("match kind {")
        .expect("the verbs are wired after the refusal");
    assert!(
        refused + skipped < wired,
        "a refused row must be skipped before it gets a click: {popover}"
    );
    for verb in ["start_rename", "request_delete", "enable_topics"] {
        assert!(
            popover.contains(verb),
            "a remote row offers {verb}, run on the host: {popover}"
        );
    }
    assert!(
        popover.contains("open_remote_session"),
        "opening the conversation is something the host answers: {popover}"
    );
    assert!(
        popover.contains("write_to_clipboard"),
        "the id is the one thing worth taking from a remote row: {popover}"
    );
}

#[test]
fn the_caret_goes_to_the_field_the_frame_draws() {
    // The remote composer became the chat's own editor (#3133), but the frame
    // kept putting the caret in the local one: the reconciler focuses
    // `composer_entity` every frame and repairs the drift the same way, so the
    // remote field could be drawn, clicked, and never typed into, and a
    // keystroke that did land would have gone to this machine's own agent.
    let panes = include_str!("../dashboard_panes.rs");
    let field = fn_body(panes, "pub(crate) fn keyboard_field(")
        .expect("the field the keyboard belongs to is resolved in one place");
    assert!(
        field.contains("instance_remote_open()") && field.contains("remote_editor"),
        "with a crab open the field on screen is the remote's: {field}"
    );

    let render = include_str!("../dashboard_render.rs");
    let arm = render
        .split("FocusTarget::Composer =>")
        .nth(1)
        .expect("the composer arm is where the caret is put in");
    let arm = arm
        .split("FocusTarget::Root =>")
        .next()
        .expect("the arm ends where the root's begins");
    assert!(
        arm.contains("self.keyboard_field(cx)"),
        "the caret must follow the field that is drawn: {arm}"
    );
}

#[test]
fn a_new_conversation_follows_the_crab_on_screen() {
    // The owner's report: "nao parece deixar criar novas sessoes". `/new` and
    // Ctrl+N called the local `new_session` while the panel was drawing the
    // other crab, so a session was created on this machine, the panel did not
    // change, and the key read as dead. The new conversation has to be the
    // crab's, and it has to be created by the host, not here.
    let dash = include_str!("../dashboard_instances.rs");
    let route =
        fn_body(dash, "pub(crate) fn new_conversation(").expect("both doors ask one function");
    let remote = route
        .find("instance_remote_open()")
        .expect("the crab on screen has to be asked first");
    let local = route
        .find("self.new_session(cx)")
        .expect("the local path stays the fallback");
    assert!(
        remote < local,
        "the remote branch has to come first, or a crab's /new lands on this machine"
    );

    let fresh = fn_body(dash, "pub(crate) fn instance_new_remote(")
        .expect("a fresh remote conversation has its own door");
    assert!(
        !fresh.contains("spawn_create_session") && !fresh.contains("self.new_session("),
        "nothing is created on this machine for a crab's conversation: {fresh}"
    );
    // #3396: emptying the panel and letting the first send open a session
    // left the window not knowing which one the host made, so the panel
    // stayed blank and the message never showed. New creates on the host
    // first, and a second press while that is on its way is the same New.
    let busy = fresh
        .find("Some(RemoteNew::Creating { .. })")
        .expect("a New in flight must refuse a second one");
    let create = fresh
        .find("self.remote_new_then_send(")
        .expect("New creates the session on the host");
    assert!(busy < create, "the guard comes before the create: {fresh}");

    let door = fn_body(dash, "fn remote_new_then_send(").expect("the create's own door");
    let run = door
        .find(".run(\"remote-new\"")
        .expect("the create runs on the crab's runtime, never this executor (#3378)");
    let call = door
        .find("crab.create_session(None)")
        .expect("the host's session/create, through the switch");
    let open = door
        .find("this.open_remote_session(id,")
        .expect("the session the host made is the one opened");
    assert!(run < call && call < open, "create, then open: {door}");
    assert!(
        !door.contains("instance_client::create_session"),
        "the switch is the one door to the crab: {door}"
    );
    assert!(
        door.contains("RemoteNew::Failed("),
        "a refused create is said in the panel, not dropped: {door}"
    );
    let panel = fn_body(dash, "pub(crate) fn remote_leaf_element(").expect("the panel");
    assert!(
        panel.contains("Some(RemoteNew::Failed(e)) => e.clone()"),
        "the panel draws the refusal: {panel}"
    );

    // A send with no conversation on screen never goes out bare: the host
    // would open a session this window never learns. It opens one first.
    let send = fn_body(dash, "pub(crate) fn send_remote_text(").expect("the remote send");
    let guard = send
        .find("if self.remote_transcript.is_none()")
        .expect("a send with no session is caught");
    let wire = send.find(".send_turn(").expect("the wire call");
    assert!(guard < wire, "caught before the wire: {send}");
    let between = send
        .get(guard..wire)
        .expect("both finds land on char boundaries");
    assert!(
        between.contains("self.remote_new_then_send(vec![text], cx)"),
        "the words wait for the session New opens: {send}"
    );

    // Both doors: the chord and the command.
    let keys = include_str!("../dashboard_keys.rs");
    assert!(
        keys.contains("self.new_conversation(cx)"),
        "ctrl+n has to follow the crab too"
    );
    let cmds = include_str!("../dashboard_commands.rs");
    assert!(
        cmds.contains("GuiAction::NewSession => self.new_conversation(cx)"),
        "/new has to follow the crab too"
    );
}

#[test]
fn a_streamed_step_waits_for_the_paced_tick() {
    // #3308: a token stream repainted the window on every 50 ms tick, which
    // left the composer no frames to echo a keystroke. A folded step paints
    // only on the tick the local spinner paints on.
    for tick in 1..crate::rail_activity::BUSY_REPAINT_TICKS {
        assert!(!remote_stream_repaint_due(true, false, tick), "tick {tick}");
    }
    assert!(remote_stream_repaint_due(
        true,
        false,
        crate::rail_activity::BUSY_REPAINT_TICKS
    ));
}

#[test]
fn nothing_pending_paints_nothing_on_a_due_tick() {
    assert!(!remote_stream_repaint_due(false, false, 0));
    assert!(!remote_stream_repaint_due(
        false,
        false,
        crate::rail_activity::BUSY_REPAINT_TICKS
    ));
}

#[test]
fn an_ended_turn_or_an_approval_paints_at_once() {
    // A tail reload, an ended turn or an approval card changes what the panel
    // holds, so it never waits for the paced tick.
    assert!(remote_stream_repaint_due(false, true, 1));
    assert!(remote_stream_repaint_due(true, true, 3));
}

#[test]
fn an_open_stream_spares_the_follow_its_tail_reads() {
    // #3308: the follow loop re-read the whole tail every 3 s even while the
    // event stream was drawing the same turn, and every read replaced the
    // transcript under the live answer.
    for tick in 0..8 {
        assert!(!follow_reads_tail(tick, true), "tick {tick}");
    }
}

#[test]
fn without_a_stream_the_follow_reads_every_other_tick() {
    assert!(follow_reads_tail(0, false));
    assert!(!follow_reads_tail(1, false));
    assert!(follow_reads_tail(2, false));
    assert!(!follow_reads_tail(3, false));
}

/// #3361: open a row, swap to a remote crab and back, pick the same row. The
/// one-leaf tree still named it, so the pick said "already open in another
/// pane" and opened nothing.
#[test]
fn a_swap_takes_the_chat_leaf_with_the_chat() {
    let chat = Uuid::new_v4();
    let mut panes = Some(PaneTree::leaf(chat));
    release_chat_leaf(&mut panes, chat);
    assert!(
        panes.is_none(),
        "the leaf of the chat the swap closed must not outlive it"
    );
}

#[test]
fn a_swap_leaves_a_real_split_alone() {
    let chat = Uuid::new_v4();
    let other = Uuid::new_v4();
    let mut tree = PaneTree::leaf(chat);
    assert!(tree.split(chat, Layout::Side, other));
    let mut panes = Some(tree);
    release_chat_leaf(&mut panes, chat);
    let leaves = panes.expect("a split the human arranged stays").leaves();
    assert_eq!(leaves.len(), 2);
}

#[test]
fn the_swap_releases_the_leaf_where_it_closes_the_chat() {
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "fn leave_conversation_for_swap")
        .expect("the swap closes the conversation somewhere");
    assert!(
        body.contains("release_chat_leaf(&mut self.panes, from)"),
        "the swap must drop the chat leaf it leaves behind (#3361)"
    );
}

/// #3404: a split on this crab, swap to a paired crab and back. The chat's
/// leaf still named the conversation, but nothing reopened it, so the chat's
/// pane came back empty. The swap away remembers it and the swap back hands it
/// to the open path.
#[test]
fn a_swap_back_to_this_crab_reopens_the_conversation_it_left() {
    let chat = Uuid::new_v4();
    let mut parked = None;
    assert_eq!(
        swap_return_session(&mut parked, true, Some(chat), false),
        None,
        "leaving this crab opens nothing on the paired one"
    );
    assert_eq!(parked, Some(chat));
    assert_eq!(
        swap_return_session(&mut parked, false, None, true),
        Some(chat),
        "coming back must reopen the conversation the swap closed"
    );
    assert_eq!(parked, None, "a reopen is spent once");
}

#[test]
fn a_swap_between_paired_crabs_reopens_nothing_and_keeps_the_local_one() {
    let chat = Uuid::new_v4();
    let remote_chat = Uuid::new_v4();
    let mut parked = None;
    swap_return_session(&mut parked, true, Some(chat), false);
    assert_eq!(
        swap_return_session(&mut parked, false, Some(remote_chat), false),
        None,
        "a remote to remote swap must not open a local conversation"
    );
    assert_eq!(
        parked,
        Some(chat),
        "a paired crab's session id is never filed to be reopened locally"
    );
    assert_eq!(
        swap_return_session(&mut parked, false, Some(remote_chat), true),
        Some(chat),
        "the way home still reopens the conversation left on this crab"
    );
}

#[test]
fn a_swap_from_an_empty_chat_reopens_nothing() {
    let stale = Uuid::new_v4();
    let mut parked = Some(stale);
    swap_return_session(&mut parked, true, None, false);
    assert_eq!(
        swap_return_session(&mut parked, false, None, true),
        None,
        "with no conversation open when this crab was left, none comes back"
    );
}

#[test]
fn a_remote_session_left_on_the_way_home_is_never_reopened_here() {
    let mut parked = None;
    assert_eq!(
        swap_return_session(&mut parked, false, Some(Uuid::new_v4()), true),
        None
    );
}

/// The reopen goes through the window's own open door, the one that restores
/// the parked turn and the filed draft, and it reads the chat before the leave
/// closes it.
#[test]
fn the_swap_back_reopens_through_the_open_door() {
    let source = include_str!("../dashboard_instances.rs");
    let body = fn_body(source, "fn crab_switch").expect("the swap lives somewhere");
    let decide = body
        .find("swap_return_session(")
        .expect("the swap decides what to reopen");
    let leave = body
        .find("self.leave_conversation_for_swap(cx)")
        .expect("the swap closes the conversation");
    assert!(
        decide < leave,
        "the chat must be read before the leave closes it"
    );
    assert!(
        body.contains("self.open_session_handing_back(id, false, cx)"),
        "the reopen must go through the open path that restores turn and draft"
    );
}

/// A remote split pane closes with the `×` a local pane wears (#3496), and
/// the banner carries no `this crab` button: the way home is a click on one of
/// this crab's sessions in the rail, which the home card keeps listing.
#[test]
fn a_split_panel_closes_with_the_pane_cross_and_no_home_button() {
    let panel = include_str!("../remote_panel.rs");
    let view = fn_body(panel, "pub(crate) fn view(").expect("the panel view");
    assert!(
        !view.contains("remote-home") && !view.contains("\"this crab\""),
        "the banner carries no home button: {view}"
    );
    assert!(
        !view.contains("\"close pane\""),
        "a split pane is not closed by a word: {view}"
    );
    let close = view
        .split("id(\"remote-disconnect\")")
        .nth(1)
        .expect("the close control");
    assert!(
        close.contains(".when(frame.closes_pane") && close.contains("SharedString::from(\"×\")"),
        "in a split the control is the pane `×`: {close}"
    );
    assert!(
        close.contains("\"disconnect\""),
        "outside a split it still disconnects: {close}"
    );
    let dash = include_str!("../dashboard_instances.rs");
    let leaf = fn_body(dash, "fn remote_leaf_element(").expect("the remote leaf");
    assert!(
        !leaf.contains("let home = cx.listener"),
        "the leaf wires no home click: {leaf}"
    );
}
