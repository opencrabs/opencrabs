//! A paired crab's rail hangs a topic off its parent, the way the local rail
//! does (#3393, #2701).
//!
//! The remote rail used to build every row with no chips and no indent, so a
//! topic created on the host painted as one more loose row. The rows are now
//! grouped by the same rule the local rail reads, `sessions::chip_children_of`,
//! over the parent map the host's `session/list` sends.

use std::collections::{HashMap, HashSet};

use crate::dashboard_instances::remote_rail_rows_of;
use crate::sessions::chip_children_of;
use opencrabs::db::models::Session;
use opencrabs::ui_core::rail;
use uuid::Uuid;

fn session(title: &str) -> Session {
    Session::new(Some(title.to_string()), None, None)
}

/// A chat with one topic, a topic whose parent is not on the page, and a
/// plain chat.
fn crab() -> (Vec<Session>, HashMap<Uuid, Uuid>) {
    let chat = session("chat");
    let topic = session("topic");
    let stray = session("stray topic");
    let plain = session("plain");
    let parents = HashMap::from([(topic.id, chat.id), (stray.id, Uuid::new_v4())]);
    (vec![chat, topic, stray, plain], parents)
}

fn rows_of(
    sessions: &[Session],
    parents: &HashMap<Uuid, Uuid>,
    selected: Option<Uuid>,
) -> Vec<crate::rail_view::RailRow> {
    remote_rail_rows_of(
        sessions,
        parents,
        &HashSet::new(),
        &HashSet::new(),
        selected,
        &HashMap::new(),
        &HashMap::new(),
    )
}

/// A row the host has pinned draws the pin and sits on top of the rail, as a
/// pinned local row does (#3409). The rest keep the host's order, and a topic
/// still rides its parent's strip.
#[test]
fn a_host_pinned_row_draws_its_pin_on_top() {
    let (sessions, parents) = crab();
    let (chat, stray, plain) = (sessions[0].id, sessions[2].id, sessions[3].id);
    let pinned = HashSet::from([plain]);
    let rows = remote_rail_rows_of(
        &sessions,
        &parents,
        &pinned,
        &HashSet::new(),
        None,
        &HashMap::new(),
        &HashMap::new(),
    );
    let ids: Vec<Uuid> = rows.iter().map(|r| r.card.id).collect();
    assert_eq!(
        ids,
        vec![plain, chat, stray],
        "the pinned row leads; the rest keep the host's order"
    );
    let favorite: Vec<bool> = rows.iter().map(|r| r.favorite).collect();
    assert_eq!(
        favorite,
        vec![true, false, false],
        "only the host's pin is drawn"
    );
    assert!(
        rows[1].chips.is_some(),
        "the parent keeps its topic strip wherever it sits"
    );
}

/// A row the host has closed draws dimmed, as a closed local row does
/// (#3410). The rail hardcoded `closed: false`, so a topic closed on the host
/// kept painting as open beside the window that had just closed it.
#[test]
fn a_host_closed_row_draws_dimmed_like_a_local_one() {
    let (sessions, parents) = crab();
    let (chat, stray, plain) = (sessions[0].id, sessions[2].id, sessions[3].id);
    let closed = HashSet::from([stray]);
    let rows = remote_rail_rows_of(
        &sessions,
        &parents,
        &HashSet::new(),
        &closed,
        None,
        &HashMap::new(),
        &HashMap::new(),
    );
    let dimmed: Vec<(Uuid, bool)> = rows
        .iter()
        .map(|r| (r.card.id, r.flags.closed))
        .collect();
    assert_eq!(
        dimmed,
        vec![(chat, false), (stray, true), (plain, false)],
        "only the row the host closed reads closed"
    );
}

#[test]
fn a_remote_topic_paints_as_a_chip_on_its_parent() {
    let (sessions, parents) = crab();
    let (chat, topic, stray, plain) = (
        sessions[0].id,
        sessions[1].id,
        sessions[2].id,
        sessions[3].id,
    );
    let rows = rows_of(&sessions, &parents, Some(topic));

    let ids: Vec<Uuid> = rows.iter().map(|r| r.card.id).collect();
    assert_eq!(
        ids,
        vec![chat, stray, plain],
        "the topic leaves the list for its parent's strip; the rest keep their order"
    );
    let strip = rows[0].chips.as_ref().expect("the parent carries a strip");
    let kids: Vec<Uuid> = strip.kids.iter().map(|k| k.id).collect();
    assert_eq!(kids, vec![topic]);
    assert_eq!(
        strip.kids[0].title.to_string(),
        rail::chip_name(Some("topic"), None),
        "a chip names its topic the way a local chip does"
    );
    assert!(strip.kids[0].selected, "the open topic lights its chip");
    assert!(!strip.expanded, "a strip nobody opened is folded");
    assert!(
        rows[1].chips.is_none(),
        "a topic whose parent is not on the page stays a row"
    );
    assert!(rows[2].chips.is_none(), "a plain chat carries no strip");
}

/// An older host sends no parents, and its rail is flat exactly as before.
#[test]
fn a_host_that_names_no_parent_keeps_the_rail_flat() {
    let (sessions, _) = crab();
    let rows = rows_of(&sessions, &HashMap::new(), None);
    assert_eq!(rows.len(), sessions.len());
    assert!(rows.iter().all(|r| r.chips.is_none() && !r.flags.indented));
}

/// One grouping rule for both rails: the local `SessionsState::chip_children`
/// and the remote rail both call `chip_children_of`, so a topic cannot be a
/// chip on one crab and a row on another.
#[test]
fn both_rails_group_by_one_rule() {
    let (sessions, parents) = crab();
    let chips = chip_children_of(&parents, sessions.iter().map(|s| s.id));
    assert_eq!(chips.len(), 1, "only the topic with a listed parent");
    assert!(chips.contains(&sessions[1].id));

    let local = include_str!("../sessions.rs");
    let method = local
        .split("pub fn chip_children(&self)")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("SessionsState::chip_children exists");
    assert!(
        method.contains("chip_children_of("),
        "the local rail reads the shared rule"
    );
    let remote = include_str!("../dashboard_instances.rs");
    let rows = remote
        .split("pub(crate) fn remote_rail_rows_of(")
        .nth(1)
        .expect("the remote rail's rows are built in one place");
    assert!(
        rows.split("\n}\n")
            .next()
            .is_some_and(|body| body.contains("sessions::chip_children_of(")),
        "the remote rail reads the shared rule"
    );
}
