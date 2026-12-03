//! A waiting tool approval is asked again of a surface that comes back
//! (#3249, part of #3210).
//!
//! The hub holds an [`Event::ApprovalRequested`] for as long as its turn
//! waits. A subscriber that opens the session in that window gets it first,
//! stamped with the wait that is left, not the whole timeout. It is never
//! replayed to a subscriber that already saw it live, never once it is
//! settled or its wait ran out, and never on another session.

use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;

use crate::a2a::handler::gui_stream::{Hub, Subscription};
use crate::remote::events::Event;

/// The events already waiting for `sub`, without waiting for more.
async fn drain(sub: &mut Subscription) -> Vec<Event> {
    let mut out = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout(Duration::from_millis(50), sub.next()).await {
        out.push(event);
    }
    out
}

fn asking(session_id: Uuid, request_id: Uuid) -> Event {
    Event::ApprovalRequested {
        session_id,
        request_id,
        tool_name: "bash".into(),
        tool_description: "run a command".into(),
        tool_input: serde_json::json!({"command": "pwd"}),
        capabilities: Vec::new(),
        expires_in_ms: 0,
    }
}

/// `(request_id, expires_in_ms)` of every approval request in `events`.
fn requests(events: &[Event]) -> Vec<(Uuid, u64)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::ApprovalRequested {
                request_id,
                expires_in_ms,
                ..
            } => Some((*request_id, *expires_in_ms)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_live_subscriber_gets_the_request_with_the_whole_wait() {
    let hub = Arc::new(Hub::default());
    let (session, request) = (Uuid::new_v4(), Uuid::new_v4());
    let mut sub = hub.subscribe(session);
    assert_eq!(
        hub.publish_waiting(&asking(session, request), Duration::from_secs(300)),
        1
    );
    assert_eq!(requests(&drain(&mut sub).await), vec![(request, 300_000)]);
}

#[tokio::test]
async fn a_surface_that_opens_the_session_later_gets_the_request_with_the_remaining_wait() {
    let hub = Arc::new(Hub::default());
    let (session, request) = (Uuid::new_v4(), Uuid::new_v4());
    let first = hub.subscribe(session);
    hub.publish_waiting(&asking(session, request), Duration::from_secs(300));
    drop(first);

    // Long enough that the remaining wait is measurably less than the whole.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let mut later = hub.subscribe(session);
    let seen = requests(&drain(&mut later).await);
    assert_eq!(seen.len(), 1, "the waiting request was not replayed");
    let (id, left) = seen[0];
    assert_eq!(id, request);
    assert!(
        left > 0 && left < 300_000,
        "the replay must carry the remaining wait, not the full timeout: {left}ms"
    );
}

#[tokio::test]
async fn a_subscriber_that_saw_the_request_live_is_not_asked_twice() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let mut sub = hub.subscribe(session);
    hub.publish_waiting(&asking(session, Uuid::new_v4()), Duration::from_secs(300));
    assert_eq!(requests(&drain(&mut sub).await).len(), 1);
}

#[tokio::test]
async fn an_answered_request_is_not_replayed() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let (settled, open) = (Uuid::new_v4(), Uuid::new_v4());
    hub.publish_waiting(&asking(session, settled), Duration::from_secs(300));
    hub.publish_waiting(&asking(session, open), Duration::from_secs(300));
    hub.settled(settled);
    assert!(!hub.is_waiting(settled));

    let ids: Vec<Uuid> = requests(&drain(&mut hub.subscribe(session)).await)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, vec![open], "only the open request comes back");
}

#[tokio::test]
async fn an_expired_request_is_not_replayed() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    hub.publish_waiting(&asking(session, Uuid::new_v4()), Duration::ZERO);
    assert!(drain(&mut hub.subscribe(session)).await.is_empty());
}

#[tokio::test]
async fn a_waiting_request_never_reaches_another_session() {
    let hub = Arc::new(Hub::default());
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let mut live_b = hub.subscribe(b);
    hub.publish_waiting(&asking(a, Uuid::new_v4()), Duration::from_secs(300));
    assert!(
        drain(&mut live_b).await.is_empty(),
        "b saw a's request live"
    );
    drop(live_b);
    assert!(
        drain(&mut hub.subscribe(b)).await.is_empty(),
        "b was replayed a's request"
    );
}

#[tokio::test]
async fn several_waiting_requests_replay_oldest_deadline_first() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let (soon, later) = (Uuid::new_v4(), Uuid::new_v4());
    hub.publish_waiting(&asking(session, later), Duration::from_secs(300));
    hub.publish_waiting(&asking(session, soon), Duration::from_secs(60));
    let ids: Vec<Uuid> = requests(&drain(&mut hub.subscribe(session)).await)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, vec![soon, later]);
}
