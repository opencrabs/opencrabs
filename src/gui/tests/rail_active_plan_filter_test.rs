//! The rail's Active plan filter reads a session family as one row (#3513).
//!
//! A topic is its own session row, but the rail paints it under its parent.
//! The filter has to answer for the family, not the card alone: a parent
//! with no plan of its own still shows when one of its topics has approved
//! work left, and the topics without that work do not ride along.

use std::collections::HashMap;

use crate::sessions::{PlanFilter, RailFilter, SessionsState};
use opencrabs::db::models::Session;
use uuid::Uuid;

fn session(title: &str) -> Session {
    Session::new(Some(title.to_string()), None, None)
}

fn active(state: &SessionsState) -> Vec<Uuid> {
    state.visible().map(|s| s.id).collect()
}

/// The family the filter keeps together: a parent chat with two topics,
/// only one of them carrying approved work left.
fn family() -> (Session, Session, Session, HashMap<Uuid, Uuid>) {
    let chat = session("a chat");
    let active_topic = session("a busy topic");
    let idle_topic = session("a quiet topic");
    let parents = HashMap::from([(active_topic.id, chat.id), (idle_topic.id, chat.id)]);
    (chat, active_topic, idle_topic, parents)
}

#[test]
fn a_topic_with_work_keeps_its_parent_visible_under_the_active_chip() {
    let (chat, topic, idle, parents) = family();
    let mut state = SessionsState {
        items: vec![chat, topic, idle],
        parents,
        ..Default::default()
    };
    let (chat, topic, idle) = (
        state.items[0].id,
        state.items[1].id,
        state.items[2].id,
    );
    state.plan_progress.insert(topic, (2, 5));
    state.rail_filter = RailFilter {
        plan: PlanFilter::Active,
        ..Default::default()
    };

    let visible = active(&state);
    assert!(
        visible.contains(&chat),
        "the parent stays on screen so the topic's session name is shown"
    );
    assert!(visible.contains(&topic), "the topic with work left shows");
    assert!(
        !visible.contains(&idle),
        "the sibling with no active plan stays hidden"
    );
    assert_eq!(
        state.chip_children().len(),
        1,
        "only the matching topic hangs off the parent as a chip"
    );
    assert!(state.chip_children().contains(&topic));
}

#[test]
fn a_family_with_no_active_plan_stays_hidden_under_the_active_chip() {
    let (chat, topic, idle, parents) = family();
    let mut state = SessionsState {
        items: vec![chat, topic, idle],
        parents,
        ..Default::default()
    };
    state.rail_filter = RailFilter {
        plan: PlanFilter::Active,
        ..Default::default()
    };
    assert!(
        active(&state).is_empty(),
        "no member has an approved plan, so the whole family drops out"
    );
}

#[test]
fn an_unrelated_active_session_still_shows_but_never_drags_a_family_in() {
    let (chat, topic, idle, parents) = family();
    let plain = session("plain chat");
    let mut state = SessionsState {
        items: vec![chat, topic, idle, plain],
        parents,
        ..Default::default()
    };
    let plain_id = state.items[3].id;
    state.plan_progress.insert(plain_id, (1, 2));
    state.rail_filter = RailFilter {
        plan: PlanFilter::Active,
        ..Default::default()
    };
    assert_eq!(
        active(&state),
        vec![plain_id],
        "a plain active chat shows alone; the family's idle rows stay hidden"
    );
}

#[test]
fn the_parents_own_active_plan_keeps_the_card_without_inventing_chips() {
    let (chat, topic, idle, parents) = family();
    let mut state = SessionsState {
        items: vec![chat, topic, idle],
        parents,
        ..Default::default()
    };
    let chat = state.items[0].id;
    state.plan_progress.insert(chat, (1, 3));
    state.rail_filter = RailFilter {
        plan: PlanFilter::Active,
        ..Default::default()
    };
    assert_eq!(
        active(&state),
        vec![chat],
        "the active parent shows; its planless topics stay off the rail"
    );
    assert!(
        state.chip_children().is_empty(),
        "no topic matches the filter, so the card carries no chip strip"
    );
}

#[test]
fn a_family_with_mixed_topics_shows_only_the_ones_with_work_left() {
    let (chat, busy, quiet, parents) = family();
    let mut state = SessionsState {
        items: vec![chat, busy, quiet],
        parents,
        ..Default::default()
    };
    let (chat, busy, quiet) = (
        state.items[0].id,
        state.items[1].id,
        state.items[2].id,
    );
    state.plan_progress.insert(chat, (1, 2));
    state.plan_progress.insert(busy, (0, 4));
    state.rail_filter = RailFilter {
        plan: PlanFilter::Active,
        ..Default::default()
    };
    let visible = active(&state);
    assert!(visible.contains(&chat), "the active parent shows");
    assert!(visible.contains(&busy), "the busy topic shows");
    assert!(
        !visible.contains(&quiet),
        "the topic with no active plan is still excluded"
    );
}
