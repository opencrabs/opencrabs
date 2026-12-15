//! Session writes over A2A, behind `a2a:manage` (#3248, part of #3210).
//!
//! Two promises, tested apart:
//!
//! - The gate. Every write is refused to a credential without `a2a:manage`
//!   (a paired `read,send` token, the default `opencrabs connect` mints, and
//!   the keyless loopback posture), and the ledger is left as it was. The same
//!   write goes through for a token that carries `manage`. Driven through the
//!   real router, so the scope check in `a2a::server` is the one under test.
//!   `session/create` is the one write behind `a2a:send` instead (#3396).
//! - Parity. A write over A2A leaves the ledger exactly as the local service
//!   call for the same action does. Each test runs the action twice, once
//!   through `dispatch` and once through `SessionService`, on two fresh
//!   databases seeded alike, and compares the rows field by field. The row
//!   comparison destructures `Session` exhaustively, so a column added to it
//!   does not compile here until someone says what it must equal.

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;
use uuid::Uuid;

use crate::a2a::handler::{self, dispatch, new_cancel_store, new_task_store};
use crate::a2a::pairing_http::new_pair_hits;
use crate::a2a::server::{A2aState, build_router};
use crate::a2a::test_helpers::helpers;
use crate::a2a::types::{JsonRpcRequest, JsonRpcResponse, error_codes};
use crate::brain::agent::service::AgentService;
use crate::db::models::Session;
use crate::db::repository::SessionRepository;
use crate::remote::pairing::PairingStore;
use crate::remote::scopes::{SCOPE_MANAGE, SCOPE_READ, SCOPE_SEND};
use crate::services::{MessageService, ServiceContext, SessionService};

/// Every method this slice adds. The gate tests walk all of them, so a write
/// added to the dispatcher without a scope shows up here as a pass-through.
///
/// `session/create` is not one of them (#3396): it rides `a2a:send`, and its
/// own gate tests are below the manage ones.
const WRITE_METHODS: &[&str] = &[
    "session/rename",
    "session/delete",
    "session/topic-create",
    "session/topic-attach",
    "session/topics-set",
    "session/topics-merge",
    // #3376: a topic's parent and a session's icon, the two rail verbs the
    // host had no write for.
    "session/move",
    "session/icon",
    // #3409: the rail's Pin on a paired crab's row, the sidecar the host's
    // own rail reads.
    "session/pin",
    // #3410: Close topic on a paired crab's strip, the flag the host's own
    // strip dims by and its send guard reads.
    "session/close",
];

// ── helpers ────────────────────────────────────────────────────────────────

async fn dispatch_with(
    ctx: &ServiceContext,
    agent: &Arc<AgentService>,
    method: &str,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        method: method.to_string(),
        params,
        id: serde_json::json!(1),
    };
    dispatch(
        req,
        new_task_store(),
        new_cancel_store(),
        Arc::clone(agent),
        ctx.clone(),
        true,
        crate::remote::pairing::Selection::All,
    )
    .await
}

/// Dispatch and insist on success.
async fn write(
    ctx: &ServiceContext,
    agent: &Arc<AgentService>,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    let resp = dispatch_with(ctx, agent, method, params).await;
    assert!(resp.error.is_none(), "{method} failed: {:?}", resp.error);
    resp.result.expect("a successful call carries a result")
}

fn error_code(resp: &JsonRpcResponse) -> Option<i64> {
    resp.error.as_ref().map(|e| e.code)
}

async fn row(ctx: &ServiceContext, id: Uuid) -> Session {
    SessionService::new(ctx.clone())
        .get_session(id)
        .await
        .expect("read")
        .expect("the row exists")
}

/// Everything about a row a write may change, minus what is unique to one
/// database (the id) or to the second it ran in (the timestamps, compared on
/// their own where a test cares). Destructured exhaustively on purpose.
#[derive(Debug, PartialEq)]
struct Shape {
    title: Option<String>,
    model: Option<String>,
    provider_name: Option<String>,
    archived: bool,
    token_count: i64,
    total_cost: f64,
    working_directory: Option<String>,
    auto_title_attempted: bool,
    project_id: Option<Uuid>,
    channel_chat_key: Option<String>,
    title_source: crate::db::models::TitleSource,
    /// Whether the row is a topic: its parent's id differs per database.
    is_topic: bool,
    topics_enabled: bool,
    /// The row's own icon, root or topic (#3376).
    icon: Option<String>,
    /// Whether the row is pinned in the favorites sidecar (#3409).
    pinned: bool,
    /// Whether the row is closed (#3410).
    closed: bool,
    messages: usize,
}

async fn shape(ctx: &ServiceContext, id: Uuid) -> Shape {
    let Session {
        id: _,
        title,
        model,
        provider_name,
        created_at: _,
        updated_at: _,
        archived_at,
        token_count,
        total_cost,
        working_directory,
        auto_title_attempted,
        project_id,
        channel_chat_key,
        title_source,
    } = row(ctx, id).await;
    let repo = SessionRepository::new(ctx.pool());
    let is_topic = repo.find_parent_id(id).await.expect("parent").is_some();
    let topics_enabled = repo
        .topic_enabled_ids()
        .await
        .expect("topics flag")
        .contains(&id);
    let icon = repo
        .topic_icons()
        .await
        .expect("icons")
        .into_iter()
        .find(|(row, _)| *row == id)
        .map(|(_, icon)| icon);
    let pinned = SessionService::new(ctx.clone())
        .session_favorites()
        .await
        .expect("favorites")
        .contains(&id.to_string());
    let closed = repo.closed_ids().await.expect("closed").contains(&id);
    let messages = MessageService::new(ctx.clone())
        .list_messages_for_session(id)
        .await
        .expect("messages")
        .len();
    Shape {
        title,
        model,
        provider_name,
        archived: archived_at.is_some(),
        token_count,
        total_cost,
        working_directory,
        auto_title_attempted,
        project_id,
        channel_chat_key,
        title_source,
        is_topic,
        topics_enabled,
        icon,
        pinned,
        closed,
        messages,
    }
}

/// A session with one message, so a write that touches messages has some.
async fn seed(ctx: &ServiceContext, title: &str) -> Uuid {
    let session = SessionService::new(ctx.clone())
        .create_session(Some(title.to_string()))
        .await
        .expect("seed session");
    MessageService::new(ctx.clone())
        .create_message(session.id, "user".to_string(), format!("in {title}"))
        .await
        .expect("seed message");
    session.id
}

fn sid(v: &serde_json::Value) -> Uuid {
    let raw = v["sessionId"].as_str().expect("sessionId in the answer");
    Uuid::parse_str(raw).expect("sessionId is a UUID")
}

// ── the gate ───────────────────────────────────────────────────────────────

pub(crate) async fn state_with(api_key: Option<&str>, dir: &Path, ctx: ServiceContext) -> A2aState {
    A2aState {
        task_store: handler::new_task_store(),
        cancel_store: handler::new_cancel_store(),
        host: "127.0.0.1".to_string(),
        port: 18790,
        agent_service: helpers::placeholder_agent_service().await,
        service_context: ctx,
        api_key: api_key.map(str::to_string),
        pairing: PairingStore::new(dir.join("pairing.json")),
        pair_hits: new_pair_hits(),
        remote_state_dir: dir.to_path_buf(),
    }
}

pub(crate) async fn post(
    app: &Router,
    uri: &str,
    body: serde_json::Value,
    bearer: Option<&str>,
    client_ip: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(t) = bearer {
        builder = builder.header("authorization", format!("Bearer {t}"));
    }
    if let Some(ip) = client_ip {
        builder = builder.header("cf-connecting-ip", ip);
    }
    let req = builder
        .body(Body::from(serde_json::to_string(&body).expect("json")))
        .expect("request");
    let resp = app.clone().oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

pub(crate) async fn paired_token(
    app: &Router,
    store: &PairingStore,
    scopes: &[&str],
    ip: &str,
) -> String {
    let scopes: Vec<String> = scopes.iter().map(|s| s.to_string()).collect();
    let code = store.mint_code(&scopes).expect("mint");
    let (status, body) = post(
        app,
        "/a2a/pair",
        serde_json::json!({"code": code, "label": "write-test"}),
        None,
        Some(ip),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "pair failed: {body}");
    body["token"].as_str().expect("token").to_string()
}

/// Valid params for each write, against rows seeded in `ctx`: a refusal can
/// then only be the gate, never a bad id.
async fn params_for(ctx: &ServiceContext, method: &str) -> serde_json::Value {
    let target = seed(ctx, "target").await.to_string();
    match method {
        "session/create" => serde_json::json!({ "title": "made remotely" }),
        "session/rename" => serde_json::json!({ "sessionId": target, "title": "renamed" }),
        "session/delete" => serde_json::json!({ "sessionId": target }),
        "session/topics-merge" => {
            // A topic to fold home, or the merge would have nothing to do.
            let parent = Uuid::parse_str(&target).expect("uuid");
            SessionService::new(ctx.clone())
                .create_topic(parent, "to fold")
                .await
                .expect("seed topic");
            serde_json::json!({ "sessionId": target })
        }
        "session/topic-create" => serde_json::json!({ "parentId": target, "title": "a topic" }),
        "session/topic-attach" => {
            let parent = seed(ctx, "parent").await.to_string();
            serde_json::json!({ "sessionId": target, "parentId": parent })
        }
        "session/topics-set" => serde_json::json!({ "sessionId": target, "enabled": true }),
        "session/move" => {
            let parent = seed(ctx, "parent").await.to_string();
            serde_json::json!({ "sessionId": target, "parentId": parent })
        }
        "session/icon" => serde_json::json!({ "sessionId": target, "icon": "topic:crab_wave" }),
        "session/pin" => serde_json::json!({ "sessionId": target, "pinned": true }),
        "session/close" => serde_json::json!({ "sessionId": target, "closed": true }),
        other => panic!("no params for {other}"),
    }
}

/// Every session row, every column: what "the ledger did not change" means.
async fn ledger(ctx: &ServiceContext) -> Vec<(Uuid, Shape)> {
    let rows = SessionRepository::new(ctx.pool())
        .list(crate::db::repository::SessionListOptions {
            include_archived: true,
            ..Default::default()
        })
        .await
        .expect("list");
    let mut out = Vec::new();
    for r in rows {
        out.push((r.id, shape(ctx, r.id).await));
    }
    out.sort_by_key(|(id, _)| *id);
    out
}

/// Each write, sent by `bearer` to a fresh gateway, is refused with
/// `INSUFFICIENT_SCOPE` naming `a2a:manage`, and leaves every row as it was.
async fn assert_every_write_refused(api_key: Option<&str>, scopes: Option<&[&str]>) {
    for (i, method) in WRITE_METHODS.iter().enumerate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = helpers::placeholder_service_context().await;
        let app = build_router(state_with(api_key, dir.path(), ctx.clone()).await, &[]);
        let store = PairingStore::new(dir.path().join("pairing.json"));
        let token = match scopes {
            Some(scopes) => Some(paired_token(&app, &store, scopes, &format!("10.0.1.{i}")).await),
            None => None,
        };
        let params = params_for(&ctx, method).await;
        let before = ledger(&ctx).await;

        let body =
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let (status, answer) = post(&app, "/a2a/v1", body, token.as_deref(), None).await;

        assert_eq!(status, StatusCode::OK, "{method}: {answer}");
        assert_eq!(
            answer["error"]["code"].as_i64(),
            Some(error_codes::INSUFFICIENT_SCOPE),
            "{method} must be refused: {answer}"
        );
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(SCOPE_MANAGE), "{method}: {message}");
        assert_eq!(ledger(&ctx).await, before, "{method} changed the ledger");
    }
}

#[tokio::test]
async fn every_write_is_refused_to_the_default_read_send_token() {
    assert_every_write_refused(Some("cfg-key"), Some(&[SCOPE_READ, SCOPE_SEND][..])).await;
}

#[tokio::test]
async fn every_write_is_refused_to_a_send_only_token() {
    assert_every_write_refused(Some("cfg-key"), Some(&[SCOPE_SEND][..])).await;
}

#[tokio::test]
async fn every_write_is_refused_under_the_keyless_loopback_posture() {
    // No api_key: the open posture holds the base scopes, never an elevated
    // one, so a local process cannot delete a session without a credential.
    assert_every_write_refused(None, None).await;
}

/// Each write, sent with a credential that carries `a2a:manage`, is answered
/// with a result and changes the ledger.
async fn assert_every_write_allowed(api_key: Option<&str>, credential: Credential<'_>) {
    for (i, method) in WRITE_METHODS.iter().enumerate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = helpers::placeholder_service_context().await;
        let app = build_router(state_with(api_key, dir.path(), ctx.clone()).await, &[]);
        let store = PairingStore::new(dir.path().join("pairing.json"));
        let token = match credential {
            Credential::Paired(scopes) => {
                paired_token(&app, &store, scopes, &format!("10.0.2.{i}")).await
            }
            Credential::Key(key) => key.to_string(),
        };
        let params = params_for(&ctx, method).await;
        let before = ledger(&ctx).await;

        let body =
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let (status, answer) = post(&app, "/a2a/v1", body, Some(&token), None).await;

        assert_eq!(status, StatusCode::OK, "{method}: {answer}");
        assert!(answer["error"].is_null(), "{method} refused: {answer}");
        assert!(answer["result"].is_object(), "{method}: {answer}");
        assert_ne!(ledger(&ctx).await, before, "{method} wrote nothing");
    }
}

#[derive(Clone, Copy)]
enum Credential<'a> {
    Paired(&'a [&'a str]),
    Key(&'a str),
}

#[tokio::test]
async fn every_write_works_for_a_token_that_carries_manage() {
    // `manage` alone: it does not need read or send to write.
    assert_every_write_allowed(Some("cfg-key"), Credential::Paired(&[SCOPE_MANAGE])).await;
}

#[tokio::test]
async fn every_write_works_for_the_owner_api_key() {
    assert_every_write_allowed(Some("cfg-key"), Credential::Key("cfg-key")).await;
}

// ── session/create rides the send scope (#3396) ───────────────────────────

/// One call through a fresh gateway: `scopes` names the pairing to mint, or
/// `None` for no bearer at all. Answers the reply and whether the ledger
/// changed.
async fn call_as(
    api_key: Option<&str>,
    scopes: Option<&[&str]>,
    method: &str,
    ip: &str,
) -> (serde_json::Value, bool) {
    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = helpers::placeholder_service_context().await;
    let app = build_router(state_with(api_key, dir.path(), ctx.clone()).await, &[]);
    let store = PairingStore::new(dir.path().join("pairing.json"));
    let token = match scopes {
        Some(scopes) => Some(paired_token(&app, &store, scopes, ip).await),
        None => None,
    };
    let params = params_for(&ctx, method).await;
    let before = ledger(&ctx).await;
    let body = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let (status, answer) = post(&app, "/a2a/v1", body, token.as_deref(), None).await;
    assert_eq!(status, StatusCode::OK, "{method}: {answer}");
    let changed = ledger(&ctx).await != before;
    (answer, changed)
}

/// The window's New opens the session on the host before the first message
/// (#3396), over the pairing it holds, which is `read,send`. A send without a
/// context already made the host open a session, so naming it first grants
/// nothing a send-scoped peer could not do: the keyless loopback posture
/// (the base scopes) may too.
#[tokio::test]
async fn session_create_is_allowed_to_a_send_scoped_peer() {
    // A manage-only pairing held `session/create` before #3396 moved it to
    // `send`; it keeps it, so the move only ever widens.
    let cases: [(Option<&str>, Option<&[&str]>); 4] = [
        (Some("cfg-key"), Some(&[SCOPE_READ, SCOPE_SEND][..])),
        (Some("cfg-key"), Some(&[SCOPE_SEND][..])),
        (Some("cfg-key"), Some(&[SCOPE_MANAGE][..])),
        (None, None),
    ];
    for (i, (key, scopes)) in cases.into_iter().enumerate() {
        let (answer, changed) =
            call_as(key, scopes, "session/create", &format!("10.0.3.{i}")).await;
        assert!(answer["error"].is_null(), "{scopes:?} refused: {answer}");
        assert!(answer["result"]["sessionId"].is_string(), "{answer}");
        assert!(changed, "{scopes:?}: the session was not created");
    }
}

/// Without `send` or `manage`, a peer may not open a session: a read-only
/// pairing is refused naming the scope it lacks.
#[tokio::test]
async fn session_create_is_refused_without_send() {
    let cases: [&[&str]; 1] = [&[SCOPE_READ][..]];
    for (i, scopes) in cases.into_iter().enumerate() {
        let (answer, changed) = call_as(
            Some("cfg-key"),
            Some(scopes),
            "session/create",
            &format!("10.0.4.{i}"),
        )
        .await;
        assert_eq!(
            answer["error"]["code"].as_i64(),
            Some(error_codes::INSUFFICIENT_SCOPE),
            "{scopes:?} must be refused: {answer}"
        );
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(SCOPE_SEND), "{scopes:?}: {message}");
        assert!(!changed, "{scopes:?} changed the ledger");
    }
}

/// The move is `session/create` alone: the same send-only peer that may open
/// a session is still refused the writes that change one it did not make.
#[tokio::test]
async fn a_send_only_peer_may_create_but_not_delete_or_rename() {
    let (created, changed) = call_as(
        Some("cfg-key"),
        Some(&[SCOPE_SEND][..]),
        "session/create",
        "10.0.5.1",
    )
    .await;
    assert!(created["error"].is_null(), "create refused: {created}");
    assert!(changed, "create wrote nothing");
    for (i, method) in ["session/delete", "session/rename"].iter().enumerate() {
        let (answer, changed) = call_as(
            Some("cfg-key"),
            Some(&[SCOPE_SEND][..]),
            method,
            &format!("10.0.5.{}", i + 2),
        )
        .await;
        assert_eq!(
            answer["error"]["code"].as_i64(),
            Some(error_codes::INSUFFICIENT_SCOPE),
            "{method} must be refused: {answer}"
        );
        let message = answer["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains(SCOPE_MANAGE), "{method}: {message}");
        assert!(!changed, "{method} changed the ledger");
    }
}

// ── parity with the local service ──────────────────────────────────────────

#[tokio::test]
async fn create_over_a2a_matches_the_local_new_session() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;

    let answer = write(&remote, &agent, "session/create", serde_json::json!({})).await;
    let remote_id = sid(&answer);
    assert_eq!(answer["title"], "New Chat");

    // What the TUI's new-session key does: "New Chat", the running provider
    // and model, the launch directory.
    let local_id = SessionService::new(local.clone())
        .create_session_with_provider(
            Some("New Chat".to_string()),
            Some(agent.provider_name()),
            Some(agent.provider_model()),
            Some(
                crate::utils::cwd::launch_cwd()
                    .to_string_lossy()
                    .to_string(),
            ),
        )
        .await
        .expect("local create")
        .id;

    assert_eq!(
        shape(&remote, remote_id).await,
        shape(&local, local_id).await
    );
}

#[tokio::test]
async fn create_over_a2a_keeps_a_named_title_and_ignores_a_blank_one() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = helpers::placeholder_agent_service().await;

    let named = write(
        &ctx,
        &agent,
        "session/create",
        serde_json::json!({ "title": " plano " }),
    )
    .await;
    assert_eq!(row(&ctx, sid(&named)).await.title.as_deref(), Some("plano"));

    let blank = write(
        &ctx,
        &agent,
        "session/create",
        serde_json::json!({ "title": "  " }),
    )
    .await;
    assert_eq!(
        row(&ctx, sid(&blank)).await.title.as_deref(),
        Some("New Chat")
    );
}

#[tokio::test]
async fn rename_over_a2a_matches_the_local_rename() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (r, l) = (seed(&remote, "antes").await, seed(&local, "antes").await);
    let (r_before, l_before) = (row(&remote, r).await, row(&local, l).await);

    write(
        &remote,
        &agent,
        "session/rename",
        serde_json::json!({ "sessionId": r.to_string(), "title": "depois, ação" }),
    )
    .await;
    SessionService::new(local.clone())
        .update_session_title(l, Some("depois, ação".to_string()))
        .await
        .expect("local rename");

    assert_eq!(shape(&remote, r).await, shape(&local, l).await);
    assert_eq!(row(&remote, r).await.title.as_deref(), Some("depois, ação"));
    // Whatever the local rename does to the row's place on the rail, the
    // remote one does too.
    assert_eq!(
        row(&remote, r).await.updated_at == r_before.updated_at,
        row(&local, l).await.updated_at == l_before.updated_at,
    );
}

#[tokio::test]
async fn delete_over_a2a_matches_the_local_delete() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (r, l) = (seed(&remote, "vai").await, seed(&local, "vai").await);

    let answer = write(
        &remote,
        &agent,
        "session/delete",
        serde_json::json!({ "sessionId": r.to_string() }),
    )
    .await;
    assert_eq!(answer["deleted"], true);
    SessionService::new(local.clone())
        .delete_session(l)
        .await
        .expect("local delete");

    let (rs, ls) = (shape(&remote, r).await, shape(&local, l).await);
    assert_eq!(rs, ls);
    // The parity is only a guard if the delete did something.
    assert!(rs.archived && rs.messages == 0, "{rs:?}");
}

#[tokio::test]
async fn topic_create_over_a2a_matches_the_local_topic() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (rp, lp) = (seed(&remote, "pai").await, seed(&local, "pai").await);

    let answer = write(
        &remote,
        &agent,
        "session/topic-create",
        serde_json::json!({ "parentId": rp.to_string(), "title": "tópico" }),
    )
    .await;
    let rt = sid(&answer);
    let lt = SessionService::new(local.clone())
        .create_topic(lp, "tópico")
        .await
        .expect("local topic");

    let repo = SessionRepository::new(remote.pool());
    assert_eq!(repo.find_parent_id(rt).await.expect("parent"), Some(rp));
    assert_eq!(shape(&remote, rt).await, shape(&local, lt).await);
    assert_eq!(shape(&remote, rp).await, shape(&local, lp).await);
    assert!(shape(&remote, rp).await.topics_enabled);
}

#[tokio::test]
async fn topic_attach_over_a2a_matches_the_local_attach() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (rp, lp) = (seed(&remote, "pai").await, seed(&local, "pai").await);
    let (rc, lc) = (seed(&remote, "filho").await, seed(&local, "filho").await);

    write(
        &remote,
        &agent,
        "session/topic-attach",
        serde_json::json!({ "sessionId": rc.to_string(), "parentId": rp.to_string() }),
    )
    .await;
    SessionService::new(local.clone())
        .attach_topic(lc, lp)
        .await
        .expect("local attach");

    let repo = SessionRepository::new(remote.pool());
    assert_eq!(repo.find_parent_id(rc).await.expect("parent"), Some(rp));
    assert_eq!(shape(&remote, rc).await, shape(&local, lc).await);
    assert_eq!(shape(&remote, rp).await, shape(&local, lp).await);
}

#[tokio::test]
async fn topics_set_over_a2a_matches_the_local_flag() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (r, l) = (seed(&remote, "flag").await, seed(&local, "flag").await);

    for enabled in [true, false] {
        let answer = write(
            &remote,
            &agent,
            "session/topics-set",
            serde_json::json!({ "sessionId": r.to_string(), "enabled": enabled }),
        )
        .await;
        assert_eq!(answer["enabled"], enabled);
        SessionService::new(local.clone())
            .set_topics_enabled(l, enabled)
            .await
            .expect("local flag");
        let (rs, ls) = (shape(&remote, r).await, shape(&local, l).await);
        assert_eq!(rs, ls);
        assert_eq!(rs.topics_enabled, enabled);
    }
}

#[tokio::test]
async fn topics_merge_over_a2a_matches_the_local_merge() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let mut families = Vec::new();
    for ctx in [&remote, &local] {
        let parent = seed(ctx, "pai").await;
        let topic = SessionService::new(ctx.clone())
            .create_topic(parent, "t1")
            .await
            .expect("topic");
        MessageService::new(ctx.clone())
            .create_message(topic, "user".to_string(), "no tópico".to_string())
            .await
            .expect("topic message");
        families.push((parent, topic));
    }
    let [(rp, rt), (lp, lt)] = families[..] else {
        panic!("two families seeded");
    };

    let answer = write(
        &remote,
        &agent,
        "session/topics-merge",
        serde_json::json!({ "sessionId": rp.to_string() }),
    )
    .await;
    let merged = SessionService::new(local.clone())
        .merge_topics(lp)
        .await
        .expect("local merge");

    assert_eq!(answer["merged"].as_u64(), Some(merged as u64));
    assert_eq!(merged, 1, "one topic seeded, one folded");
    let (rs, ls) = (shape(&remote, rp).await, shape(&local, lp).await);
    assert_eq!(rs, ls);
    assert_eq!(rs.messages, 2, "the topic's row came home");
    assert_eq!(shape(&remote, rt).await, shape(&local, lt).await);
}

#[tokio::test]
async fn move_over_a2a_matches_the_local_move() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (rp, lp) = (seed(&remote, "pai").await, seed(&local, "pai").await);
    let (rc, lc) = (seed(&remote, "filho").await, seed(&local, "filho").await);

    let answer = write(
        &remote,
        &agent,
        "session/move",
        serde_json::json!({ "sessionId": rc.to_string(), "parentId": rp.to_string() }),
    )
    .await;
    assert_eq!(answer["parentId"], rp.to_string());
    SessionService::new(local.clone())
        .move_topic(lc, Some(lp))
        .await
        .expect("local move");

    let repo = SessionRepository::new(remote.pool());
    assert_eq!(repo.find_parent_id(rc).await.expect("parent"), Some(rp));
    assert_eq!(shape(&remote, rc).await, shape(&local, lc).await);
    assert_eq!(shape(&remote, rp).await, shape(&local, lp).await);
    assert!(shape(&remote, rp).await.topics_enabled);
}

#[tokio::test]
async fn move_over_a2a_takes_a_topic_to_another_family_and_back_to_the_top() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = helpers::placeholder_agent_service().await;
    let (a, b) = (seed(&ctx, "a").await, seed(&ctx, "b").await);
    let topic = SessionService::new(ctx.clone())
        .create_topic(a, "t")
        .await
        .expect("topic");
    let repo = SessionRepository::new(ctx.pool());

    // Unlike `session/topic-attach`, a move leaves the old family: that is
    // what moving is.
    write(
        &ctx,
        &agent,
        "session/move",
        serde_json::json!({ "sessionId": topic.to_string(), "parentId": b.to_string() }),
    )
    .await;
    assert_eq!(repo.find_parent_id(topic).await.expect("parent"), Some(b));

    // No parent: back to a top-level session, transcript untouched.
    let answer = write(
        &ctx,
        &agent,
        "session/move",
        serde_json::json!({ "sessionId": topic.to_string(), "parentId": null }),
    )
    .await;
    assert!(answer["parentId"].is_null(), "{answer}");
    assert_eq!(repo.find_parent_id(topic).await.expect("parent"), None);
}

#[tokio::test]
async fn icon_over_a2a_matches_the_local_icon_and_clears() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (r, l) = (seed(&remote, "marca").await, seed(&local, "marca").await);

    let answer = write(
        &remote,
        &agent,
        "session/icon",
        serde_json::json!({ "sessionId": r.to_string(), "icon": "topic:crab_wave" }),
    )
    .await;
    assert_eq!(answer["icon"], "topic:crab_wave");
    SessionService::new(local.clone())
        .set_session_icon(l, Some("topic:crab_wave"))
        .await
        .expect("local icon");
    let (rs, ls) = (shape(&remote, r).await, shape(&local, l).await);
    assert_eq!(rs, ls);
    assert_eq!(rs.icon.as_deref(), Some("topic:crab_wave"));

    // Null clears it back to the default mark, as the local picker does.
    write(
        &remote,
        &agent,
        "session/icon",
        serde_json::json!({ "sessionId": r.to_string(), "icon": null }),
    )
    .await;
    assert_eq!(shape(&remote, r).await.icon, None);
}

/// The rail's Pin on a paired crab's row (#3409): the host's favorites
/// sidecar takes the pin through the same `SessionService::set_favorite` the
/// window's own Pin runs, and `pinned: false` takes it back out.
#[tokio::test]
async fn pin_over_a2a_matches_the_local_pin_and_unpins() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (r, l) = (seed(&remote, "fixa").await, seed(&local, "fixa").await);
    let (r_before, l_before) = (row(&remote, r).await, row(&local, l).await);

    let answer = write(
        &remote,
        &agent,
        "session/pin",
        serde_json::json!({ "sessionId": r.to_string(), "pinned": true }),
    )
    .await;
    assert_eq!(sid(&answer), r);
    assert_eq!(answer["pinned"], true);
    SessionService::new(local.clone())
        .set_favorite(l, true)
        .await
        .expect("local pin");
    let (rs, ls) = (shape(&remote, r).await, shape(&local, l).await);
    assert_eq!(rs, ls);
    assert!(rs.pinned, "the host's sidecar holds the pin: {rs:?}");
    // A pin is a view of the row, never activity on it: the row keeps its
    // place on the host's rail exactly as it does on this one.
    assert_eq!(row(&remote, r).await.updated_at, r_before.updated_at);
    assert_eq!(row(&local, l).await.updated_at, l_before.updated_at);

    write(
        &remote,
        &agent,
        "session/pin",
        serde_json::json!({ "sessionId": r.to_string(), "pinned": false }),
    )
    .await;
    assert!(!shape(&remote, r).await.pinned, "pinned: false unpins");
}

/// Close topic on a paired crab's strip (#3410): the host's closed flag is
/// written through the same `SessionService::set_closed` the window's own
/// Close topic runs, and `closed: false` reopens it.
#[tokio::test]
async fn close_over_a2a_matches_the_local_close_and_reopens() {
    let (remote, local) = (
        helpers::placeholder_service_context().await,
        helpers::placeholder_service_context().await,
    );
    let agent = helpers::placeholder_agent_service().await;
    let (rp, lp) = (seed(&remote, "pai").await, seed(&local, "pai").await);
    let r = SessionService::new(remote.clone())
        .create_topic(rp, "fecha")
        .await
        .expect("remote topic");
    let l = SessionService::new(local.clone())
        .create_topic(lp, "fecha")
        .await
        .expect("local topic");

    let answer = write(
        &remote,
        &agent,
        "session/close",
        serde_json::json!({ "sessionId": r.to_string(), "closed": true }),
    )
    .await;
    assert_eq!(sid(&answer), r);
    assert_eq!(answer["closed"], true);
    SessionService::new(local.clone())
        .set_closed(l, true)
        .await
        .expect("local close");
    let (rs, ls) = (shape(&remote, r).await, shape(&local, l).await);
    assert_eq!(rs, ls);
    assert!(rs.closed, "the host's topic is closed: {rs:?}");

    write(
        &remote,
        &agent,
        "session/close",
        serde_json::json!({ "sessionId": r.to_string(), "closed": false }),
    )
    .await;
    assert!(!shape(&remote, r).await.closed, "closed: false reopens");
}

#[tokio::test]
async fn an_image_icon_must_name_a_bare_file_in_the_hosts_store() {
    // The host reads `img:` files back out for `session/topics`, so a value
    // that walks out of the store is refused before it is ever stored.
    let ctx = helpers::placeholder_service_context().await;
    let agent = helpers::placeholder_agent_service().await;
    let id = seed(&ctx, "keep").await;
    for icon in ["img:../secrets.png", "img:a/b.png", "img:"] {
        let resp = dispatch_with(
            &ctx,
            &agent,
            "session/icon",
            serde_json::json!({ "sessionId": id.to_string(), "icon": icon }),
        )
        .await;
        assert_eq!(
            error_code(&resp),
            Some(error_codes::INVALID_PARAMS),
            "{icon}"
        );
    }
    assert_eq!(shape(&ctx, id).await.icon, None);
}

// ── refusals a manage holder still gets ────────────────────────────────────

#[tokio::test]
async fn a_write_on_a_missing_session_is_not_found_and_writes_nothing() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = helpers::placeholder_agent_service().await;
    let ghost = Uuid::new_v4().to_string();
    for (method, params) in [
        (
            "session/rename",
            serde_json::json!({ "sessionId": ghost, "title": "x" }),
        ),
        ("session/delete", serde_json::json!({ "sessionId": ghost })),
        (
            "session/topic-create",
            serde_json::json!({ "parentId": ghost, "title": "x" }),
        ),
        (
            "session/topics-set",
            serde_json::json!({ "sessionId": ghost, "enabled": true }),
        ),
        (
            "session/topics-merge",
            serde_json::json!({ "sessionId": ghost }),
        ),
        (
            "session/move",
            serde_json::json!({ "sessionId": ghost, "parentId": null }),
        ),
        (
            "session/icon",
            serde_json::json!({ "sessionId": ghost, "icon": "topic:crab_wave" }),
        ),
        (
            "session/pin",
            serde_json::json!({ "sessionId": ghost, "pinned": true }),
        ),
        (
            "session/close",
            serde_json::json!({ "sessionId": ghost, "closed": true }),
        ),
    ] {
        let resp = dispatch_with(&ctx, &agent, method, params).await;
        assert_eq!(
            error_code(&resp),
            Some(error_codes::TASK_NOT_FOUND),
            "{method}"
        );
    }
    // A topic-create on a missing parent must not leave an orphan topic row.
    assert!(ledger(&ctx).await.is_empty());
}

#[tokio::test]
async fn bad_params_are_invalid_params() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = helpers::placeholder_agent_service().await;
    let id = seed(&ctx, "keep").await.to_string();
    for (method, params) in [
        (
            "session/rename",
            serde_json::json!({ "sessionId": id, "title": "   " }),
        ),
        (
            "session/rename",
            serde_json::json!({ "sessionId": "not-a-uuid", "title": "x" }),
        ),
        ("session/delete", serde_json::json!({})),
        ("session/topics-set", serde_json::json!({ "sessionId": id })),
        ("session/pin", serde_json::json!({ "sessionId": id })),
        ("session/close", serde_json::json!({ "sessionId": id })),
        (
            "session/topic-attach",
            serde_json::json!({ "sessionId": id, "parentId": id }),
        ),
    ] {
        let resp = dispatch_with(&ctx, &agent, method, params.clone()).await;
        assert_eq!(
            error_code(&resp),
            Some(error_codes::INVALID_PARAMS),
            "{method} {params}"
        );
    }
    assert_eq!(
        row(&ctx, Uuid::parse_str(&id).expect("uuid"))
            .await
            .title
            .as_deref(),
        Some("keep")
    );
}

#[test]
fn the_write_list_is_exactly_the_manage_scope() {
    for m in WRITE_METHODS {
        assert_eq!(
            crate::remote::scopes::scope_for_method(m),
            Some(SCOPE_MANAGE),
            "{m}"
        );
    }
}
