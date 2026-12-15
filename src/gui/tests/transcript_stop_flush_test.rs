//! The stopgap that holds a stopped exchange until the settle read (#3334).
//!
//! Esc on a live turn stops it and lands the queue in the same frame, but
//! the rows' ledger copy can still be a frame behind: the snapshot carries
//! the exchange until a reload proves the rows hold it. A split leaf stopped
//! without a queue waits on its own marker the same way (#3444).

use crate::transcript::{
    Block, LiveTurn, StoppedWait, Turn, apply_pending_stopped, stop_marker_landed,
    stopped_exchange_landed, stopped_snapshot, turns_with_origins,
};
use opencrabs::db::models::Message;
use opencrabs::services::message::TURN_STOPPED_ROLE;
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

/// The wait a stopped pane arms, as the settle arms it (#3444): the card's
/// question and the second it was sent, with no read matched yet.
fn stopped_wait(question: &str) -> StoppedWait {
    StoppedWait {
        question: question.to_string(),
        sent_at: Some(chrono::Local::now()),
        landed: false,
        deadline: std::time::Instant::now(),
    }
}

fn row(session: uuid::Uuid, role: &str, content: &str, sequence: i32) -> Message {
    Message::new(session, role.to_string(), content.to_string(), sequence)
}

/// The rows built the way a pane's reload builds them.
fn built(rows: &[Message]) -> Vec<Turn> {
    turns_with_origins(rows, rows.len() as i64, &HashMap::new(), &HashMap::new()).1
}

/// #3444: a stopped pane's wait ends when its marker row is in the ledger.
///
/// The marker is written on its own thread and the settle's read could run
/// before it, so the turn built without its verdict and the stop vanished
/// from the screen. The wait reads the rows again until the newest turn
/// carrying the waited question says Stopped.
#[test]
fn the_wait_ends_when_its_marker_row_is_in_the_ledger() {
    let session = uuid::Uuid::nil();
    let wait = stopped_wait("audit the repo config");
    assert!(
        !stop_marker_landed(&built(&[]), &wait),
        "no rows: the question itself has not been written yet"
    );
    let question = row(session, "user", "audit the repo config", 1);
    let answer = row(session, "assistant", "partial fix, still running", 2);
    let marker = row(session, TURN_STOPPED_ROLE, "Stopped.", 3);
    let no_marker = built(&[question.clone(), answer.clone()]);
    assert_eq!(no_marker.len(), 1, "the rows built the stopped turn");
    assert!(
        !stop_marker_landed(&no_marker, &wait),
        "question and answer without the marker: the turn still reads as finished"
    );
    let landed = built(&[question, answer, marker]);
    assert!(
        stop_marker_landed(&landed, &wait),
        "the marker sits under the waited turn"
    );
}

/// #3444: the marker of another turn never ends the wait.
///
/// The same question asked once before, and that turn stopped too; a turn
/// sent after the stop; a later turn carrying a marker of its own. Each
/// marker belongs to its own exchange, and a wait that read any of them as
/// its own would clear the card while the ledger still said Finished.
#[test]
fn another_turns_marker_does_not_end_the_wait() {
    let session = uuid::Uuid::nil();
    let wait = stopped_wait("audit the repo config");
    let question = row(session, "user", "audit the repo config", 1);
    let answer = row(session, "assistant", "partial fix, still running", 2);
    let marker = row(session, TURN_STOPPED_ROLE, "Stopped.", 3);

    // Asked twice. The newest turn is the waited one and its marker has not
    // landed: the earlier copy's marker is no substitute.
    let twice = built(&[
        question.clone(),
        answer.clone(),
        marker.clone(),
        question.clone(),
        answer.clone(),
    ]);
    assert_eq!(twice.len(), 2, "the rows built two turns");
    assert!(
        !stop_marker_landed(&twice, &wait),
        "the marker of the earlier exchange stays with that exchange"
    );

    // The waited turn landed whole and the next one was already sent: the
    // marker under the older turn is still the proof.
    let moved_on = built(&[
        question.clone(),
        answer.clone(),
        marker.clone(),
        row(session, "user", "and the tests?", 4),
        row(session, "assistant", "green", 5),
    ]);
    assert!(
        stop_marker_landed(&moved_on, &wait),
        "a newer turn does not hide the marker that landed"
    );

    // The later turn carries a marker and the waited one does not.
    let wrong_marker = built(&[
        question.clone(),
        answer.clone(),
        row(session, "user", "and the tests?", 4),
        row(session, "assistant", "green", 5),
        marker.clone(),
    ]);
    assert!(
        !stop_marker_landed(&wrong_marker, &wait),
        "a marker under a later turn says nothing about the stopped one"
    );

    // Only the earlier turn is in the rows, a minute before the card sent.
    let mut old_question = question;
    old_question.created_at = chrono::Utc::now() - chrono::TimeDelta::minutes(1);
    let earlier = [old_question, answer, marker];
    let old = built(&earlier);
    assert_eq!(old.len(), 1, "the rows built the earlier turn");
    assert!(
        !stop_marker_landed(&old, &wait),
        "the waited turn is not in the rows: its second does not match"
    );
    // A card whose question a read already matched trusts the text alone,
    // the rule the live card keeps (#2705).
    let mut identified = stopped_wait("audit the repo config");
    identified.landed = true;
    assert!(
        stop_marker_landed(&old, &identified),
        "once identified, the seconds are optional"
    );
}
