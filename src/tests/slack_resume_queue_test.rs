//! Tests for the Slack resume-turn guard and completion queue
//! (`channels::slack::resume_queue`): a second completion must not fork a
//! concurrent resume turn, and queued completions drain FIFO into one batch.

use std::sync::Arc;
use uuid::Uuid;

use crate::brain::agent::QueuedUserMessage;
use crate::channels::slack::SlackState;

#[test]
fn try_begin_resume_refuses_while_live_and_frees_on_drop() {
    let state = Arc::new(SlackState::new());
    let sid = Uuid::new_v4();

    let guard = state.try_begin_resume_turn(sid);
    assert!(guard.is_some(), "first resume turn takes the slot");
    assert!(state.has_live_resume_turn(sid));
    assert!(
        state.try_begin_resume_turn(sid).is_none(),
        "a second resume turn must refuse while the slot is held, not fork"
    );

    drop(guard);
    assert!(!state.has_live_resume_turn(sid), "drop frees the slot");
    assert!(
        state.try_begin_resume_turn(sid).is_some(),
        "the slot is reusable after the guard drops"
    );
}

#[test]
fn resume_slots_are_per_session() {
    let state = Arc::new(SlackState::new());
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let _ga = state.try_begin_resume_turn(a).expect("a takes its slot");
    assert!(
        state.try_begin_resume_turn(b).is_some(),
        "a live turn on one session must not block another"
    );
}

#[test]
fn completions_drain_fifo_and_leave_no_husk() {
    let state = Arc::new(SlackState::new());
    let sid = Uuid::new_v4();

    assert!(state.drain_completions(sid).is_empty(), "empty queue drains empty");
    state.enqueue_completion(sid, QueuedUserMessage::plain("first".into()));
    state.enqueue_completion(sid, QueuedUserMessage::plain("second".into()));
    state.enqueue_completion(sid, QueuedUserMessage::plain("third".into()));

    let drained = state.drain_completions(sid);
    assert_eq!(
        drained.iter().map(|m| m.context_text.as_str()).collect::<Vec<_>>(),
        vec!["first", "second", "third"],
        "drain preserves FIFO order"
    );
    assert!(
        state.drain_completions(sid).is_empty(),
        "drain removes the entry, leaving no husk"
    );
}

#[test]
fn completion_queues_are_per_session() {
    let state = Arc::new(SlackState::new());
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    state.enqueue_completion(a, QueuedUserMessage::plain("a".into()));
    assert!(state.drain_completions(b).is_empty());
    assert_eq!(state.drain_completions(a).len(), 1);
}

#[test]
fn joined_completions_combine_into_one_context() {
    // The end-of-turn flush joins drained context_text with a blank line, so
    // N completions become ONE resume turn instead of N. Pin the join shape.
    let state = Arc::new(SlackState::new());
    let sid = Uuid::new_v4();
    state.enqueue_completion(sid, QueuedUserMessage::plain("done: build".into()));
    state.enqueue_completion(sid, QueuedUserMessage::plain("done: tests".into()));
    let drained = state.drain_completions(sid);
    let combined = drained
        .iter()
        .map(|m| m.context_text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    assert_eq!(combined, "done: build\n\ndone: tests");
}

#[tokio::test]
async fn completion_queues_behind_a_live_main_turn() {
    // The resume guard checks has_live_turn FIRST: a typed main turn holds the
    // cancel token, not the resume slot, so a completion landing mid-turn must
    // queue rather than fork a second concurrent provider call (the Slack 403
    // concurrency storm). Pin the state primitives that decision relies on and
    // the handoff once the main turn ends.
    let state = Arc::new(SlackState::new());
    let sid = Uuid::new_v4();
    let token = tokio_util::sync::CancellationToken::new();
    state.store_cancel_token(sid, token.clone()).await;
    assert!(
        state.has_live_turn(sid).await,
        "a stored uncancelled token reads as a live main turn"
    );

    // While the main turn is live the completion queues, and the resume slot
    // is still free (the main turn never held it).
    state.enqueue_completion(sid, QueuedUserMessage::plain("done: build".into()));
    assert_eq!(state.drain_completions(sid).len(), 1);

    // Main turn ends: token removed, session no longer live, resume slot free
    // for the end-of-turn flush to take.
    state.remove_cancel_token(sid, &token).await;
    assert!(!state.has_live_turn(sid).await);
    assert!(state.try_begin_resume_turn(sid).is_some());
}