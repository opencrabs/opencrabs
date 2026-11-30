//! A remote crab's sessions, read through A2A, are the same rows the host
//! reads locally (#3244, part of #3210).
//!
//! `session/list` and `session/transcript` are served by
//! `a2a::handler::sessions` and decoded by `remote::instance_client`. The two
//! sides are written by hand on purpose: the wire carries only what the rail
//! draws, so a peer never reads columns like the session's cost or its channel
//! identity. What that costs is drift. A column added to `Message` and to
//! `RemoteMessage` but not to the emitter (or the parser) is a remote card that
//! silently paints less than the local one, and nothing fails.
//!
//! These tests drive the real dispatch over an in-memory database and compare
//! field by field against the rows the local services return. The comparisons
//! destructure `RemoteSession` and `RemoteMessage` exhaustively, so a field
//! added to either struct does not compile here until someone states what it
//! must equal locally.

use crate::a2a::handler::{dispatch, new_cancel_store, new_task_store};
use crate::a2a::test_helpers::helpers;
use crate::a2a::types::JsonRpcRequest;
use crate::db::models::{Message, Session};
use crate::remote::instance_client::{
    RemoteMessage, RemoteSession, parse_sessions, parse_transcript,
};
use crate::services::{MessageService, ServiceContext, SessionService};

async fn call(ctx: &ServiceContext, method: &str, params: serde_json::Value) -> serde_json::Value {
    let req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        method: method.to_string(),
        params,
        id: serde_json::json!(1),
    };
    let agent = helpers::placeholder_agent_service().await;
    let resp = dispatch(
        req,
        new_task_store(),
        new_cancel_store(),
        agent,
        ctx.clone(),
    )
    .await;
    assert!(resp.error.is_none(), "{method} failed: {:?}", resp.error);
    resp.result.expect("a successful call carries a result")
}

/// A session with one plain user row and one assistant row that measured
/// everything a settled turn measures, so every optional column is non-empty
/// and a column the wire drops shows up as a mismatch, not as two `None`s.
async fn seeded(ctx: &ServiceContext) -> (Session, Vec<Message>) {
    let sessions = SessionService::new(ctx.clone());
    let session = sessions
        .create_session(Some("parity, ação".to_string()))
        .await
        .expect("session");

    let messages = MessageService::new(ctx.clone());
    messages
        .create_message(session.id, "user".to_string(), "olá 🦀".to_string())
        .await
        .expect("user row");
    let mut answer = messages
        .create_message(session.id, "assistant".to_string(), String::new())
        .await
        .expect("assistant row");
    answer.content = "resposta".to_string();
    answer.thinking = Some("pensei".to_string());
    answer.input_tokens = Some(1234);
    answer.duration_secs = Some(7);
    answer.ctx_window = Some(200_000);
    answer.tokens_per_sec = Some(42.5);
    answer.tool_calls = Some(3);
    messages.update_message(&answer).await.expect("settle");
    messages
        .create_continuation_message(session.id, "user".to_string(), "e mais".to_string())
        .await
        .expect("continuation row");

    let session = sessions
        .get_session(session.id)
        .await
        .expect("read back")
        .expect("exists");
    let rows = messages
        .list_messages_for_session(session.id)
        .await
        .expect("rows");
    (session, rows)
}

fn assert_session_matches(remote: &RemoteSession, local: &Session) {
    let RemoteSession {
        id,
        title,
        updated_at,
        created_at,
        model,
    } = remote;
    assert_eq!(id, &local.id.to_string());
    assert_eq!(Some(title.as_str()), local.title.as_deref());
    assert_eq!(*updated_at, local.updated_at.timestamp());
    assert_eq!(*created_at, local.created_at.timestamp());
    assert_eq!(model, &local.model);
}

fn assert_message_matches(remote: &RemoteMessage, local: &Message) {
    let RemoteMessage {
        id,
        role,
        content,
        created_at,
        thinking,
        tool_calls,
        duration_secs,
        ctx_window,
        tokens_per_sec,
        input_tokens,
        continuation,
    } = remote;
    assert_eq!(id, &local.id.to_string());
    assert_eq!(role, &local.role);
    assert_eq!(content, &local.content);
    assert_eq!(*created_at, local.created_at.timestamp());
    assert_eq!(thinking, &local.thinking);
    assert_eq!(tool_calls, &local.tool_calls);
    assert_eq!(duration_secs, &local.duration_secs);
    assert_eq!(ctx_window, &local.ctx_window);
    assert_eq!(tokens_per_sec, &local.tokens_per_sec);
    assert_eq!(input_tokens, &local.input_tokens);
    assert_eq!(*continuation, local.continuation);
}

#[tokio::test]
async fn session_list_over_a2a_matches_the_local_session() {
    let ctx = helpers::placeholder_service_context().await;
    let (session, _) = seeded(&ctx).await;

    let result = call(&ctx, "session/list", serde_json::json!({})).await;
    let remote = parse_sessions(&result).expect("parse");

    assert_eq!(remote.len(), 1, "one session seeded, one listed");
    assert_session_matches(&remote[0], &session);
}

#[tokio::test]
async fn transcript_over_a2a_matches_the_local_rows_field_by_field() {
    let ctx = helpers::placeholder_service_context().await;
    let (session, local) = seeded(&ctx).await;
    assert_eq!(local.len(), 3, "the seed wrote three rows");

    let result = call(
        &ctx,
        "session/transcript",
        serde_json::json!({ "sessionId": session.id.to_string() }),
    )
    .await;
    let remote = parse_transcript(&result).expect("parse");

    assert_eq!(Some(remote.title.as_str()), session.title.as_deref());
    assert_eq!(remote.messages.len(), local.len());
    for (r, l) in remote.messages.iter().zip(&local) {
        assert_message_matches(r, l);
    }
    // The seed is only a guard if it really measured something: a parity of
    // two empty columns proves nothing about the emitter.
    let settled = &remote.messages[1];
    assert!(settled.thinking.is_some() && settled.tool_calls.is_some());
    assert!(remote.messages[2].continuation);
}

#[tokio::test]
async fn transcript_page_keeps_the_newest_rows_in_local_order() {
    let ctx = helpers::placeholder_service_context().await;
    let (session, local) = seeded(&ctx).await;

    let result = call(
        &ctx,
        "session/transcript",
        serde_json::json!({ "sessionId": session.id.to_string(), "limit": 2 }),
    )
    .await;
    let remote = parse_transcript(&result).expect("parse");

    assert_eq!(remote.messages.len(), 2);
    for (r, l) in remote.messages.iter().zip(&local[1..]) {
        assert_message_matches(r, l);
    }
}
