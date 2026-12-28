//! A topic the ledger gained while the window was open folds under its
//! parent on the rail's next refresh (#3567).
//!
//! The fold is two stores agreeing: the child is a row in `items`, and its
//! pair is in `parents`. The rail's probe re-read the rows on a channel
//! write and never the map, so a topic created from Telegram stood as a
//! loose row until a restart. The stores land through one door now, and the
//! door is pinned here. The window has no headless harness, so the door is
//! asserted on the state it owns and the wiring is read as source, the way
//! `gui_crab_switch_test` pins a swap.

use crate::sessions::{SessionsState, TopicStateRead};
use opencrabs::db::models::Session;
use uuid::Uuid;

const TOPICS: &str = include_str!("../dashboard_topics.rs");

/// The body of one method, from its signature to the next item at the same
/// indent. The same reader `gui_crab_switch_test` uses.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let (_, rest) = source
        .split_once(signature)
        .unwrap_or_else(|| panic!("`{signature}` is not in the source"));
    let end = ["\n    fn ", "\n    pub(crate) fn ", "\n    pub fn "]
        .iter()
        .filter_map(|marker| rest.find(marker))
        .min()
        .unwrap_or(rest.len());
    rest.get(..end).unwrap_or(rest)
}

fn session(title: &str) -> Session {
    Session::new(Some(title.to_string()), None, None)
}

/// A group with its topics switched on, and a topic the ledger gained while
/// the window was open: on screen as a row, with no pair in the map yet.
fn group_and_its_new_topic() -> (SessionsState, Uuid, Uuid) {
    let group = session("a group");
    let topic = session("a topic made from Telegram");
    let (group_id, topic_id) = (group.id, topic.id);
    let mut state = SessionsState {
        items: vec![group, topic],
        ..Default::default()
    };
    state.topics.insert(group_id);
    (state, group_id, topic_id)
}

/// The read the refresher makes from a ledger that holds the pair: the
/// group's topics switched on, as creating a topic leaves them, nothing
/// closed, and the parents given.
fn read_with(group: Uuid, parents: Vec<(Uuid, Uuid)>) -> TopicStateRead {
    TopicStateRead {
        topics: Ok(vec![group]),
        closed: Ok(Vec::new()),
        parents: Ok(parents),
        icons: Ok(Vec::new()),
    }
}

/// #3567: the state a fresh desktop held. The probe had put the new row on
/// screen and the map never learned its parent, so the topic painted as a
/// session of its own and the group read as having no family. One read of
/// the pair folds it, with no restart.
#[test]
fn a_topic_the_ledger_gained_folds_once_its_pair_is_read() {
    let (mut state, group, topic) = group_and_its_new_topic();
    let mut flat = state.painted_row_ids();
    flat.sort();
    let mut loose = vec![group, topic];
    loose.sort();
    assert_eq!(flat, loose, "no pair in the map, so the topic is a loose row");
    assert!(state.chip_children().is_empty(), "nothing folds on a stale map");
    assert!(
        !state.has_live_topics(group),
        "the group reads as having no family"
    );

    state.apply_topic_state(read_with(group, vec![(topic, group)]));

    assert_eq!(state.painted_row_ids(), vec![group], "the topic leaves the rows");
    assert!(
        state.chip_children().contains(&topic),
        "and hangs off its parent as a chip"
    );
    assert!(state.has_live_topics(group), "the group has a family again");
}

/// The reload rides the rail's own refresh now, so a ledger that fails one
/// of its four reads on a tick must not stand every topic up as a loose row
/// until the next one (#3567). The store that failed keeps what it had, and
/// the stores that answered still land: the topic closed on that same tick
/// is closed on screen while its fold is untouched.
#[test]
fn a_failed_parents_read_keeps_the_fold_the_rail_had() {
    let (mut state, group, topic) = group_and_its_new_topic();
    state.apply_topic_state(read_with(group, vec![(topic, group)]));
    assert!(state.chip_children().contains(&topic));
    assert!(!state.is_closed(topic), "nothing is closed before the read");

    state.apply_topic_state(TopicStateRead {
        closed: Ok(vec![topic]),
        parents: Err("database is locked".to_string()),
        ..read_with(group, Vec::new())
    });

    assert!(
        state.chip_children().contains(&topic),
        "the fold survives a failed read"
    );
    assert_eq!(state.painted_row_ids(), vec![group]);
    assert!(state.is_closed(topic), "a store that answered still lands");
}

/// Both crabs land their grouping through the one door the state tests
/// exercise (#3567): the local refresher from its four reads, a paired crab
/// from the host's answer. A store written by hand in one arm would be a
/// fold applied one way locally and another way remotely.
#[test]
fn both_crabs_land_their_topic_state_through_one_door() {
    let refresh = fn_body(TOPICS, "pub(crate) fn refresh_topic_state(");
    assert_eq!(
        refresh
            .matches("this.sessions.apply_topic_state(sessions::TopicStateRead {")
            .count(),
        2,
        "one door per arm: the remote answer and the local reads"
    );
    assert!(
        !refresh.contains("sessions.parents = "),
        "no arm writes the fold by hand"
    );
}
