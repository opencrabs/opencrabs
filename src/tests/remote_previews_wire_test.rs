//! The preview line a paired peer reads for its rail rows (#3335).
//!
//! Two halves are pinned here. The wire half: `session/previews` answers one
//! finished line per session, and a peer that sends a row it cannot parse loses
//! that row alone. The wiring half: the window asks the crab on screen, because
//! the read it replaced ran this machine's query against the host's ids and so
//! could only answer nothing, which is what left those cards blank (#3316).
//!
//! The window's half is a gpui view, which this crate does not drive in a test;
//! it is pinned by reading the window's source, the convention the other remote
//! surface tests follow.

use crate::remote::instance_client::parse_previews;
use crate::remote::scopes::{SCOPE_READ, scope_for_method};

/// The window's rail, and the read it now routes.
const RAIL: &str = include_str!("../gui/dashboard_rail.rs");
/// The window's loaders.
const SESSIONS: &str = include_str!("../gui/sessions.rs");
/// The host's answer.
const HANDLER: &str = include_str!("../a2a/handler/sessions.rs");
/// The switch both arms go through.
const SOURCE: &str = include_str!("../ui_core/crab_source.rs");

/// The source after the first `anchor`, bounded by characters.
///
/// A byte window is what the byte-slice ratchet counts, and these files carry
/// `…` and accented prose, so a `+ 2000` offset can land mid-character and panic
/// the test instead of failing it. Bounding by char keeps the same window and
/// adds no site.
fn after(src: &str, anchor: &str, chars: usize) -> String {
    src.split(anchor)
        .nth(1)
        .map(|rest| rest.chars().take(chars).collect())
        .unwrap_or_default()
}

#[test]
fn the_wire_answers_the_lines_the_rail_draws() {
    let value = serde_json::json!({
        "previews": [
            {"sessionId": "3f1a2b3c-0000-4000-8000-000000000001", "preview": "You: audit the config"},
            {"sessionId": "3f1a2b3c-0000-4000-8000-000000000002", "preview": "Crabs: done, three commits"},
        ],
    });
    let lines = parse_previews(&value);
    assert_eq!(lines.len(), 2, "every answered row is a card");
    assert_eq!(
        lines[0].session,
        uuid::Uuid::parse_str("3f1a2b3c-0000-4000-8000-000000000001").unwrap()
    );
    assert_eq!(lines[0].preview, "You: audit the config");
    assert_eq!(lines[1].preview, "Crabs: done, three commits");
}

#[test]
fn a_host_that_answers_nothing_leaves_the_rail_blank_not_broken() {
    // An older build carries the scope but not the method, and a session with
    // no conversation rows has no line either way. A blank card is the honest
    // answer; an error card on every refresh is not.
    for shape in [serde_json::json!({}), serde_json::json!(null)] {
        assert!(
            parse_previews(&shape).is_empty(),
            "{shape} must parse to no lines rather than fail the read"
        );
    }
    assert!(parse_previews(&serde_json::json!({"previews": []})).is_empty());
}

#[test]
fn one_bad_row_does_not_blank_the_other_cards() {
    let good = "3f1a2b3c-0000-4000-8000-000000000001";
    let value = serde_json::json!({
        "previews": [
            {"sessionId": "not-a-uuid", "preview": "You: junk"},
            {"sessionId": good, "preview": "You: keep me"},
            {"sessionId": good},
            {"preview": "no session at all"},
        ],
    });
    let lines = parse_previews(&value);
    assert_eq!(
        lines.len(),
        1,
        "the parseable row survives; the rest are dropped"
    );
    assert_eq!(lines[0].preview, "You: keep me");
}

#[test]
fn previews_are_a_read_and_nothing_more() {
    // The rail draws a line a peer's host produced: no ledger on this machine
    // moves, so the method sits in `a2a:read` with every other rail surface.
    assert_eq!(scope_for_method("session/previews"), Some(SCOPE_READ));
}

#[test]
fn the_host_flattens_with_the_shared_builder() {
    // The whole point of answering from the host: the pruning of reasoning
    // markers, tool ledgers and fenced blocks lives in `ui_core` once. A second
    // copy on the wire would drift, and the raw markup is what Daniel reported
    // as "caracteres esquisitos" on a card.
    assert!(
        HANDLER.contains("crate::ui_core::session_preview::preview_line("),
        "the host must build the line with the shared preview builder"
    );
    // And it bounds what one call may answer, so a peer cannot turn a refresh
    // into a read of the whole ledger.
    assert!(
        HANDLER.contains("const MAX_PREVIEW_IDS: usize")
            && HANDLER.contains(".take(MAX_PREVIEW_IDS)"),
        "the batch must be capped"
    );
}

#[test]
fn the_rail_asks_the_crab_on_screen() {
    // The early return is gone: it was the blank card.
    let body = after(RAIL, "fn refresh_previews", 2200);
    assert!(!body.is_empty(), "the rail refreshes previews");
    assert!(
        body.contains("sessions::load_previews(crab, ids)"),
        "the read must go through the crab, not this machine's path"
    );
    assert!(
        body.contains("let crab = self.crab.clone();"),
        "the crab on screen is the one asked"
    );
    assert!(
        !body.contains("if self.crab.as_remote().is_some()"),
        "a paired crab must no longer be skipped"
    );
    // The answer still lands under the swap guard, so a read that overtakes a
    // crab change cannot paint the new crab's rows (#3316).
    assert!(
        body.contains("if this.crab_epoch != epoch {"),
        "a stale read must be dropped, not painted"
    );
}

#[test]
fn the_loader_routes_both_arms_through_the_switch() {
    let body = after(SESSIONS, "pub async fn load_previews", 1200);
    assert!(!body.is_empty(), "the loader is there");
    assert!(
        body.contains("crab: CrabSource"),
        "the loader takes the crab, not a path"
    );
    assert!(
        body.contains("crab.previews(&ids)"),
        "both arms are the switch's to route"
    );
    // The local arm reads the same repository the loader used to reach directly,
    // and the remote arm is the new call: one method each, no second query.
    let arm = after(SOURCE, "pub async fn previews(", 1600);
    assert!(!arm.is_empty(), "the switch has a previews arm");
    assert!(
        arm.contains("last_messages_for("),
        "the local arm reads rows"
    );
    assert!(
        arm.contains("instance_client::session_previews("),
        "the remote arm calls the host"
    );
}
