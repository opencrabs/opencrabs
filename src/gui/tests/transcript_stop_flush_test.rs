//! The stopgap that holds a stopped exchange until the settle read (#3334).
//!
//! Esc on a live turn stops it and lands the queue in the same frame, but
//! the rows' ledger copy can still be a frame behind: the snapshot carries
//! the exchange until a reload proves the rows hold it.

use crate::transcript::{
    Block, LiveTurn, apply_pending_stopped, stopped_exchange_landed, stopped_snapshot,
    turns_with_origins,
};
use opencrabs::db::models::Message;
use std::collections::HashMap;

fn live_stopped_mid_answer() -> LiveTurn {
    let mut live = LiveTurn::default();
    live.begin("audit the repo config".into());
    live.stream.push_str("partial fix, still running");
    live.stop();
    live
}

/// The snapshot is the exchange the flush is about to wipe: question,
/// streamed answer, the card's notices and the stop verdict, in the
/// order the reader saw them, with no row ids to click (#3334).
#[test]
fn the_snapshot_carries_the_whole_stopped_exchange() {
    let live = live_stopped_mid_answer();
    let pending = stopped_snapshot(
        &live,
        vec!["Operation cancelled. Sending the 2 queued.".to_string()],
        uuid::Uuid::nil(),
    );
    assert_eq!(pending.question, "audit the repo config");
    assert_eq!(pending.answer, "partial fix, still running");
    let roles: Vec<&str> = pending
        .turn
        .blocks
        .iter()
        .map(|b| match b {
            Block::Msg { role, .. } => role.as_str(),
            _ => "?",
        })
        .collect();
    assert_eq!(
        roles,
        vec!["user", "assistant", "error", "turn_stopped"],
        "question, answer, notice, verdict: the order the reader watched"
    );
    assert!(pending.turn.blocks.iter().all(|b| match b {
        Block::Msg { message_id, .. } => message_id.is_none(),
        _ => true,
    }));
    assert_eq!(pending.turn.final_idx, Some(1));
    assert!(pending.turn.summary.stopped);
    assert_eq!(pending.turn.header.as_deref(), Some("\u{23f9} Stopped"));
}

/// The guard's whole matrix: nothing landed yet, question landed with an
/// empty answer row, both landed, and a turn that never streamed.
#[test]
fn the_guard_demands_the_question_and_the_answer_text() {
    let session = uuid::Uuid::nil();
    let question = Message::new(
        session,
        "user".to_string(),
        "audit the repo config".into(),
        1,
    );
    let empty_answer = Message::new(session, "assistant".to_string(), String::new(), 2);
    let answer = Message::new(
        session,
        "assistant".to_string(),
        "partial fix, still running".into(),
        3,
    );
    assert!(
        !stopped_exchange_landed(&[], "audit the repo config", "partial fix"),
        "no rows, no landing"
    );
    assert!(
        !stopped_exchange_landed(
            std::slice::from_ref(&question),
            "audit the repo config",
            "partial fix"
        ),
        "the question alone is not the exchange"
    );
    assert!(
        !stopped_exchange_landed(
            &[question.clone(), empty_answer],
            "audit the repo config",
            "partial fix"
        ),
        "an answer row still empty is the race the stopgap exists for"
    );
    assert!(
        stopped_exchange_landed(
            &[question.clone(), answer],
            "audit the repo config",
            "partial fix"
        ),
        "question and answer text in the rows: the ledger holds it"
    );
    assert!(
        !stopped_exchange_landed(&[], "audit the repo config", ""),
        "an empty read retires nothing: the stopgap is the only copy"
    );
    assert!(
        stopped_exchange_landed(&[question], "audit the repo config", ""),
        "nothing streamed means nothing to wait for, the question row is enough"
    );
}

/// A partial read keeps the stopgap AND steps the rows' copy aside, so
/// the question cannot draw twice; a read that holds the whole exchange
/// retires the stopgap in the rows' favour.
#[test]
fn the_guard_strips_the_partial_copy_and_retires_when_landed() {
    let session = uuid::Uuid::nil();
    let live = live_stopped_mid_answer();
    let mut pending = Some(stopped_snapshot(&live, Vec::new(), session));
    let partial = vec![
        Message::new(
            session,
            "user".to_string(),
            "audit the repo config".into(),
            1,
        ),
        Message::new(session, "assistant".to_string(), String::new(), 2),
    ];
    let (hidden, mut turns) = turns_with_origins(
        &partial,
        partial.len() as i64,
        &HashMap::new(),
        &HashMap::new(),
    );
    assert_eq!(turns.len(), 1, "the rows built the partial copy");
    apply_pending_stopped(&mut turns, &mut pending, Some(session), &partial);
    assert!(
        pending.is_some(),
        "the answer's fill is still in flight, the stopgap stays"
    );
    assert!(
        turns.is_empty(),
        "the rows' question stepped aside: one exchange, drawn once"
    );
    assert_eq!(hidden, 0);

    let full = vec![
        Message::new(
            session,
            "user".to_string(),
            "audit the repo config".into(),
            1,
        ),
        Message::new(
            session,
            "assistant".to_string(),
            "partial fix, still running".into(),
            2,
        ),
    ];
    let (_, mut turns) =
        turns_with_origins(&full, full.len() as i64, &HashMap::new(), &HashMap::new());
    apply_pending_stopped(&mut turns, &mut pending, Some(session), &full);
    assert!(pending.is_none(), "the rows hold it, the stopgap retires");
    assert_eq!(turns.len(), 1, "the DB copy draws from here on");

    // A stopgap parked for another conversation is nobody else's business.
    let mut pending = Some(stopped_snapshot(&live, Vec::new(), session));
    let (_, mut turns) =
        turns_with_origins(&full, full.len() as i64, &HashMap::new(), &HashMap::new());
    apply_pending_stopped(&mut turns, &mut pending, Some(uuid::Uuid::max()), &full);
    assert!(pending.is_some(), "a switch away only parks it");
    assert_eq!(turns.len(), 1, "the parked conversation is untouched");
}
