//! Read-side JSON-RPC methods the instance rail calls on a remote crab:
//! `session/list`, `session/transcript`, `session/facts`, `session/plan`,
//! `session/topic-info` and `tasks/list`.
//!
//! All three are `a2a:read`. None of them mutates: a paired window may look
//! at another crab's work, it may not change it. Sending stays behind
//! `a2a:send`.
//!
//! The wire shape is deliberately flat and boring. The rail draws a list of
//! sessions and a transcript; anything it does not draw is not sent, because
//! every field here is a field a remote peer gets to read.

use super::TaskStore;
use crate::a2a::persistence;
use crate::a2a::types::*;
use crate::brain::agent::service::AgentService;
use crate::db::repository::SessionListOptions;
use crate::remote::pairing::Selection;
use crate::services::{MessageService, ServiceContext, SessionService};
use serde::Deserialize;
use std::sync::Arc;

/// Sessions returned when the caller does not ask for a page size.
const DEFAULT_SESSION_LIMIT: usize = 50;
/// Upper bound on any page. A remote asking for "everything" gets a page,
/// not the database: an unbounded list is a memory spike on the host.
const MAX_LIMIT: usize = 200;
/// Transcript pages are message counts, and a transcript row can be large.
const DEFAULT_TRANSCRIPT_LIMIT: usize = 40;

fn clamp_limit(requested: Option<usize>, default: usize) -> usize {
    requested.unwrap_or(default).clamp(1, MAX_LIMIT)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ListSessionsParams {
    limit: Option<usize>,
    offset: Option<usize>,
    include_archived: bool,
    /// Case-insensitive substring match on the title.
    query: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranscriptParams {
    session_id: String,
    limit: Option<usize>,
    /// Page backwards: only messages strictly older than this sequence.
    before_sequence: Option<i32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ListTasksParams {
    limit: Option<usize>,
    /// Only tasks created for this A2A context.
    context_id: Option<String>,
}

/// `session/list` — the rail's session column.
///
/// Returns the fields the strip draws plus the ones a human needs to tell two
/// similar titles apart: model, provider and the working directory's last
/// segment. Ordering is the repository's (most recently updated first), which
/// is what "what is this crab working on" means. `parentId` names the session a
/// topic hangs off, null for a top-level chat (#3393). `pinned` says whether
/// the favorites sidecar holds the row and `projectId` which project it sits
/// in, null for none (#3409): a paired window draws the host's pin and offers
/// Pin / Unpin by what the host stored.
pub async fn handle_list_sessions(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
    selection: Selection,
) -> JsonRpcResponse {
    let p: ListSessionsParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };

    let options = SessionListOptions {
        include_archived: p.include_archived,
        limit: Some(clamp_limit(p.limit, DEFAULT_SESSION_LIMIT)),
        offset: p.offset.unwrap_or(0),
        query: p.query,
        include_subagents: false,
    };

    // The parent of every row (#3393), from the same `topic_parents()` the
    // local rail and `session/topics` read, so a paired window can hang a topic
    // off its parent instead of painting it as one more loose row.
    let parents = crate::db::repository::SessionRepository::new(service_context.pool())
        .topic_parents()
        .await;
    let service = SessionService::new(service_context);
    // The pinned set (#3409), the sidecar this host's own rail reads. A pin is
    // a decoration on a row, not the row: a failed read serves every row
    // unpinned and says so in the log, the way the local rail keeps its rows
    // when its favorites read fails.
    let pinned: std::collections::HashSet<String> = match service.session_favorites().await {
        Ok(ids) => ids.into_iter().collect(),
        Err(e) => {
            tracing::warn!("session/list: favorites read: {e:#}");
            std::collections::HashSet::new()
        }
    };
    let sessions = service.list_sessions(options).await;

    // A failed parent read fails the list rather than serving every row as
    // top-level: a rail painted flat and called the host's truth is the bug
    // this key exists to end.
    let parents: std::collections::HashMap<uuid::Uuid, uuid::Uuid> = match parents {
        Ok(pairs) => pairs.into_iter().collect(),
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not list sessions: {e}"),
            );
        }
    };

    match sessions {
        Ok(rows) => {
            // Co-work (#3447): a narrowed caller sees only the sessions its
            // pairing picked. `All` passes every row through one match.
            let rows: Vec<_> = rows
                .into_iter()
                .filter(|s| selection.allows(&s.id.to_string()))
                .collect();
            let items: Vec<serde_json::Value> = rows
                .iter()
                .map(|s| {
                    let sid = s.id.to_string();
                    let is_pinned = pinned.contains(&sid);
                    serde_json::json!({
                        "id": sid,
                        "title": s.title.clone().unwrap_or_default(),
                        "model": s.model,
                        "provider": s.provider_name,
                        "updatedAt": s.updated_at.to_rfc3339(),
                        "createdAt": s.created_at.to_rfc3339(),
                        "archived": s.archived_at.is_some(),
                        "workingDirectory": s.working_directory,
                        "tokenCount": s.token_count,
                        // Null for a top-level chat (#3393).
                        "parentId": parents.get(&s.id).map(|p| p.to_string()),
                        // #3409: the host's pin and project for this row.
                        "pinned": is_pinned,
                        "projectId": s.project_id.map(|p| p.to_string()),
                    })
                })
                .collect();
            JsonRpcResponse::success(id, serde_json::json!({ "sessions": items }))
        }
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not list sessions: {e}"),
        ),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FactsParams {
    session_id: String,
}

/// `session/facts` — where one session works, and what it is answering with.
///
/// The window's footer names a place and a branch, its model chip names a
/// provider pair, and its context gauge needs the window the session's model
/// was built for. All four are facts of the machine that OWNS the session: a
/// remote window reading them locally names this machine, which is the bug
/// (#3313). The branch is resolved by walking `.git/HEAD` rather than spawning
/// `git`, so the answer costs one small file read on the host.
///
/// Read-only and `a2a:read`: it names a directory and a branch, nothing that
/// lives inside them.
pub async fn handle_session_facts(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: Arc<AgentService>,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: FactsParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let session_id = match uuid::Uuid::parse_str(&p.session_id) {
        Ok(u) => u,
        Err(_) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "session_id must be a UUID".to_string(),
            );
        }
    };
    let known = SessionService::new(service_context)
        .get_session(session_id)
        .await;
    let session = match known {
        Ok(Some(session)) => session,
        Ok(None) => {
            return JsonRpcResponse::error(
                id,
                error_codes::TASK_NOT_FOUND,
                format!("Session not found: {}", p.session_id),
            );
        }
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not read session: {e}"),
            );
        }
    };
    let cwd = agent_service.get_working_directory_for_session(session_id);
    let (provider, model) = agent_service.provider_pair_for_session(session_id);
    JsonRpcResponse::success(
        id,
        serde_json::json!({
            "sessionId": p.session_id,
            "workingDirectory": cwd.display().to_string(),
            "branch": crate::utils::git_branch::current_branch(&cwd),
            "contextWindow": agent_service.context_limit_for_session(session_id),
            "provider": provider,
            "model": model,
            "tokenCount": session.token_count,
        }),
    )
}

/// `session/transcript` — the panel's read-only view of one session.
///
/// Oldest-first within the page, like the local transcript, so the rail can
/// append without re-sorting. `before_sequence` pages backwards for a long
/// session; without it the newest page is returned.
pub async fn handle_transcript(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: TranscriptParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };

    let session_id = match uuid::Uuid::parse_str(&p.session_id) {
        Ok(u) => u,
        Err(_) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "session_id must be a UUID".to_string(),
            );
        }
    };

    let messages = MessageService::new(service_context.clone());
    let limit = clamp_limit(p.limit, DEFAULT_TRANSCRIPT_LIMIT);

    // A missing session and an empty one look the same on the wire, so check
    // the session exists first: "no such session" is a different thing to
    // tell the human than "this session has no messages yet".
    // The pool is taken before the context is handed to the service: the
    // context is moved in there, and the transcript still needs the pool to
    // resolve which A2A context the session belongs to (#3133).
    let pool = service_context.pool();
    let known = SessionService::new(service_context)
        .get_session(session_id)
        .await;
    let session_title = match known {
        Ok(Some(session)) => session.title.clone().unwrap_or_default(),
        Ok(None) => {
            return JsonRpcResponse::error(
                id,
                error_codes::TASK_NOT_FOUND,
                format!("Session not found: {}", p.session_id),
            );
        }
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not read session: {e}"),
            );
        }
    };

    let rows = match p.before_sequence {
        Some(before) => {
            messages
                .list_messages_before_sequence(session_id, before, limit)
                .await
        }
        None => messages.list_messages_for_session(session_id).await,
    };

    match rows {
        Ok(mut rows) => {
            if p.before_sequence.is_none() && rows.len() > limit {
                // Keep the newest page, preserving oldest-first order.
                rows.drain(0..rows.len() - limit);
            }
            // The chips under the rows (#3367), one query for the page. A
            // failed read is no chips, never a failed transcript (#2825): a
            // reaction is a decoration on a row.
            let ids: Vec<uuid::Uuid> = rows.iter().map(|m| m.id).collect();
            let mut reactions = messages.reactions_for(&ids).await.unwrap_or_else(|e| {
                tracing::warn!("session/transcript: reactions load: {e:#}");
                std::collections::HashMap::new()
            });
            let items: Vec<serde_json::Value> = rows
                .iter()
                .map(|m| {
                    serde_json::json!({
                        "id": m.id.to_string(),
                        "role": m.role,
                        "content": m.content,
                        "sequence": m.sequence,
                        "createdAt": m.created_at.to_rfc3339(),
                        // Everything the transcript painter needs to draw the
                        // row the way this machine's own chat draws it. These
                        // lived only in this database, so a remote reader got
                        // a flattened version of the conversation: no thinking
                        // block, no ctx/rate footer, no tool count, no turn
                        // duration (Daniel, 21 Nov: "a UI nao parece ser a
                        // mesma"). The window is not the place to re-derive
                        // them, and it cannot: the provider's prompt size and
                        // the settled turn's own rate are measurements that
                        // only the host took.
                        //
                        // All of them are `Option` and all of them travel as
                        // `null` on a row that never reached its settle, which
                        // is the honest answer for a turn still in flight. A
                        // client that predates this keeps working: it ignores
                        // keys it does not know.
                        "thinking": m.thinking,
                        "durationSecs": m.duration_secs,
                        "ctxWindow": m.ctx_window,
                        "tokensPerSec": m.tokens_per_sec,
                        "toolCalls": m.tool_calls,
                        "inputTokens": m.input_tokens,
                        "continuation": m.continuation,
                        // `[{emoji, count}]`, first used first; empty when
                        // nobody reacted (#3367).
                        "reactions": reactions
                            .remove(&m.id)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(emoji, count)| {
                                serde_json::json!({ "emoji": emoji, "count": count })
                            })
                            .collect::<Vec<_>>(),
                    })
                })
                .collect();
            // The A2A context this session is bound to, if any. It is what
            // `message/send` needs to append to *this* session instead of
            // minting a context (and with it a session) per message; the client
            // cannot derive it, and guessing would either fork the
            // conversation or write into a stranger's (#3133).
            let context_id = persistence::lookup_context_for_session(&pool, session_id).await;
            JsonRpcResponse::success(
                id,
                // `title` rides along because the panel's banner names the
                // conversation it is reading, and the client cannot invent it:
                // the rail's title is the list's, which may be stale by a
                // rename. The reader copies the host's answer.
                serde_json::json!({
                    "sessionId": p.session_id,
                    "title": session_title,
                    "contextId": context_id,
                    "messages": items,
                }),
            )
        }
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not read transcript: {e}"),
        ),
    }
}

/// `tasks/list` — the fallback when a crab has no session to show.
///
/// Newest first. This is what the rail uses when the host runs in a mode
/// without a session database (a pure A2A peer), so the strip still shows
/// something true instead of an empty column.
pub async fn handle_list_tasks(
    id: serde_json::Value,
    params: serde_json::Value,
    store: TaskStore,
) -> JsonRpcResponse {
    let p: ListTasksParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };

    let limit = clamp_limit(p.limit, DEFAULT_SESSION_LIMIT);
    let tasks = store.read().await;

    let mut rows: Vec<&Task> = tasks
        .values()
        .filter(|t| match &p.context_id {
            Some(ctx) => t.context_id.as_deref() == Some(ctx.as_str()),
            None => true,
        })
        .collect();

    rows.sort_by(|a, b| {
        let at = a.status.timestamp.as_deref().unwrap_or("");
        let bt = b.status.timestamp.as_deref().unwrap_or("");
        bt.cmp(at).then_with(|| b.id.cmp(&a.id))
    });
    rows.truncate(limit);

    let items: Vec<serde_json::Value> = rows
        .iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "contextId": t.context_id,
                "state": format!("{:?}", t.status.state),
                "timestamp": t.status.timestamp,
            })
        })
        .collect();

    JsonRpcResponse::success(id, serde_json::json!({ "tasks": items }))
}

/// The largest answer this method will send: every icon the host reads, plus
/// base64 overhead, under one ceiling. The per-file cap is the picker's own
/// (5MB), but nothing bounded the COUNT, and a host with a couple of hundred
/// custom icons would build a response an order of magnitude larger than the
/// transcript page it is capped at (#3315). Images past the ceiling are
/// skipped, so the rows fall back to their platform mark rather than the
/// whole read failing.
const MAX_IMAGES_BYTES: usize = 8 * 1024 * 1024;

/// Read every custom image the stored values name, as `(stored, base64)`.
/// A missing, oversized or unreadable file is skipped, not fatal: the row
/// falls back to its platform mark, exactly like the local cache does.
///
/// The path comes from [`crate::ui_core::icon_store::stored_image_path`], the
/// same resolver the window's paint uses, so what a peer may read is exactly
/// what the store is allowed to hold: a bare filename under `gui-icons/`,
/// never a path (#2790, #3315).
fn icon_image_payload(icons: &[(uuid::Uuid, String)]) -> Vec<(String, String)> {
    use base64::Engine as _;
    let mut images = Vec::new();
    let mut sent = 0usize;
    for (_, stored) in icons {
        let Some(path) = crate::ui_core::icon_store::stored_image_path(stored) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.len() as u64 > crate::ui_core::icon_store::MAX_IMAGE_BYTES {
            continue;
        }
        if sent + bytes.len() > MAX_IMAGES_BYTES {
            break;
        }
        sent += bytes.len();
        images.push((
            stored.clone(),
            base64::engine::general_purpose::STANDARD.encode(&bytes),
        ));
    }
    images
}

/// `session/topics`: the topic grouping the rail organises by (#3315).
///
/// Topics, their parents, the closed set and every icon are all one read on
/// the host: a remote window that skipped this surface could not tell a topic
/// from a loose conversation, because the early return painted its rows flat.
/// The four answers come from the same repository calls the local loader uses,
/// so the grouping cannot drift between the local and the remote panel.
///
/// Custom image icons ride the same answer as base64: a stored `img:` value
/// names a file under the host's icon store, and without the bytes the remote
/// window would fall back to a default mark. The read resolves that value with
/// the same [`crate::ui_core::icon_store`] the window's paint uses, so only a
/// bare filename is ever opened, never a path (#2790), each file is capped at
/// the picker's own 5MB, and the whole image set is capped by
/// [`MAX_IMAGES_BYTES`] above.
///
/// It takes no parameters: the grouping is the host's whole ledger, and a peer
/// has no way to ask for part of it. Params are ignored rather than refused so
/// a call that sends none (or null) still answers.
///
/// Read-only and `a2a:read`.
pub async fn handle_session_topics(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
    selection: Selection,
) -> JsonRpcResponse {
    let _ = params;
    let repo = crate::db::repository::SessionRepository::new(service_context.pool());
    let (topics, parents, closed, icons) = (
        repo.topic_enabled_ids().await,
        repo.topic_parents().await,
        repo.closed_ids().await,
        repo.topic_icons().await,
    );
    // Any of the four reads failing is one answer: the peer is told the grouping
    // is unavailable, never served a partial grouping that would paint half a
    // rail flat and call it the host's truth. The first error names the cause;
    // all four share `anyhow::Error`, so `or` keeps whichever failed first.
    let (topics, parents, closed, icons) = match (topics, parents, closed, icons) {
        (Ok(a), Ok(b), Ok(c), Ok(d)) => (a, b, c, d),
        (a, b, c, d) => {
            let cause = a.err().or(b.err()).or(c.err()).or(d.err());
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!(
                    "Could not read topic state: {}",
                    cause.map(|e| e.to_string()).unwrap_or_default()
                ),
            );
        }
    };
    // Co-work (#3447): a narrowed caller sees the grouping of only the
    // sessions its pairing picked. A topic hangs off its parent, so a
    // selected topic keeps its parent row even when the parent itself was
    // not picked: the rail needs it to draw the grouping.
    let visible = |id: &uuid::Uuid| selection.allows(&id.to_string());
    let topics: Vec<_> = topics.into_iter().filter(|id| visible(id)).collect();
    let closed: Vec<_> = closed.into_iter().filter(|id| visible(id)).collect();
    let icons: Vec<_> = icons.into_iter().filter(|(id, _)| visible(id)).collect();
    let parents: Vec<_> = parents
        .into_iter()
        .filter(|(topic, _)| visible(topic))
        .collect();
    let images = icon_image_payload(&icons);
    JsonRpcResponse::success(
        id,
        serde_json::json!({
            "topics": topics.iter().map(|u| u.to_string()).collect::<Vec<_>>(),
            "parents": parents
                .iter()
                .map(|(topic, parent)| serde_json::json!({
                    "topic": topic.to_string(),
                    "parent": parent.to_string(),
                }))
                .collect::<Vec<_>>(),
            "closed": closed.iter().map(|u| u.to_string()).collect::<Vec<_>>(),
            "icons": icons
                .iter()
                .map(|(id, icon)| serde_json::json!({
                    "sessionId": id.to_string(),
                    "icon": icon,
                }))
                .collect::<Vec<_>>(),
            "images": images
                .iter()
                .map(|(stored, data)| serde_json::json!({
                    "stored": stored,
                    "dataBase64": data,
                }))
                .collect::<Vec<_>>(),
        }),
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TopicInfoParams {
    session_id: String,
}

/// `session/topic-info`: one session's info panel, the chat menu's View info
/// on a paired window (#3410). The same `SessionService::topic_info` the
/// window's own panel reads: the parent's title, when the session was made and
/// how many rows it holds. `info` is null for a session this host does not
/// have, which is what the local read answers too.
///
/// Read-only and `a2a:read`, like `session/topics`: a title, a stamp and a
/// count, less than the transcript `read` already opens.
pub async fn handle_session_topic_info(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: TopicInfoParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let session_id = match uuid::Uuid::parse_str(&p.session_id) {
        Ok(u) => u,
        Err(_) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "sessionId must be a UUID".to_string(),
            );
        }
    };
    match SessionService::new(service_context)
        .topic_info(session_id)
        .await
    {
        Ok(info) => JsonRpcResponse::success(id, serde_json::json!({ "info": info })),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not read topic info: {e:#}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_size_is_clamped_to_the_ceiling() {
        assert_eq!(clamp_limit(None, 50), 50);
        assert_eq!(clamp_limit(Some(0), 50), 1);
        assert_eq!(clamp_limit(Some(10_000), 50), MAX_LIMIT);
        assert_eq!(clamp_limit(Some(12), 50), 12);
    }

    #[test]
    fn transcript_params_require_a_session_id() {
        // camelCase on the wire, snake_case in the struct: the rename is what
        // the client's `sessionId` depends on, so it is asserted here.
        let ok: Result<TranscriptParams, _> = serde_json::from_value(serde_json::json!({
            "sessionId": "3f1a2b3c-0000-4000-8000-000000000000"
        }));
        assert!(ok.is_ok());
        let missing: Result<TranscriptParams, _> = serde_json::from_value(serde_json::json!({}));
        assert!(missing.is_err());
    }

    #[test]
    fn list_sessions_params_default_to_the_first_page() {
        let p: ListSessionsParams = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(p.limit, None);
        assert_eq!(p.offset, None);
        assert!(!p.include_archived);
        assert!(p.query.is_none());
    }

    #[test]
    fn list_tasks_params_accept_a_context_filter() {
        let p: ListTasksParams =
            serde_json::from_value(serde_json::json!({ "contextId": "abc", "limit": 5 })).unwrap();
        assert_eq!(p.context_id.as_deref(), Some("abc"));
        assert_eq!(p.limit, Some(5));
    }
}

/// `session/plan` params: the session whose plan file should be read.
#[derive(Deserialize)]
struct PlanParams {
    session: String,
}

/// `session/plan`: the host's own plan for one session (#3321).
///
/// The plan lives in a path only the host can derive (the project dir when the
/// session is bound to one, the profile's `session/` fallback when it is not),
/// so the answer is the DOCUMENT, not the path. Parsing it here, with the same
/// loader the host's own window and TUI use, means the client never grows a
/// second copy of the normalization rules (legacy statuses, the #20 approval
/// demotion, terminal statuses): whatever the host's strip would draw is what
/// travels. `null` is a session that has no plan, not a failure.
pub async fn handle_session_plan(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: PlanParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let session = match uuid::Uuid::parse_str(&p.session) {
        Ok(s) => s,
        Err(_) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "session must be a UUID".to_string(),
            );
        }
    };
    let pool = service_context.pool();
    // Same resolution as the window's `spawn_plan_path`: the project dir when
    // the session is bound to a project, the profile `session/` dir otherwise.
    let dir = crate::utils::plan_files::project_session_dir(session, &pool)
        .await
        .unwrap_or_else(|| crate::config::opencrabs_home().join("session"));
    let path = dir.join(format!(".opencrabs_plan_{session}.json"));
    let plan = crate::utils::plan_files::load_plan_from_path(&path);
    match serde_json::to_value(plan) {
        Ok(plan) => JsonRpcResponse::success(id, serde_json::json!({ "plan": plan })),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not serialize the plan: {e}"),
        ),
    }
}

/// `session/files` params: the session whose tracked files the card lists.
#[derive(Deserialize)]
struct FilesParams {
    session: String,
}

/// `session/files`: the files one session tracked, for a paired window's
/// Files card (#3367).
///
/// Listed by [`crate::services::session_files::list_on_pool`], the reader the
/// window's own Files screen runs, so the host's rows are the rows its own
/// window would draw. The only input is a session id, parsed as a UUID: the
/// answer is that session's ledger rows, a path and a size each, and nothing
/// here opens a path the caller names, so there is no path to escape with.
/// A session the host does not know has no rows, which is what the local
/// card shows too.
///
/// Read-only and `a2a:read`.
pub async fn handle_session_files(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: FilesParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let Ok(session) = uuid::Uuid::parse_str(&p.session) else {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            "session must be a UUID".to_string(),
        );
    };
    let files =
        match crate::services::session_files::list_on_pool(service_context.pool(), session).await {
            Ok(files) => files,
            Err(e) => {
                return JsonRpcResponse::error(
                    id,
                    error_codes::INTERNAL_ERROR,
                    format!("Could not list the session's files: {e:#}"),
                );
            }
        };
    match serde_json::to_value(&files) {
        Ok(files) => JsonRpcResponse::success(id, serde_json::json!({ "files": files })),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Could not encode the files: {e}"),
        ),
    }
}

/// `session/previews` params: the rows the peer's rail is actually drawing.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewParams {
    ids: Vec<String>,
}

/// How many previews one call may answer for. The rail shows a page at a time
/// and asks for the ids it holds, so a peer never needs more than a page; the
/// cap keeps a hostile or buggy caller from turning one call into a read of
/// the whole ledger.
const MAX_PREVIEW_IDS: usize = 200;

/// `session/previews`: the one-line message preview under each of the peer's
/// rail rows (#3335).
///
/// The preview is this machine's newest `user`/`assistant` row per session, so
/// a peer asking for it must ask the machine that owns those rows. Before this
/// method the window refused the read on a remote and drew the cards blank
/// (#3316): the ids came from the host's list but the query ran against this
/// machine's `messages` table, where those ids do not exist.
///
/// The line is built by [`crate::ui_core::session_preview::preview_line`], the
/// same function the local rail uses, so the flattening of reasoning markers,
/// tool ledgers and fenced blocks that Daniel saw raw on a card ("caracteres
/// esquisitos", 21 Nov) happens once and identically on both sides. The host
/// sends the finished line rather than the role and text: the raw content is
/// the longest thing a card could carry, and the peer has no use for what the
/// flattening exists to remove.
///
/// Ids the caller sends that are not UUIDs are dropped rather than refused,
/// and the answer is capped at [`MAX_PREVIEW_IDS`]: a session the host does
/// not know simply gets no line, which is what the local rail does too.
///
/// Read-only and `a2a:read`.
pub async fn handle_session_previews(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: PreviewParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let ids: Vec<uuid::Uuid> = p
        .ids
        .iter()
        .filter_map(|s| uuid::Uuid::parse_str(s).ok())
        .take(MAX_PREVIEW_IDS)
        .collect();
    if ids.is_empty() {
        return JsonRpcResponse::success(id, serde_json::json!({ "previews": [] }));
    }
    let repo = crate::db::repository::MessageRepository::new(service_context.pool());
    let previews = match repo.last_messages_for(&ids).await {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not read the message previews: {e}"),
            );
        }
    };
    // Sorted so the same ledger answers the same way twice: the map's own
    // order is random per process, and a peer that diffs two refreshes would
    // otherwise see the rows move with no change behind it.
    let mut rows: Vec<serde_json::Value> = previews
        .iter()
        .map(|(session, p)| {
            serde_json::json!({
                "sessionId": session.to_string(),
                "preview": crate::ui_core::session_preview::preview_line(&p.role, &p.text),
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        a["sessionId"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["sessionId"].as_str().unwrap_or_default())
    });
    JsonRpcResponse::success(id, serde_json::json!({ "previews": rows }))
}
