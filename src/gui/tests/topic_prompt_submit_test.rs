//! The topic name prompt while a create is in flight (#3380).
//!
//! A refused create used to report only to the live notices, hidden behind
//! the prompt, so Enter looked dead and every press wrote another row on the
//! host. The prompt now holds one submit at a time and shows the refusal
//! under its own field.

use crate::dashboard_topics::TopicSubmit;

const TOPICS: &str = include_str!("../dashboard_topics.rs");
const KEYS: &str = include_str!("../dashboard_keys.rs");
const RENDER: &str = include_str!("../dashboard_render.rs");

#[test]
fn a_second_enter_while_a_create_is_in_flight_writes_nothing() {
    let mut submit = TopicSubmit::default();
    assert!(submit.begin(), "the first Enter submits");
    assert!(!submit.begin(), "a second Enter waits for the first");
}

#[test]
fn a_refusal_lands_in_the_prompt_and_frees_the_next_enter() {
    let mut submit = TopicSubmit::default();
    assert!(submit.begin());
    submit.fail("topic depth is one".to_string());
    assert_eq!(submit.error.as_deref(), Some("topic depth is one"));
    assert!(!submit.pending);
    assert!(submit.begin(), "after a refusal the human can try again");
    assert_eq!(submit.error, None, "a new attempt clears the old refusal");
}

#[test]
fn an_edit_clears_the_refusal_but_not_the_flight() {
    let mut submit = TopicSubmit::default();
    submit.fail("refused".to_string());
    submit.edited();
    assert_eq!(submit.error, None);
    assert!(submit.begin());
    submit.edited();
    assert!(submit.pending, "typing does not release a create in flight");
}

#[test]
fn the_window_wires_the_submit_state() {
    let submit = TOPICS
        .split("pub(crate) fn submit_topic(")
        .nth(1)
        .expect("submit_topic exists");
    assert!(
        submit.contains("if !self.topic_submit.begin()"),
        "Enter is ignored while a create or rename is in flight"
    );
    assert!(
        submit.matches("this.topic_submit.fail(").count() >= 2,
        "both the rename and the create report their refusal in the prompt"
    );
    assert!(
        KEYS.contains("self.topic_submit.reset()"),
        "Esc closes the prompt and clears its state"
    );
    assert!(
        RENDER.contains("self.topic_submit.error.as_deref()"),
        "the prompt paints the refusal under its field"
    );
}
