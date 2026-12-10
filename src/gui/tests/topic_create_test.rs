//! New topic asked from inside a topic (#3380).
//!
//! Depth is one, so the host refuses a topic under a topic. The prompt used
//! to open anyway when the topic row carried a legacy `topics_enabled`, and
//! every Enter came back refused. Asked from inside a topic, the new topic
//! joins that topic's group under its root instead.

use crate::sessions::topic_home;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const ROOT: Uuid = Uuid::from_u128(1);
const TOPIC: Uuid = Uuid::from_u128(2);
const PLAIN: Uuid = Uuid::from_u128(3);

fn parents() -> HashMap<Uuid, Uuid> {
    HashMap::from([(TOPIC, ROOT)])
}

#[test]
fn a_topic_asked_from_a_topic_hangs_under_its_root() {
    // Topic1 on the host carried `topics_enabled = 1` with a parent set.
    let topics = HashSet::from([ROOT, TOPIC]);
    assert_eq!(topic_home(TOPIC, &parents(), &topics), Some(ROOT));
}

#[test]
fn a_topic_without_the_flag_still_resolves_to_its_root() {
    let topics = HashSet::from([ROOT]);
    assert_eq!(topic_home(TOPIC, &parents(), &topics), Some(ROOT));
}

#[test]
fn a_root_with_topics_on_takes_the_topic_itself() {
    let topics = HashSet::from([ROOT]);
    assert_eq!(topic_home(ROOT, &parents(), &topics), Some(ROOT));
}

#[test]
fn a_session_with_topics_off_takes_none() {
    let topics = HashSet::from([ROOT]);
    assert_eq!(topic_home(PLAIN, &parents(), &topics), None);
}
