//! A2A Gateway HTTP server powered by axum.
//!
//! Serves:
//! - `GET  /.well-known/agent.json` — Agent Card discovery
//! - `POST /a2a/v1`                 — JSON-RPC 2.0 endpoint (scoped)
//! - `POST /a2a/pair`               — One-time code → scoped session token
//! - `GET  /a2a/health`             — Health check
//! - `GET  /gui/events?session=<id>` — one session's live events, SSE (scoped)
//! - `GET  /gui/events/ws?session=<id>` — the same events over a WebSocket

use crate::a2a::{agent_card, handler, pairing_http, routes_http, types::*};
use crate::brain::agent::service::AgentService;
use crate::config::A2aConfig;
use crate::remote::pairing::{PairingStore, Selection};
use crate::remote::scopes::{ALL_SCOPES, BASE_SCOPES, allows, method_allowed, scope_for_method};
use crate::services::ServiceContext;
use axum::{
    Extension, Router,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Json, Sse, sse},
    routing::{get, post},
};
use futures::stream;
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::{AllowOrigin, CorsLayer};

/// Shared state for the A2A gateway.
#[derive(Clone)]
pub struct A2aState {
    pub task_store: handler::TaskStore,
    pub cancel_store: handler::CancelStore,
    pub host: String,
    pub port: u16,
    pub agent_service: Arc<AgentService>,
    pub service_context: ServiceContext,
    pub api_key: Option<String>,
    /// Paired-session store (codes + tokens). Path-injected for tests.
    pub pairing: PairingStore,
    /// Per-client rate-limit buckets for POST /a2a/pair.
    pub pair_hits: pairing_http::PairHits,
    /// Where remote state lives (host_id, tunnel.json, routes.json).
    /// Production: `<opencrabs_home>/state/remote`. Injected for tests.
    pub remote_state_dir: std::path::PathBuf,
}

/// What a request's credential carries, attached by `require_bearer` and
/// enforced per method in `handle_jsonrpc`: the scopes for the per-method
/// check, and the session selection for the co-work narrowing (#3447).
#[derive(Clone, Debug)]
pub struct GrantedScopes {
    pub scopes: Vec<String>,
    /// Every session, or the ids a co-work pairing picked. `All` for every
    /// credential that predates co-work.
    pub selection: Selection,
}

fn all_scopes() -> Vec<String> {
    ALL_SCOPES.iter().map(|s| s.to_string()).collect()
}

fn base_scopes() -> Vec<String> {
    BASE_SCOPES.iter().map(|s| s.to_string()).collect()
}

/// Compare a presented bearer token against the configured one without a
/// timing side-channel on the secret.
///
/// A plain `token == expected` short-circuits at the first differing byte, so
/// the response time leaks how many leading bytes a guess got right and the
/// token can be recovered one byte at a time over the network. Hashing both
/// sides to a fixed-length SHA-256 digest first removes that: the digests are
/// always 32 bytes (no length leak), and an attacker cannot steer the digest
/// of a guess to walk the comparison, because that would require a SHA-256
/// preimage. This is the standard hash-then-compare mitigation and needs no
/// new dependency.
pub(crate) fn tokens_match(presented: &str, expected: &str) -> bool {
    use sha2::{Digest, Sha256};
    let a = Sha256::digest(presented.as_bytes());
    let b = Sha256::digest(expected.as_bytes());
    a == b
}

/// Bearer auth middleware. Two credential kinds:
///
/// - The config `[a2a].api_key` → all scopes (backward compatible).
/// - A paired `ocpair_` session token → the scopes its code carried.
///
/// When no api_key is configured the legacy loopback-open posture stands:
/// every request through with the base scopes only, never an elevated one
/// (`check_gate_authenticated` guarantees that posture can only bind
/// loopback). Successful auth attaches [`GrantedScopes`] for
/// the per-method check in `handle_jsonrpc`.
async fn require_bearer(
    State(state): State<A2aState>,
    mut req: axum::http::Request<axum::body::Body>,
    next: middleware::Next,
) -> axum::response::Response {
    let presented = bearer_from_headers(req.headers());
    let Some((scopes, selection)) = credential_grant(&state, presented) else {
        return unauthorized_response();
    };
    req.extensions_mut()
        .insert(GrantedScopes { scopes, selection });
    next.run(req).await
}

/// Extract the token from an `Authorization: Bearer <token>` header.
pub(crate) fn bearer_from_headers(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
}

/// Resolve a presented credential to what it grants, or `None` when
/// it authenticates nothing: the scopes AND the session selection. Shared
/// by `require_bearer` (the gate) and `health_check` (the auth-gated
/// routes block).
///
/// - The api_key itself → all scopes, elevated included: it is the owner's
///   credential (backward compatible). Selection `All` for the same reason.
/// - An `ocpair_` session token → the scopes and the selection its pairing
///   code carried, verified before the open posture so a narrowed co-work
///   code never widens on a keyless instance (#3453). Unknown or revoked
///   codes authenticate nothing.
/// - No api_key configured → legacy loopback-open posture: everyone gets
pub(crate) fn credential_grant(
    state: &A2aState,
    presented: Option<&str>,
) -> Option<(Vec<String>, Selection)> {
    match (&state.api_key, presented) {
        (Some(expected), Some(token)) if tokens_match(token, expected) => {
            Some((all_scopes(), Selection::All))
        }
        (_, Some(token)) if token.starts_with(crate::remote::pairing::TOKEN_PREFIX) => {
            // Paired session, checked BEFORE the open posture: a narrowed
            // co-work code must never fall into the keyless arm and widen
            // to All (#3453); unknown or revoked codes deny. Small blocking
            // JSON read per request: fine at A2A rates, and the writer's
            // atomic rename means never partial.
            state
                .pairing
                .verify_token(token)
                .map(|s| (s.scopes, s.selection))
        }
        (None, _) => Some((base_scopes(), Selection::All)),
        _ => None,
    }
}

/// The scopes half of [`credential_grant`], for callers that only gate
/// methods and never need the selection (health_check).
pub(crate) fn credential_scopes(state: &A2aState, presented: Option<&str>) -> Option<Vec<String>> {
    credential_grant(state, presented).map(|(scopes, _)| scopes)
}

fn unauthorized_response() -> axum::response::Response {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "error": { "code": -32001, "message": "Unauthorized: invalid or missing Bearer token" },
        "id": null
    });
    (StatusCode::UNAUTHORIZED, Json(body)).into_response()
}

/// Build the axum router for the A2A gateway.
pub fn build_router(state: A2aState, allowed_origins: &[String]) -> Router {
    let cors = if allowed_origins.is_empty() {
        CorsLayer::new()
    } else {
        let origins: Vec<_> = allowed_origins
            .iter()
            .filter_map(|o| o.parse().ok())
            .collect();
        CorsLayer::new().allow_origin(AllowOrigin::list(origins))
    };

    // Auth-protected JSON-RPC endpoint
    let protected = Router::new()
        .route("/a2a/v1", post(handle_jsonrpc))
        .route("/a2a/routes", get(routes_http::handle_routes))
        .route("/gui/events", get(handler::gui_stream::handle_events))
        .route("/gui/events/ws", get(handler::gui_stream::handle_events_ws))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_bearer,
        ))
        // An upload carries a file, base64'd, so this route needs more than
        // axum's 2 MB default. The ceiling is the sender's own constant
        // (`ui_core::attachments`), and it is applied to the AUTHENTICATED
        // router only: pairing stays on the default, and so does every public
        // endpoint (#3319).
        .layer(DefaultBodyLimit::max(
            crate::ui_core::attachments::MAX_UPLOAD_BODY_BYTES,
        ));

    // Public endpoints (discovery + health + pairing). Pairing is
    // unauthenticated by design — the one-time code IS the credential —
    // and rate-limited by a from_fn layer ahead of body extraction (so
    // malformed-JSON 400s still pay the toll; see pairing_http).
    Router::new()
        .route("/.well-known/agent.json", get(get_agent_card))
        .route("/a2a/health", get(health_check))
        .route("/a2a/pair", post(pairing_http::handle_pair))
        .route_layer(middleware::from_fn_with_state(
            state.pair_hits.clone(),
            pairing_http::pair_rate_limit,
        ))
        .merge(protected)
        .layer(cors)
        .with_state(state)
}

/// Refuse an a2a bind that would be an open, unauthenticated gate.
///
/// The bearer token is the ONLY authorization boundary in front of the agent's
/// full tool surface: `send`/`stream` run the agent with tools for any caller
/// that clears `require_bearer`, and that middleware lets everyone through when
/// no key is set. Loopback is safe (only same-box callers reach the port); any
/// other bind with no key is an open tool-capable gate (#1473).
///
/// `Ok(())` means safe to start. A bind string that is not a bare IP never
/// parses into the `SocketAddr` the server needs either, so treating a parse
/// miss as "not loopback" only ever fails safe.
pub(crate) fn check_gate_authenticated(bind: &str, api_key: Option<&str>) -> Result<(), String> {
    if api_key.is_some() {
        return Ok(());
    }
    let loopback = bind
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false);
    if loopback {
        return Ok(());
    }
    Err(format!(
        "bind is '{bind}' (not loopback) with no api_key set, which would expose the agent's \
         full tool surface unauthenticated. Set [a2a].api_key, or bind to 127.0.0.1 (#1473)."
    ))
}

/// Start the A2A gateway server.
///
/// Runs as a background task — call from `tokio::spawn`.
///
/// If `ready` is provided, signals `Ok(())` once the socket is bound and
/// listening (or immediately if A2A is disabled), or signals `Err` if gate
/// validation, address parsing, or socket binding fails.
/// The socket is bound and listening when `ready` resolves `Ok(())`, so any
/// incoming connection is queued by the kernel accept queue and reaches the gateway.
pub async fn start_server(
    config: &A2aConfig,
    agent_service: Arc<AgentService>,
    service_context: ServiceContext,
    ready: Option<tokio::sync::oneshot::Sender<anyhow::Result<()>>>,
) -> anyhow::Result<()> {
    if !config.enabled {
        tracing::info!("A2A gateway disabled in config");
        if let Some(tx) = ready {
            let _ = tx.send(Ok(()));
        }
        return Ok(());
    }

    // The bearer token is the ONLY authorization boundary in front of the
    // agent's full tool surface here: `send`/`stream` run the agent with tools
    // for any caller that gets past this middleware, and `require_bearer` lets
    // everyone through when no key is set. That is fine on loopback, where only
    // same-box callers can reach the port. It is an open, unauthenticated,
    // tool-capable gate the moment the bind leaves loopback. Refuse rather than
    // start silently open (#1473). A hostname bind that is not a bare IP never
    // parsed into the SocketAddr below either, so treating a parse miss as
    // "not loopback" only ever fails safe.
    if let Err(reason) = check_gate_authenticated(&config.bind, config.api_key.as_deref()) {
        let msg = anyhow::anyhow!("A2A gateway refuses to start: {reason}");
        if let Some(tx) = ready {
            let _ = tx.send(Err(anyhow::anyhow!("{msg}")));
        }
        anyhow::bail!(msg);
    }

    // Restore any in-flight tasks from the database
    let task_store = handler::new_task_store();
    let persisted = super::persistence::load_active_tasks(&service_context.pool()).await;
    if !persisted.is_empty() {
        let mut store = task_store.write().await;
        for task in persisted {
            tracing::info!(
                "A2A: Restored task {} (state: {:?})",
                task.id,
                task.status.state
            );
            store.insert(task.id.clone(), task);
        }
    }

    let state = A2aState {
        task_store,
        cancel_store: handler::new_cancel_store(),
        host: config.bind.clone(),
        port: config.port,
        agent_service,
        service_context,
        api_key: config.api_key.clone(),
        pairing: PairingStore::new(PairingStore::default_path()),
        pair_hits: pairing_http::new_pair_hits(),
        remote_state_dir: crate::remote::tunnel::default_state_dir(),
    };

    // The reaper owns the same state dir the tunnel records into; capture it
    // before the router takes ownership of `state` (#2537).
    let reaper_dir = state.remote_state_dir.clone();
    let app = build_router(state, &config.allowed_origins);
    let addr: SocketAddr = match format!("{}:{}", config.bind, config.port).parse() {
        Ok(addr) => addr,
        Err(e) => {
            let err = anyhow::anyhow!("Invalid A2A gateway address: {}", e);
            if let Some(tx) = ready {
                let _ = tx.send(Err(anyhow::anyhow!("{err}")));
            }
            return Err(err);
        }
    };

    tracing::info!("A2A Gateway starting on http://{}", addr);
    tracing::info!("   Agent Card: http://{}/.well-known/agent.json", addr);
    tracing::info!("   JSON-RPC:   http://{}/a2a/v1", addr);

    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            let err = anyhow::anyhow!("A2A bind failed: {e}");
            if let Some(tx) = ready {
                let _ = tx.send(Err(anyhow::anyhow!("{err}")));
            }
            return Err(err);
        }
    };

    if let Some(tx) = ready {
        let _ = tx.send(Ok(()));
    }

    // A forgotten `connect` holds a public hostname until something stops it.
    // Nothing else in the daemon has a reason to look at the tunnel again, so
    // the stop condition is this timer (#2537).
    crate::remote::tunnel::spawn_idle_reaper(reaper_dir);

    // ConnectInfo makes the socket peer available to the pairing rate
    // limiter, which trusts forwarded IP headers ONLY from loopback
    // peers (the local tunnel proxy) and keys everyone else by their
    // real address.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;

    Ok(())
}

/// GET /.well-known/agent.json — Agent Card discovery.
async fn get_agent_card(State(state): State<A2aState>) -> Json<AgentCard> {
    let registry = state.agent_service.tool_registry();
    let card = agent_card::build_agent_card(&state.host, state.port, Some(registry));
    Json(card)
}

/// The per-session reads a narrowed credential targets by id: the wire
/// methods whose params carry a `sessionId`. `session/list` and
/// `session/topics` target nothing (a whole column / the whole grouping),
/// so their handlers filter by the selection instead. The send verbs
/// resolve a context to its bound session; a co-work credential cannot
/// reach them in v1 (cowork grants no send, the scope gate refuses first),
/// and this arm is the second wall for a credential that ever holds both
/// (#3447).
const SESSION_TARGETED: &[&str] = &[
    "session/transcript",
    "session/facts",
    "session/plan",
    "session/topic-info",
    "session/previews",
    "session/files",
];

/// The co-work selection gate (#3447): why a narrowed credential may not
/// run `method` with `params`, or `None` to pass. `All` passes everything
/// in one match, so the pre-cowork surface pays one extra enum test.
/// Refusals reuse the scope error code: from the caller's side, "this
/// credential does not cover that session" is the same shape as "this
/// credential does not cover that method".
async fn selection_refusal(
    selection: &Selection,
    method: &str,
    params: &serde_json::Value,
    service_context: &ServiceContext,
) -> Option<String> {
    if matches!(selection, Selection::All) {
        return None;
    }
    let narrowed = |sid: &str| {
        (!selection.allows(sid))
            .then(|| format!("session {sid} is outside this pairing's selection"))
    };
    match method {
        m if SESSION_TARGETED.contains(&m) => {
            let sid = params.get("sessionId")?.as_str()?;
            narrowed(sid)
        }
        // A send targets the session its context is bound to; the named
        // bind (`opencrabs.sessionId` metadata) targets one directly. An
        // unbound context opens a fresh session: nothing selected to
        // protect, the scope gate already decided whether the peer may
        // write at all.
        "message/send" | "message/stream" => {
            let named = params
                .get("message")
                .and_then(|m| m.get("metadata"))
                .and_then(|m| m.get(crate::a2a::types::SESSION_ID_METADATA_KEY))
                .and_then(|v| v.as_str());
            if let Some(sid) = named {
                return narrowed(sid.trim());
            }
            let cid = params.get("contextId")?.as_str()?;
            crate::a2a::persistence::lookup_session_for_context(&service_context.pool(), cid)
                .await
                .and_then(|sid| narrowed(&sid.to_string()))
        }
        _ => None,
    }
}

/// POST /a2a/v1 -- JSON-RPC 2.0 endpoint.
/// Returns JSON for most methods, SSE stream for `message/stream`.
async fn handle_jsonrpc(
    State(state): State<A2aState>,
    Extension(granted): Extension<GrantedScopes>,
    Json(req): Json<JsonRpcRequest>,
) -> axum::response::Response {
    // An authenticated call is the definition of "this tunnel is in use", and
    // it is what keeps the idle reaper from stopping a tunnel somebody is
    // talking to (#2537).
    crate::remote::tunnel::note_traffic(&state.remote_state_dir);

    if req.jsonrpc != "2.0" {
        return (
            StatusCode::OK,
            Json(JsonRpcResponse::error(
                req.id,
                error_codes::INVALID_REQUEST,
                "Invalid JSON-RPC version, expected 2.0",
            )),
        )
            .into_response();
    }

    // Scope gate BEFORE any dispatch (and before the stream branch, so
    // message/stream is covered). Unknown methods fall through to the
    // dispatcher's MethodNotFound — credentials don't change that.
    if let Some(required) = scope_for_method(&req.method)
        && !method_allowed(&granted.scopes, &req.method)
    {
        return (
            StatusCode::OK,
            Json(JsonRpcResponse::error(
                req.id,
                error_codes::INSUFFICIENT_SCOPE,
                format!("insufficient scope: {required} required"),
            )),
        )
            .into_response();
    }

    // Co-work selection gate (#3447), on top of the scope gate: a narrowed
    // credential may target only the sessions its pairing picked. Before
    // the stream branch, so message/stream is covered the same way.
    if let Some(reason) = selection_refusal(
        &granted.selection,
        &req.method,
        &req.params,
        &state.service_context,
    )
    .await
    {
        return (
            StatusCode::OK,
            Json(JsonRpcResponse::error(
                req.id,
                error_codes::INSUFFICIENT_SCOPE,
                reason,
            )),
        )
            .into_response();
    }

    // message/stream returns SSE instead of JSON
    if req.method == "message/stream" {
        return handle_stream(state, req).await;
    }

    // Owner-only slash commands on `message/send` follow the credential
    // (#3366): see `slash::owner_from_scopes` for why the bar is `a2a:manage`.
    let is_owner = handler::slash::owner_from_scopes(&granted.scopes);
    let response = handler::dispatch(
        req,
        state.task_store,
        state.cancel_store,
        state.agent_service,
        state.service_context.clone(),
        is_owner,
        granted.selection,
    )
    .await;
    (StatusCode::OK, Json(response)).into_response()
}

/// Handle `message/stream` -- returns an SSE stream of task updates.
async fn handle_stream(state: A2aState, req: JsonRpcRequest) -> axum::response::Response {
    match handler::stream::handle_stream_message(
        req.id,
        req.params,
        state.task_store,
        state.cancel_store,
        state.agent_service,
        state.service_context,
    )
    .await
    {
        Ok((id, rx)) => {
            let stream = stream::unfold((id, rx), |(id, mut rx)| async move {
                let event = rx.recv().await?;
                let result = serde_json::to_value(&event).unwrap_or_default();
                let rpc_response = JsonRpcResponse::success(id.clone(), result);
                let data = serde_json::to_string(&rpc_response).unwrap_or_default();
                let sse_event = Ok::<_, std::convert::Infallible>(sse::Event::default().data(data));
                Some((sse_event, (id, rx)))
            });
            Sse::new(stream).into_response()
        }
        Err(error_response) => (StatusCode::OK, Json(error_response)).into_response(),
    }
}

/// GET /a2a/health — Health check. Public; the optional `routes`/`host_id`
/// block appears ONLY for a valid read-scoped bearer when an api_key is
/// configured (announcement privacy invariant — see `routes_http`).
async fn health_check(
    State(state): State<A2aState>,
    headers: axum::http::HeaderMap,
) -> Json<serde_json::Value> {
    let mut body = serde_json::json!({
        "status": "ok",
        "version": crate::VERSION,
        "protocol": "A2A",
        "protocol_version": "1.0",
        "provider": "OpenCrabs Community"
    });
    if state.api_key.is_some()
        && credential_scopes(&state, bearer_from_headers(&headers))
            .is_some_and(|s| allows(&s, crate::remote::scopes::SCOPE_READ))
    {
        match routes_http::announced_routes(&state) {
            Ok((host_id, routes)) => {
                body["host_id"] = serde_json::json!(host_id);
                body["routes"] = serde_json::to_value(&routes).unwrap_or_default();
            }
            Err(e) => tracing::warn!("health route announcement failed: {e:#}"),
        }
    }
    Json(body)
}
