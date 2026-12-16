//! Pairing, the share card and the remote approval card, pinned where the
//! window writes them (#3251, part of #3210).
//!
//! The window has no headless harness, so these read its source. Each test
//! names a class of regression the reference branch hit in use:
//!
//! - a card that opens with `[gui] instance_rail` off is UI the main branch
//!   does not have;
//! - a share card body taller than the card spilled below the box, onto the
//!   scrim, where a click closes the card;
//! - a tunnel the card opened outlived the card, so the crab stayed on the
//!   internet after the owner closed the thing that put it there;
//! - a server event the client drops without a word is a turn that looks
//!   quiet while a tool waits for an answer nobody was asked for.

const INSTANCES: &str = include_str!("../gui/dashboard_instances.rs");
const KEYS: &str = include_str!("../gui/dashboard_keys.rs");
const PANEL: &str = include_str!("../gui/remote_panel.rs");
const APPROVAL: &str = include_str!("../gui/remote_approval.rs");
const EVENTS: &str = include_str!("../remote/events.rs");
const CLIENT: &str = include_str!("../remote/instance_client.rs");
const SHARE: &str = include_str!("../remote/share.rs");

/// The body of one method, from its signature to the next item at the same
/// indent.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let (_, rest) = source
        .split_once(signature)
        .unwrap_or_else(|| panic!("`{signature}` is not in the source"));
    let end = [
        "\n    fn ",
        "\n    pub(crate) fn ",
        "\n    pub fn ",
        "\n}\n",
    ]
    .iter()
    .filter_map(|marker| rest.find(marker))
    .min()
    .unwrap_or(rest.len());
    rest.get(..end).unwrap_or(rest)
}

/// What follows `needle` in `body`, split rather than sliced at an index.
fn after<'a>(body: &'a str, needle: &str) -> &'a str {
    body.split_once(needle)
        .map(|(_, rest)| rest)
        .unwrap_or_else(|| panic!("`{needle}` is not where it should be"))
}

/// What comes before `needle` in `body`.
fn before<'a>(body: &'a str, needle: &str) -> &'a str {
    body.split_once(needle)
        .map(|(head, _)| head)
        .unwrap_or_else(|| panic!("`{needle}` is not where it should be"))
}

fn at(body: &str, needle: &str) -> usize {
    body.find(needle)
        .unwrap_or_else(|| panic!("`{needle}` is not where it should be"))
}

/// Every way into the pairing and share cards checks the gate itself, before
/// anything is minted or drawn, so a path added later cannot open either with
/// the flag off.
#[test]
fn the_pairing_and_share_cards_open_only_behind_the_gate() {
    for signature in [
        "pub(crate) fn instance_add_clicked(",
        "pub(crate) fn instance_share_begin(",
        "pub(crate) fn instance_cowork_remint(",
    ] {
        let body = fn_body(INSTANCES, signature);
        let gate = at(body, "if !self.instance_rail {");
        let first_effect = [
            "PairingForm::default()",
            "mint_code(",
            "mint_code_with_ttl(",
        ]
        .iter()
        .filter_map(|n| body.find(n))
        .min()
        .unwrap_or_else(|| panic!("{signature} opens nothing"));
        assert!(gate < first_effect, "{signature}: the gate comes first");
    }
}

/// A pasted address stays inside its field: one line, clipped at the border.
#[test]
fn a_pairing_field_is_one_line_clipped_at_its_border() {
    let body = fn_body(INSTANCES, "pub(crate) fn instance_pair_modal(");
    assert!(body.contains(".overflow_hidden()"), "clipped at the border");
    assert!(body.contains(".whitespace_nowrap()"), "one line");
}

/// The share card is at most 40rem and never wider than the window, its body
/// scrolls inside the box, and every text column can shrink so it wraps.
#[test]
fn the_share_card_fits_the_window_and_scrolls_inside_its_box() {
    let sizing = fn_body(INSTANCES, "pub(crate) fn share_card_box(");
    assert!(sizing.contains("(40.0 * rem).min("), "40rem at most");
    assert!(sizing.contains("viewport_w"), "never wider than the window");
    assert!(
        sizing.contains("viewport_h"),
        "never taller than the window"
    );

    let modal = fn_body(INSTANCES, "pub(crate) fn instance_share_modal(");
    assert!(
        modal.contains("window.viewport_size()"),
        "measured from the window"
    );
    assert!(modal.contains("share_card_box("));
    let body = before(
        after(modal, ".id(\"instance-share-body\")"),
        ".children(body)",
    );
    for needle in [".flex_1()", ".min_h_0()", ".overflow_y_scroll()"] {
        assert!(body.contains(needle), "the body needs {needle}: {body}");
    }
    // The QR sits left of the facts, and the facts column can shrink.
    assert!(modal.contains("share_qr(&share)"));
    assert!(at(modal, "share_qr(&share)") < at(modal, ".child(facts)"));
    assert!(
        modal.matches(".min_w_0()").count() >= 3,
        "text columns shrink so their text wraps"
    );
}

/// No key, no tunnel button: the card says what is missing instead.
#[test]
fn the_tunnel_button_needs_an_api_key() {
    let block = fn_body(INSTANCES, "fn share_tunnel_block(");
    let blocked = at(block, "Some(blocked))");
    let button = at(block, "\"open public tunnel\"");
    assert!(
        blocked < button,
        "the blocked arm is matched before the button"
    );
    let gate = fn_body(INSTANCES, "pub(crate) fn tunnel_blocked(");
    assert!(gate.contains("api_key"));
    assert!(
        gate.contains("public tunnel unavailable"),
        "the gate must say why"
    );

    let open = fn_body(INSTANCES, "pub(crate) fn instance_share_tunnel(");
    assert!(
        open.contains("tunnel_blocked.is_some()"),
        "the click checks too"
    );
    // One door into a public tunnel, shared with `opencrabs connect`.
    assert!(INSTANCES.contains("tunnel::open(a2a, &spec)"));
    assert!(
        !INSTANCES.contains("tunnel::start("),
        "never around the gate"
    );
}

/// Closing the card stops the tunnel it opened, by every way it closes, and
/// a tunnel that lands after the card is gone is stopped too.
#[test]
fn the_tunnel_the_card_opened_dies_with_the_card() {
    let close = fn_body(INSTANCES, "pub(crate) fn instance_share_close(");
    assert!(close.contains("self.instance_share_owned.take()"));
    assert!(close.contains("stop_tunnel_off_thread("));

    // The card is dropped in one place only, so no close skips the stop.
    let drops = INSTANCES.matches("instance_share = None").count();
    assert_eq!(drops, 1, "only instance_share_close drops the card");
    assert!(close.contains("self.instance_share = None"));

    // The scrim, the header's ✕ and Esc all go through it.
    let modal = fn_body(INSTANCES, "pub(crate) fn instance_share_modal(");
    assert!(modal.contains("this.instance_share_close(cx)"));
    assert!(KEYS.contains("self.instance_share_close(cx)"));

    let landed = fn_body(INSTANCES, "fn instance_share_tunnel_landed(");
    let gone = after(landed, "None =>");
    assert!(gone.contains("stop_tunnel_off_thread(owned, cx)"));
}

/// The `[a2a]` block names the tailnet address when there is one.
#[test]
fn the_config_block_suggests_the_tailnet_address() {
    let snippet = fn_body(INSTANCES, "pub(crate) fn share_config_snippet_on(");
    assert!(snippet.contains("addrs.tailnet"));
    // `tailnet_ipv4` moved to the library with the share facts (#3450):
    // the discovery call now lives in share.rs, and the card consults it
    // through `HostAddrs::detect`, so the scrape follows the call there.
    assert!(
        SHARE.contains("crate::remote::routes::tailnet_ipv4("),
        "the suggested address must come from real tailnet discovery"
    );
    // `preferred` moved to the library with the share facts (#3450), so the
    // tailnet-first rule is asserted on the behavior, not on the file text.
    let addrs = crate::remote::share::HostAddrs {
        tailnet: Some("100.64.0.1".to_string()),
        lan: Some("192.168.1.5".to_string()),
    };
    assert_eq!(addrs.preferred(), Some("100.64.0.1"), "tailnet first");
}

/// Every variant the crab can send has an arm in the window's pump, with no
/// catch-all to hide a new one behind, and the event that belongs elsewhere
/// is logged rather than skipped.
#[test]
fn no_server_event_is_dropped_in_silence_by_the_window() {
    let (_, enum_body) = EVENTS
        .split_once("pub enum Event {")
        .expect("the event enum");
    let enum_body = before(enum_body, "\n}\n");
    let variants: Vec<&str> = enum_body
        .lines()
        .filter_map(|line| line.strip_prefix("    "))
        .filter(|line| line.starts_with(|c: char| c.is_ascii_uppercase()))
        .filter_map(|line| line.split([' ', '{', '(', ',']).next())
        .collect();
    assert!(variants.len() >= 6, "found {variants:?}");

    let pump = fn_body(INSTANCES, "pub(crate) fn pump_remote_events(");
    for variant in &variants {
        assert!(
            pump.contains(&format!("RemoteEvent::{variant}")),
            "RemoteEvent::{variant} has no arm in pump_remote_events"
        );
    }
    assert!(!pump.contains("_ =>"), "no catch-all arm in the pump");
    let warned = before(pump, "continue;");
    assert!(
        warned.rfind("logging::warn(") > warned.rfind("if event.session_id() != session"),
        "the skipped event is logged"
    );
    let closed = after(
        pump,
        "let Some(transcript) = self.remote_transcript.as_mut() else {",
    );
    assert!(
        at(closed, "logging::warn(") < at(closed, "return;"),
        "events with no conversation open are logged"
    );

    // The client's readers: an undecodable data line or a binary frame is
    // warned about.
    assert!(CLIENT.contains("is_sse_data(&line)"));
    assert!(CLIENT.contains("Ok(Message::Binary(bytes)) => tracing::warn!("));
}

/// The approval card: the input box is bounded and scrolls, the buttons are
/// the three answers the crab understands, and it sits above the composer.
#[test]
fn the_approval_card_keeps_its_buttons_on_screen() {
    let card = fn_body(APPROVAL, "pub(crate) fn card(");
    let input = before(after(card, ".id(\"remote-approval-input\")"), ".child(");
    assert!(input.contains(".max_h(rems(INPUT_MAX_REMS))"));
    assert!(input.contains(".overflow_y_scroll()"));
    for label in ["\"Approve\"", "\"Allow for this turn\"", "\"Deny\""] {
        assert!(card.contains(label), "{label}");
    }
    assert!(
        card.contains("approval.refusal"),
        "the crab's refusal is shown"
    );
    assert!(card.contains("seconds_left(now)"), "the countdown");

    let row = fn_body(APPROVAL, "pub(crate) fn remote_approval_row(");
    for decision in ["Decision::Approve", "Decision::AllowTurn", "Decision::Deny"] {
        assert!(row.contains(decision), "{decision}");
    }

    let view = fn_body(PANEL, "pub(crate) fn view(");
    assert!(view.contains("approval: Option<AnyElement>"));
    assert!(at(view, ".children(approval)") < at(view, ".child(composer)"));
    let element = fn_body(INSTANCES, "pub(crate) fn remote_leaf_element(");
    assert!(element.contains("self.remote_approval_row(cx)"));
}

/// A swap clears the cards, and a settled turn takes its own.
#[test]
fn a_swap_or_a_settled_turn_takes_the_approval_cards() {
    let swap = fn_body(INSTANCES, "pub(crate) fn crab_switch(");
    assert!(swap.contains("self.remote_approvals.clear()"));
    let pump = fn_body(INSTANCES, "pub(crate) fn pump_remote_events(");
    assert!(
        pump.matches("self.remote_approvals.turn_ended(session)")
            .count()
            >= 2
    );
    assert!(
        pump.contains("self.tick_remote_approval(cx)"),
        "the countdown repaints"
    );
}
