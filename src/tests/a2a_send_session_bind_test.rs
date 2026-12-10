//! A send names the host session it belongs to (#3375).
//!
//! `message/send` and `message/stream` bind a task to a session only through
//! `context_id`. A session born on the host never spoke A2A, so it has no
//! context; the client sent without one, the host minted a fresh context and,
//! with it, a fresh session. Every GUI send into `Topic1` opened `A2A: ...`
//! next to it, and the answer landed where the panel was not looking.
//!
//! The client now names the session in message metadata
//! (`opencrabs.sessionId`). When the context has no session yet, the host binds
//! the context to that session and runs the turn there. A session that does
//! not exist, or is archived, is refused and nothing is created. A send that
//! names no session behaves exactly as before.

use std::sync::Arc;
use std::time::Duration;

use crate::a2a::handler::stream::handle_stream_message;
use crate::a2a::handler::{TaskStore, handle_send_message, new_cancel_store, new_task_store};
use crate::a2a::persistence;
use crate::a2a::test_helpers::helpers;
use crate::a2a::types::{JsonRpcResponse, StreamEvent, TaskState};
use crate::brain::agent::service::AgentService;
use crate::brain::provider::PlaceholderProvider;
use crate::services::{ServiceContext, SessionService};
use uuid::Uuid;

/// How long a test waits for the background task to settle.
const PATIENCE: Duration = Duration::from_secs(10);

async fn agent_service(ctx: &ServiceContext) -> Arc<AgentService> {
    let provider = Arc::new(PlaceholderProvider);
    let config = crate::config::Config::default();
    Arc::new(AgentService::new(provider, ctx.clone(), &config).await)
}

/// A `message/send` body. `session` goes where the client puts it: message
/// metadata under `opencrabs.sessionId`.
fn params(context_id: Option<&str>, session: Option<&str>) -> serde_json::Value {
    let mut message = serde_json::json!({
        "role": "user",
        "parts": [{"text": "yo"}],
    });
    if let Some(ctx) = context_id {
        message["contextId"] = serde_json::json!(ctx);
    }
    if let Some(sid) = session {
        message["metadata"] = serde_json::json!({ "opencrabs.sessionId": sid });
    }
    serde_json::json!({ "message": message })
}

/// Every row in `sessions`, archived included: a send that forks a session
/// shows up here whatever state the fork ends in.
async fn session_rows(ctx: &ServiceContext) -> i64 {
    ctx.pool()
        .get()
        .await
        .unwrap()
        .interact(|conn| {
            conn.query_row("SELECT COUNT(*) FROM sessions", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .await
        .unwrap()
        .unwrap()
}

/// A session born on the host: created locally, never bound to a context.
async fn host_session(ctx: &ServiceContext) -> Uuid {
    SessionService::new(ctx.clone())
        .create_session(Some("Topic1".to_string()))
        .await
        .expect("host session")
        .id
}

fn task_id_of(resp: &JsonRpcResponse) -> String {
    resp.result
        .as_ref()
        .and_then(|r| r["id"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no task id in response: {:?}", resp.error))
}

fn context_of(resp: &JsonRpcResponse) -> String {
    resp.result
        .as_ref()
        .and_then(|r| r["contextId"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no context in response: {:?}", resp.error))
}

/// Wait for the background turn to leave `Working`, so the session it ran in
/// (or forked) is already written when the test counts rows.
async fn settle(store: &TaskStore, task_id: &str) {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let state = store
            .read()
            .await
            .get(task_id)
            .map(|t| t.status.state.clone());
        if let Some(state) = state
            && !matches!(state, TaskState::Working)
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task {task_id} never settled"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_send_naming_a_host_session_lands_in_it() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let topic = host_session(&ctx).await;
    assert_eq!(
        persistence::lookup_context_for_session(&ctx.pool(), topic).await,
        None,
        "precondition: a host-born session has no context"
    );
    let before = session_rows(&ctx).await;

    let sent = handle_send_message(
        serde_json::json!(1),
        params(None, Some(&topic.to_string())),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
        false,
    )
    .await;
    assert!(sent.error.is_none(), "send refused: {:?}", sent.error);
    let context = context_of(&sent);
    settle(&store, &task_id_of(&sent)).await;

    assert_eq!(
        persistence::lookup_session_for_context(&ctx.pool(), &context).await,
        Some(topic),
        "the context the host answered with is bound to the session named"
    );
    assert_eq!(
        persistence::lookup_context_for_session(&ctx.pool(), topic).await,
        Some(context),
        "the next transcript read hands the client this context back"
    );
    assert_eq!(
        session_rows(&ctx).await,
        before,
        "a send into an existing session must not open a new one"
    );
}

#[tokio::test]
async fn a_send_with_an_unknown_context_and_a_session_binds_that_context() {
    // The client may also carry a context the host has never seen (a stale
    // one, or one it minted): the session named still decides where it lands.
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let topic = host_session(&ctx).await;
    let before = session_rows(&ctx).await;

    let sent = handle_send_message(
        serde_json::json!(1),
        params(Some("ctx-fresh-3375"), Some(&topic.to_string())),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
        false,
    )
    .await;
    assert!(sent.error.is_none(), "send refused: {:?}", sent.error);
    assert_eq!(context_of(&sent), "ctx-fresh-3375");
    settle(&store, &task_id_of(&sent)).await;

    assert_eq!(
        persistence::lookup_session_for_context(&ctx.pool(), "ctx-fresh-3375").await,
        Some(topic)
    );
    assert_eq!(session_rows(&ctx).await, before);
}

#[tokio::test]
async fn a_bound_context_keeps_its_session_whatever_the_metadata_says() {
    // The session id only fills a context that has none. A context already
    // bound keeps answering into its own session: the metadata cannot move a
    // live conversation somewhere else.
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let bound = host_session(&ctx).await;
    let other = host_session(&ctx).await;
    persistence::save_context_session(&ctx.pool(), "ctx-bound-3375", bound).await;
    let before = session_rows(&ctx).await;

    let sent = handle_send_message(
        serde_json::json!(1),
        params(Some("ctx-bound-3375"), Some(&other.to_string())),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
        false,
    )
    .await;
    assert!(sent.error.is_none(), "send refused: {:?}", sent.error);
    settle(&store, &task_id_of(&sent)).await;

    assert_eq!(
        persistence::lookup_session_for_context(&ctx.pool(), "ctx-bound-3375").await,
        Some(bound)
    );
    assert_eq!(session_rows(&ctx).await, before);
}

#[tokio::test]
async fn a_send_naming_an_unknown_session_is_refused_and_creates_nothing() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let before = session_rows(&ctx).await;

    let sent = handle_send_message(
        serde_json::json!(1),
        params(Some("ctx-ghost-3375"), Some(&Uuid::new_v4().to_string())),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
        false,
    )
    .await;

    assert!(sent.error.is_some(), "an unknown session must be refused");
    assert!(sent.result.is_none());
    assert!(store.read().await.is_empty(), "no task for a refused send");
    // Give a stray background turn the time it would need to fork a session.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(session_rows(&ctx).await, before, "no session created");
    assert_eq!(
        persistence::lookup_session_for_context(&ctx.pool(), "ctx-ghost-3375").await,
        None
    );
}

#[tokio::test]
async fn a_send_naming_an_unreadable_session_id_is_refused() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let before = session_rows(&ctx).await;

    let sent = handle_send_message(
        serde_json::json!(1),
        params(None, Some("not-a-session")),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
        false,
    )
    .await;

    assert!(
        sent.error.is_some(),
        "a malformed session id must be refused"
    );
    assert!(store.read().await.is_empty());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(session_rows(&ctx).await, before);
}

#[tokio::test]
async fn a_send_naming_an_archived_session_is_refused_and_creates_nothing() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let topic = host_session(&ctx).await;
    SessionService::new(ctx.clone())
        .archive_session(topic)
        .await
        .expect("archive");
    let before = session_rows(&ctx).await;

    let sent = handle_send_message(
        serde_json::json!(1),
        params(Some("ctx-archived-3375"), Some(&topic.to_string())),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
        false,
    )
    .await;

    assert!(sent.error.is_some(), "an archived session must be refused");
    assert!(store.read().await.is_empty(), "no task for a refused send");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(session_rows(&ctx).await, before, "no session created");
    assert_eq!(
        persistence::lookup_session_for_context(&ctx.pool(), "ctx-archived-3375").await,
        None
    );
}

#[tokio::test]
async fn a_send_naming_no_session_still_opens_a_fresh_one() {
    // Today's behaviour, unchanged: no context, no session id, a new session.
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let topic = host_session(&ctx).await;
    let before = session_rows(&ctx).await;

    let sent = handle_send_message(
        serde_json::json!(1),
        params(None, None),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
        false,
    )
    .await;
    assert!(sent.error.is_none(), "send refused: {:?}", sent.error);
    let context = context_of(&sent);
    settle(&store, &task_id_of(&sent)).await;

    assert_eq!(session_rows(&ctx).await, before + 1, "one fresh session");
    let landed = persistence::lookup_session_for_context(&ctx.pool(), &context)
        .await
        .expect("the fresh context is bound");
    assert_ne!(landed, topic, "a send naming nothing never picks a session");
}

/// Drain a stream until its final status, so the turn has run.
async fn drain(mut rx: tokio::sync::mpsc::Receiver<StreamEvent>) -> Option<String> {
    let mut context = None;
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, rx.recv()).await {
            Ok(Some(StreamEvent::Task(task))) => context = task.context_id,
            Ok(Some(StreamEvent::StatusUpdate(update))) if update.is_final => return context,
            Ok(Some(_)) => {}
            Ok(None) => return context,
            Err(_) => panic!("stream never reached a final status"),
        }
    }
}

#[tokio::test]
async fn a_stream_naming_a_host_session_lands_in_it() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let topic = host_session(&ctx).await;
    let before = session_rows(&ctx).await;

    let (_, rx) = handle_stream_message(
        serde_json::json!(1),
        params(None, Some(&topic.to_string())),
        new_task_store(),
        new_cancel_store(),
        agent,
        ctx.clone(),
    )
    .await
    .unwrap_or_else(|e| panic!("stream refused: {:?}", e.error));
    let context = drain(rx).await.expect("the stream names its context");

    assert_eq!(
        persistence::lookup_session_for_context(&ctx.pool(), &context).await,
        Some(topic)
    );
    assert_eq!(session_rows(&ctx).await, before);
}

#[tokio::test]
async fn a_stream_naming_an_archived_session_is_refused_and_creates_nothing() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let topic = host_session(&ctx).await;
    SessionService::new(ctx.clone())
        .archive_session(topic)
        .await
        .expect("archive");
    let before = session_rows(&ctx).await;

    let refused = handle_stream_message(
        serde_json::json!(1),
        params(Some("ctx-stream-3375"), Some(&topic.to_string())),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
    )
    .await;

    assert!(refused.is_err(), "an archived session must be refused");
    assert!(
        store.read().await.is_empty(),
        "no task for a refused stream"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(session_rows(&ctx).await, before);
    assert_eq!(
        persistence::lookup_session_for_context(&ctx.pool(), "ctx-stream-3375").await,
        None
    );
}

#[tokio::test]
async fn a_stream_naming_an_unknown_session_is_refused() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = agent_service(&ctx).await;
    let store = new_task_store();
    let before = session_rows(&ctx).await;

    let refused = handle_stream_message(
        serde_json::json!(1),
        params(None, Some(&Uuid::new_v4().to_string())),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx.clone(),
    )
    .await;

    assert!(refused.is_err(), "an unknown session must be refused");
    assert!(store.read().await.is_empty());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(session_rows(&ctx).await, before);
}
