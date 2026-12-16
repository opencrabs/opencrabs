//! Co-work session selection (#3447): a narrowed pairing credential sees
//! only the sessions its code picked, and an `All` credential — every
//! pairing minted before co-work — sees exactly what it saw before.
//!
//! Router-level (tower oneshot) like the pairing auth tests: real bearer
//! token, real middleware, real gate. A narrowed credential is produced by
//! minting a code, redeeming it and narrowing the stored session, which is
//! byte-for-byte the grant shape the co-work picker mints once it lands.

use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;
use uuid::Uuid;

use crate::a2a::handler;
use crate::a2a::pairing_http::new_pair_hits;
use crate::a2a::server::{A2aState, build_router};
use crate::db::repository::SessionRepository;
use crate::remote::pairing::PairingStore;
use crate::remote::scopes::{SCOPE_READ, SCOPE_SEND};
use crate::services::SessionService;

async fn state_with(api_key: Option<&str>, dir: &Path) -> A2aState {
    use crate::a2a::test_helpers::helpers;
    A2aState {
        task_store: handler::new_task_store(),
        cancel_store: handler::new_cancel_store(),
        host: "127.0.0.1".to_string(),
        port: 18790,
        agent_service: helpers::placeholder_agent_service().await,
        service_context: helpers::placeholder_service_context().await,
        api_key: api_key.map(str::to_string),
        pairing: PairingStore::new(dir.join("pairing.json")),
        pair_hits: new_pair_hits(),
        remote_state_dir: dir.to_path_buf(),
    }
}

/// Mint a read+send code, redeem it, and return the bearer token plus the
/// store, so a test can narrow the redeemed session the way a co-work
/// minted code writes it.
async fn redeemed_token(dir: &Path) -> (String, PairingStore) {
    let store = PairingStore::new(dir.join("pairing.json"));
    let code = store
        .mint_code(&[SCOPE_READ.to_string(), SCOPE_SEND.to_string()])
        .expect("mint");
    let (token, _session) = store.verify_code(&code, "cowork test").expect("verify");
    (token, store)
}

/// Overwrite one field of the redeemed session in the raw store.
fn rewrite_session_field(store: &PairingStore, field: &str, value: serde_json::Value) {
    let bytes = std::fs::read(store.path()).expect("store file exists");
    let mut raw: serde_json::Value = serde_json::from_slice(&bytes).expect("valid json");
    raw["sessions"][0][field] = value;
    std::fs::write(store.path(), serde_json::to_vec_pretty(&raw).unwrap()).unwrap();
}

async fn jsonrpc(
    app: Router,
    bearer: &str,
    method: &str,
    params: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let body = serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params, "id": 1 });
    let req = Request::builder()
        .method("POST")
        .uri("/a2a/v1")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::from(serde_json::to_string(&body).unwrap()))
        .expect("request");
    let resp = app.oneshot(req).await.expect("response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

/// Two plain sessions, created on the state's own service context.
/// Returns (picked, other).
async fn two_sessions(state: &A2aState) -> (Uuid, Uuid) {
    let sessions = SessionService::new(state.service_context.clone());
    let picked = sessions
        .create_session(Some("picked".to_string()))
        .await
        .expect("session");
    let other = sessions
        .create_session(Some("other".to_string()))
        .await
        .expect("session");
    (picked.id, other.id)
}

fn listed_ids(json: &serde_json::Value) -> Vec<String> {
    json["result"]["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .map(|row| row["id"].as_str().expect("row id").to_string())
        .collect()
}

#[tokio::test]
async fn narrowed_list_never_shows_an_unpicked_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = state_with(None, dir.path()).await;
    let (picked, other) = two_sessions(&state).await;
    let (token, store) = redeemed_token(dir.path()).await;
    rewrite_session_field(
        &store,
        "selection",
        serde_json::json!({ "sessions": [picked.to_string()] }),
    );
    let app = build_router(state, &[]);

    let (status, json) = jsonrpc(app, &token, "session/list", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let ids = listed_ids(&json);
    assert!(ids.contains(&picked.to_string()), "picked row present");
    assert!(!ids.contains(&other.to_string()), "unpicked row absent");
}

#[tokio::test]
async fn plain_read_token_still_sees_every_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = state_with(None, dir.path()).await;
    let (picked, other) = two_sessions(&state).await;
    let (token, _store) = redeemed_token(dir.path()).await;
    let app = build_router(state, &[]);

    let (status, json) = jsonrpc(app, &token, "session/list", serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let ids = listed_ids(&json);
    assert!(ids.contains(&picked.to_string()), "picked row present");
    assert!(ids.contains(&other.to_string()), "other row present too");
}

#[tokio::test]
async fn transcript_of_an_unpicked_session_refuses_and_the_picked_one_answers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = state_with(None, dir.path()).await;
    let (picked, other) = two_sessions(&state).await;
    let (token, store) = redeemed_token(dir.path()).await;
    rewrite_session_field(
        &store,
        "selection",
        serde_json::json!({ "sessions": [picked.to_string()] }),
    );
    let app = build_router(state, &[]);

    let (status, json) = jsonrpc(
        app.clone(),
        &token,
        "session/transcript",
        serde_json::json!({ "sessionId": other.to_string() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["error"]["code"], -32004, "the selection refusal code");
    assert!(
        json["error"]["message"]
            .as_str()
            .expect("message")
            .contains("outside this pairing's selection"),
        "the refusal names the cause: {}",
        json["error"]["message"]
    );

    let (status, json) = jsonrpc(
        app,
        &token,
        "session/transcript",
        serde_json::json!({ "sessionId": picked.to_string() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(json["error"].is_null(), "the picked session answers");
}

/// The second wall (#3447): a credential that holds send AND a narrowed
/// selection may not send into an unpicked session, neither by the named
/// bind (`opencrabs.sessionId` metadata) nor by a context bound to one.
/// v1 co-work grants no send, so the scope gate refuses first; this pins
/// the gate arm that guards the send-cowork flavor.
#[tokio::test]
async fn send_into_an_unpicked_session_refuses_named_and_bound() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = state_with(None, dir.path()).await;
    let (picked, other) = two_sessions(&state).await;
    let (token, store) = redeemed_token(dir.path()).await;
    rewrite_session_field(
        &store,
        "scopes",
        serde_json::json!([SCOPE_READ, SCOPE_SEND]),
    );
    rewrite_session_field(
        &store,
        "selection",
        serde_json::json!({ "sessions": [picked.to_string()] }),
    );
    // A context bound to the unpicked session, the way a prior send left it.
    crate::a2a::persistence::save_context_session(
        &state.service_context.pool(),
        "ctx-other",
        other,
    )
    .await;
    let app = build_router(state.clone(), &[]);

    let named = serde_json::json!({
        "message": { "metadata": { "opencrabs.sessionId": other.to_string() } }
    });
    let (status, json) = jsonrpc(app.clone(), &token, "message/send", named).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["error"]["code"], -32004, "named bind refused");

    let bound = serde_json::json!({ "contextId": "ctx-other" });
    let (status, json) = jsonrpc(app.clone(), &token, "message/send", bound).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["error"]["code"], -32004, "bound context refused");

    // And the picked session passes the gate: the refusal code is gone (the
    // handler now answers for the request, here: invalid params, since the
    // probe carries no message body).
    crate::a2a::persistence::save_context_session(
        &state.service_context.pool(),
        "ctx-picked",
        picked,
    )
    .await;
    let bound = serde_json::json!({ "contextId": "ctx-picked" });
    let (_status, json) = jsonrpc(app, &token, "message/send", bound).await;
    assert_ne!(
        json["error"]["code"], -32004,
        "the picked session is not a selection refusal"
    );
}

/// The (topic, parent) pairs of a `session/topics` answer.
fn grouped_edges(json: &serde_json::Value) -> Vec<(String, String)> {
    json["result"]["parents"]
        .as_array()
        .expect("parents array")
        .iter()
        .map(|p| {
            (
                p["topic"].as_str().expect("topic id").to_string(),
                p["parent"].as_str().expect("parent id").to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn topics_of_a_narrowed_pairing_stay_inside_the_pick() {
    let dir = tempfile::tempdir().expect("tempdir");
    let state = state_with(None, dir.path()).await;
    let (picked, other) = two_sessions(&state).await;
    // `other` is a topic hanging off `picked`, the rail's own shape.
    SessionRepository::new(state.service_context.pool())
        .attach_topic(other, picked)
        .await
        .expect("attach topic");
    let (token, store) = redeemed_token(dir.path()).await;
    rewrite_session_field(
        &store,
        "selection",
        serde_json::json!({ "sessions": [picked.to_string()] }),
    );
    let app = build_router(state.clone(), &[]);

    // Narrowed to the parent: the topic is on no surface the rail reads.
    // The column hides the row and the grouping hides the edge. (`topics`
    // in the grouping answer is the flag list, the sessions that carry
    // topics of their own; a topic child never carries it, so the child's
    // visibility lives in the column and in the parents edge.)
    let (_status, json) = jsonrpc(app.clone(), &token, "session/list", serde_json::json!({})).await;
    assert!(
        !listed_ids(&json).contains(&other.to_string()),
        "the unselected topic's row stays out of the column"
    );
    let (_status, json) = jsonrpc(app, &token, "session/topics", serde_json::json!({})).await;
    let edges = grouped_edges(&json);
    assert!(
        !edges.iter().any(|(topic, _)| topic == &other.to_string()),
        "a topic of the host's other session stays invisible"
    );

    // Widening the pick to include the topic brings it back, parent row
    // included: the rail needs the parent to draw the grouping. The same
    // state (same database, same pairing store) re-routed.
    rewrite_session_field(
        &store,
        "selection",
        serde_json::json!({ "sessions": [picked.to_string(), other.to_string()] }),
    );
    let app = build_router(state, &[]);
    let (_status, json) = jsonrpc(app.clone(), &token, "session/list", serde_json::json!({})).await;
    let rows: Vec<(String, String)> = json["result"]["sessions"]
        .as_array()
        .expect("sessions array")
        .iter()
        .map(|row| {
            (
                row["id"].as_str().expect("row id").to_string(),
                row["parentId"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert!(
        rows.iter().any(|(id, _)| id == &other.to_string()),
        "picked topic visible"
    );
    let (_, parent) = rows
        .iter()
        .find(|(id, _)| id == &other.to_string())
        .expect("the topic's row");
    assert_eq!(
        parent,
        &picked.to_string(),
        "the rail nests the topic under its picked parent"
    );
    let (_status, json) = jsonrpc(app, &token, "session/topics", serde_json::json!({})).await;
    let edges = grouped_edges(&json);
    assert!(
        edges.contains(&(other.to_string(), picked.to_string())),
        "the grouping carries the picked topic's edge"
    );
}
