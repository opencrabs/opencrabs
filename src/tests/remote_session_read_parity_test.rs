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
use crate::db::repository::SessionRepository;
use crate::remote::instance_client::{
    RemoteFacts, RemoteMessage, RemoteSession, RemoteTopicState, parse_facts, parse_sessions,
    parse_topic_state, parse_transcript,
};
use crate::services::{MessageService, ServiceContext, SessionService};
use uuid::Uuid;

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
        true,
        crate::remote::pairing::Selection::All,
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

/// `parent` is the row's parent as the ledger's `topic_parents()` names it,
/// and `pinned` whether the favorites sidecar holds it: `Session` carries
/// neither column, so the caller states them.
fn assert_session_matches(
    remote: &RemoteSession,
    local: &Session,
    parent: Option<Uuid>,
    pinned: bool,
) {
    let RemoteSession {
        id,
        title,
        updated_at,
        created_at,
        model,
        parent_id,
        pinned: remote_pinned,
        project_id,
    } = remote;
    assert_eq!(id, &local.id.to_string());
    assert_eq!(Some(title.as_str()), local.title.as_deref());
    assert_eq!(*updated_at, local.updated_at.timestamp());
    assert_eq!(*created_at, local.created_at.timestamp());
    assert_eq!(model, &local.model);
    assert_eq!(parent_id, &parent.map(|p| p.to_string()));
    assert_eq!(*remote_pinned, pinned);
    assert_eq!(project_id, &local.project_id.map(|p| p.to_string()));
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
        // Not a column of the row: the chips are compared beside the rows by
        // `crab_source_parity_test` (#3367).
        reactions: _,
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
    assert_session_matches(&remote[0], &session, None, false);
}

/// Every `session/list` row says whether the host has it pinned and which
/// project holds it (#3409), so a paired window's rail draws the host's pin
/// and its Pin / Unpin reads what the host stored, not this machine's sidecar.
#[tokio::test]
async fn session_list_over_a2a_carries_each_rows_pin_and_project() {
    let ctx = helpers::placeholder_service_context().await;
    let (pinned, _) = seeded(&ctx).await;
    let (plain, _) = seeded(&ctx).await;
    SessionService::new(ctx.clone())
        .set_favorite(pinned.id, true)
        .await
        .expect("pin");
    let project = crate::db::models::Project::new("organizer".to_string(), None);
    let projects = crate::db::repository::ProjectRepository::new(ctx.pool());
    projects.create(&project).await.expect("project");
    projects
        .assign_session(pinned.id, project.id)
        .await
        .expect("assign");

    let result = call(&ctx, "session/list", serde_json::json!({})).await;
    let rows = result["sessions"].as_array().expect("sessions array");
    let row = |id: Uuid| {
        rows.iter()
            .find(|r| r["id"] == id.to_string())
            .expect("the row is listed")
            .clone()
    };
    assert_eq!(row(pinned.id)["pinned"], true);
    assert_eq!(row(pinned.id)["projectId"], project.id.to_string());
    assert_eq!(row(plain.id)["pinned"], false);
    assert!(
        row(plain.id)
            .get("projectId")
            .is_some_and(serde_json::Value::is_null),
        "a row in no project says null, not nothing"
    );

    let remote = parse_sessions(&result).expect("parse");
    let by_id = |id: Uuid| {
        remote
            .iter()
            .find(|r| r.id == id.to_string())
            .expect("parsed")
    };
    // Read back after the writes: the assignment is a column of the row.
    let sessions = SessionService::new(ctx.clone());
    let pinned_row = sessions
        .get_session(pinned.id)
        .await
        .expect("read")
        .expect("exists");
    let plain_row = sessions
        .get_session(plain.id)
        .await
        .expect("read")
        .expect("exists");
    assert_eq!(pinned_row.project_id, Some(project.id));
    assert_session_matches(by_id(pinned.id), &pinned_row, None, true);
    assert_session_matches(by_id(plain.id), &plain_row, None, false);
}

/// Every `session/list` row names its parent, null for a top-level chat
/// (#3393). The rail groups a topic under its parent (#2701); without the key
/// a paired window painted every topic as one more loose row.
#[tokio::test]
async fn session_list_over_a2a_names_each_rows_parent() {
    let ctx = helpers::placeholder_service_context().await;
    let (parent, _) = seeded(&ctx).await;
    let (child, _) = seeded(&ctx).await;
    SessionRepository::new(ctx.pool())
        .attach_topic(child.id, parent.id)
        .await
        .expect("attach");

    let result = call(&ctx, "session/list", serde_json::json!({})).await;
    let rows = result["sessions"].as_array().expect("sessions array");
    let row = |id: Uuid| {
        rows.iter()
            .find(|r| r["id"] == id.to_string())
            .expect("the row is listed")
            .clone()
    };
    assert_eq!(row(child.id)["parentId"], parent.id.to_string());
    let top = row(parent.id);
    assert!(
        top.get("parentId").is_some_and(serde_json::Value::is_null),
        "a top-level chat says null, not nothing: {top}"
    );

    let remote = parse_sessions(&result).expect("parse");
    let by_id = |id: Uuid| {
        remote
            .iter()
            .find(|r| r.id == id.to_string())
            .expect("parsed")
    };
    let topics = SessionRepository::new(ctx.pool())
        .topic_parents()
        .await
        .expect("topic parents");
    assert_eq!(topics, vec![(child.id, parent.id)]);
    // The local row is read back after the attach, which bumps no column the
    // wire carries, but read it anyway so the comparison is to the ledger.
    let sessions = SessionService::new(ctx.clone());
    let child_row = sessions
        .get_session(child.id)
        .await
        .expect("read")
        .expect("exists");
    let parent_row = sessions
        .get_session(parent.id)
        .await
        .expect("read")
        .expect("exists");
    assert_session_matches(by_id(child.id), &child_row, Some(parent.id), false);
    assert_session_matches(by_id(parent.id), &parent_row, None, false);
}

/// A paired crab's View info (#3410): `session/topic-info` answers the panel
/// the window's own info reads, through the same `SessionService::topic_info`,
/// and a session the host does not have answers no panel, as the local read
/// does.
#[tokio::test]
async fn topic_info_over_a2a_matches_the_local_panel() {
    let ctx = helpers::placeholder_service_context().await;
    let (parent, _) = seeded(&ctx).await;
    let (child, _) = seeded(&ctx).await;
    SessionRepository::new(ctx.pool())
        .attach_topic(child.id, parent.id)
        .await
        .expect("attach");
    let sessions = SessionService::new(ctx.clone());

    for id in [child.id, parent.id] {
        let result = call(
            &ctx,
            "session/topic-info",
            serde_json::json!({ "sessionId": id.to_string() }),
        )
        .await;
        let remote: Option<crate::services::session::TopicInfo> =
            serde_json::from_value(result["info"].clone()).expect("decodes");
        let local = sessions.topic_info(id).await.expect("local info");
        assert_eq!(remote, local, "{id}");
    }
    let info = sessions
        .topic_info(child.id)
        .await
        .expect("info")
        .expect("the topic exists");
    assert_eq!(info.id, child.id);
    assert_eq!(info.parent_title, parent.title);
    assert_eq!(info.messages, 3, "the seeded rows are counted");

    let ghost = call(
        &ctx,
        "session/topic-info",
        serde_json::json!({ "sessionId": Uuid::new_v4().to_string() }),
    )
    .await;
    assert!(
        ghost.get("info").is_some_and(serde_json::Value::is_null),
        "no session, no panel: {ghost}"
    );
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

/// `session/facts` (#3313): the footer and the model chip of a remote panel can
/// only name the CRAB's directory, branch, window and pair. Read from the
/// window's own bridge they named this machine under a remote conversation.
///
/// The comparison is against the host's own services, and the destructuring is
/// exhaustive: a field added to `RemoteFacts` without an emitter behind it stops
/// compiling here.
#[tokio::test]
async fn facts_over_a2a_are_the_hosts_own_session_numbers() {
    let ctx = helpers::placeholder_service_context().await;
    let (session, _) = seeded(&ctx).await;

    let result = call(
        &ctx,
        "session/facts",
        serde_json::json!({ "sessionId": session.id.to_string() }),
    )
    .await;
    let facts = parse_facts(&result).expect("parse");

    // The wire names every key the client reads, so an emitter that drops one
    // fails here rather than silently decoding to `None`.
    for key in [
        "sessionId",
        "workingDirectory",
        "branch",
        "contextWindow",
        "provider",
        "model",
        "tokenCount",
    ] {
        assert!(
            result.get(key).is_some(),
            "session/facts carried no {key:?}"
        );
    }
    assert_eq!(result["sessionId"], session.id.to_string());

    // The other side of the parity: what the host's own services say about the
    // session. A footer reading these fields then names the crab's checkout and
    // the crab's pair, which is what #3313 asked for.
    let agent = helpers::placeholder_agent_service().await;
    let (want_provider, want_model) = agent.provider_pair_for_session(session.id);
    let want_window = agent.context_limit_for_session(session.id);
    let want_dir = agent.get_working_directory_for_session(session.id);

    let RemoteFacts {
        working_directory,
        branch,
        context_window,
        provider,
        model,
        token_count,
    } = &facts;
    assert_eq!(working_directory, &want_dir.display().to_string());
    assert_eq!(
        branch,
        &crate::utils::git_branch::current_branch(&want_dir),
        "the branch belongs to the directory the host just named"
    );
    assert_eq!(*context_window, Some(want_window));
    assert_eq!(provider.as_deref(), Some(want_provider.as_str()));
    assert_eq!(model.as_deref(), Some(want_model.as_str()));
    assert_eq!(
        *token_count,
        u64::try_from(session.token_count).ok(),
        "the count is the session row's, not this window's last turn"
    );
}

/// A host on an older build answers with a body that carries none of these
/// keys (or the call fails outright). Either way the client must land on
/// "nothing measured" instead of inventing a directory or a window.
#[tokio::test]
async fn facts_from_an_older_crab_decode_to_unknown() {
    let empty = parse_facts(&serde_json::json!({})).expect("a blank body is not an error");
    assert_eq!(empty, RemoteFacts::unknown());
}

/// The rail's tree, read over A2A, is the tree the host groups by (#3317).
///
/// The window used to read its own database after turning topics on, so a
/// paired crab answered with this machine's flags: the topic it had just
/// enabled came back off, and the prompt that waited on the flag was dropped.
/// `session/topics` is the missing read. This compares it against the same
/// repository calls the local rail makes.
#[tokio::test]
async fn session_topics_over_a2a_matches_the_local_repository() {
    let ctx = helpers::placeholder_service_context().await;
    let sessions = SessionService::new(ctx.clone());
    let parent = sessions
        .create_session(Some("parent, com topics".to_string()))
        .await
        .expect("parent");
    let child = sessions
        .create_topic(parent.id, "topic")
        .await
        .expect("topic");
    let plain = sessions
        .create_session(Some("sem topics".to_string()))
        .await
        .expect("plain");
    sessions
        .set_topics_enabled(parent.id, true)
        .await
        .expect("enable topics");

    let result = call(&ctx, "session/topics", serde_json::json!({})).await;
    let remote: RemoteTopicState = parse_topic_state(&result).expect("parse");

    let repo = SessionRepository::new(ctx.pool());
    let mut want_topics: Vec<Uuid> = repo.topic_enabled_ids().await.expect("local ids").clone();
    want_topics.sort();
    let mut got_topics = remote.topics.clone();
    got_topics.sort();
    assert_eq!(
        got_topics, want_topics,
        "the flags over the wire are the host's"
    );
    assert!(got_topics.contains(&parent.id));
    assert!(
        !got_topics.contains(&plain.id),
        "a session nobody enabled is not in the tree"
    );

    // One pair, and it points at the parent that owns the topic, not the other
    // way round: the rail groups children under parents, never the reverse.
    let local_parents = repo.topic_parents().await.expect("local pairs");
    assert_eq!(remote.parents, local_parents);
    assert_eq!(
        remote.parents[0],
        (child, parent.id),
        "the pair names the parent that owns the topic"
    );
}
