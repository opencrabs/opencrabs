//! Handler for `message/send` — creates a task and processes it via AgentService.

use super::slash::{self, SlashContext, SlashOutcome};
use super::{CancelStore, TaskStore, gui_stream};
use crate::a2a::{persistence, types::*};
use crate::brain::agent::service::AgentService;
use crate::services::ServiceContext;
use crate::services::SessionService;
use crate::services::{remote_approval, remote_turn};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Handle `message/send` — create a task and spawn background processing.
///
/// `is_owner` gates the owner-only slash commands (#3366); the server derives
/// it from the request's credential with [`slash::owner_from_scopes`].
pub async fn handle_send_message(
    id: serde_json::Value,
    params: serde_json::Value,
    store: TaskStore,
    cancel_store: CancelStore,
    agent_service: Arc<AgentService>,
    service_context: ServiceContext,
    is_owner: bool,
) -> JsonRpcResponse {
    let send_params: SendMessageParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {}", e),
            );
        }
    };

    let user_text = send_params
        .message
        .parts
        .iter()
        .filter_map(|p| p.text.as_deref())
        .collect::<Vec<_>>()
        .join("\n");

    if user_text.trim().is_empty() {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            "Message must contain at least one text part",
        );
    }

    let task_id = Uuid::new_v4().to_string();

    let context_id = send_params
        .message
        .context_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    // A send naming a session the host cannot use is refused here, before
    // the idempotency claim, so a refusal leaves nothing behind (#3375).
    let named = named_session_to_bind(&service_context, &context_id, &send_params.message).await;
    let bind_to = match named {
        Ok(bind_to) => bind_to,
        Err((code, message)) => return JsonRpcResponse::error(id, code, message),
    };

    // Caller-side retry contract (#2874): a resend carrying the same
    // caller-minted `messageId` is the SAME send, so it answers with the task
    // the first attempt created instead of running the agent twice. A send
    // without a messageId cannot be retried safely and behaves as it always
    // has, so older callers keep working.
    let idem_key = send_params
        .message
        .message_id
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty());
    if let Some(key) = idem_key
        && let Some(existing_id) =
            persistence::claim_idempotency_key(&service_context.pool(), key, &task_id).await
    {
        let cached = {
            let tasks = store.read().await;
            tasks.get(&existing_id).cloned()
        };
        let existing = match cached {
            Some(task) => Some(task),
            None => persistence::load_task(&service_context.pool(), &existing_id).await,
        };
        match existing {
            Some(task) => {
                tracing::info!(
                    "A2A: duplicate send (messageId {key}) answered with task {existing_id}"
                );
                let json = serde_json::to_value(&task)
                    .unwrap_or_else(|_| serde_json::json!({"id": existing_id.as_str()}));
                return JsonRpcResponse::success(id, json);
            }
            None => {
                tracing::warn!(
                    "A2A: messageId {key} maps to task {existing_id}, which is gone; \
                     treating this send as new"
                );
                // Re-point the claim, or every later resend of this key would
                // hit the same missing task and never deliver.
                persistence::repoint_idempotency_key(&service_context.pool(), key, &task_id).await;
            }
        }
    }

    if let Some(session_id) = bind_to {
        persistence::save_context_session(&service_context.pool(), &context_id, session_id).await;
    }

    let task = Task {
        id: task_id.clone(),
        context_id: Some(context_id.clone()),
        status: TaskStatus {
            state: TaskState::Working,
            message: Some(Message {
                message_id: Some(Uuid::new_v4().to_string()),
                context_id: Some(context_id.clone()),
                task_id: Some(task_id.clone()),
                role: Role::Agent,
                parts: vec![Part::text(format!(
                    "Task created. Processing: {}",
                    if user_text.len() > 100 {
                        format!("{}...", &user_text[..user_text.floor_char_boundary(100)])
                    } else {
                        user_text.clone()
                    }
                ))],
                metadata: None,
            }),
            timestamp: Some(chrono::Utc::now().to_rfc3339()),
        },
        artifacts: vec![],
        history: vec![send_params.message.clone()],
        metadata: None,
    };

    {
        let mut tasks = store.write().await;
        tasks.insert(task_id.clone(), task.clone());
    }
    persistence::upsert_task(&service_context.pool(), &task).await;

    tracing::info!("A2A: Task {} created, spawning agent", task_id);

    let bg_store = store.clone();
    let bg_cancel_store = cancel_store.clone();
    let bg_task_id = task_id.clone();
    let bg_context_id = context_id.clone();
    let bg_pool = service_context.pool();
    tokio::spawn(async move {
        process_task(
            bg_store,
            bg_cancel_store,
            bg_task_id,
            bg_context_id,
            user_text,
            agent_service,
            service_context,
            bg_pool,
            is_owner,
        )
        .await;
    });

    let task_json =
        serde_json::to_value(&task).unwrap_or_else(|_| serde_json::json!({"error": "serialize"}));
    JsonRpcResponse::success(id, task_json)
}

/// The session a send's context should be bound to before its turn runs, if
/// the send names one (#3375).
///
/// `message/send` and `message/stream` reach a session only through the
/// context. A session born on the host never had one, so a client sending
/// into it passes none, and the host used to mint a context and, with it, a
/// brand new session: the words landed beside the conversation on screen.
/// The client now names the session in message metadata
/// ([`SESSION_ID_METADATA_KEY`]).
///
/// - No session named, or the context already bound: `Ok(None)`, today's
///   behaviour. A bound context keeps its session; the metadata cannot move it.
/// - A live session named: `Ok(Some(id))`, and the caller binds the context.
/// - A malformed id, an unknown session or an archived one: `Err`, and the
///   caller refuses the send without creating anything.
///
/// Scope (#3375): this is allowed under `send`, not gated on `a2a:manage`.
/// A peer with `send` can now write into any live host session whose id it
/// knows, where before it reached only sessions it opened through A2A. The ids
/// are already readable with `read` through `session/list`, and the base
/// scopes grant `read` and `send` together, so gating this on `manage` would
/// hide nothing and only break the GUI composer it exists for.
pub(super) async fn named_session_to_bind(
    service_context: &ServiceContext,
    context_id: &str,
    message: &Message,
) -> Result<Option<Uuid>, (i64, String)> {
    let Some(named) = message
        .metadata
        .as_ref()
        .and_then(|m| m.get(SESSION_ID_METADATA_KEY))
    else {
        return Ok(None);
    };
    if persistence::lookup_session_for_context(&service_context.pool(), context_id)
        .await
        .is_some()
    {
        return Ok(None);
    }
    let session_id = match named.as_str().map(|s| Uuid::parse_str(s.trim())) {
        Some(Ok(session_id)) => session_id,
        _ => {
            let message = format!("{SESSION_ID_METADATA_KEY} is not a session id: {named}");
            return refuse(message);
        }
    };
    let sessions = SessionService::new(service_context.clone());
    let session = match sessions.get_session(session_id).await {
        Ok(session) => session,
        Err(e) => {
            let message = format!("Session lookup failed: {e}");
            return Err((error_codes::INTERNAL_ERROR, message));
        }
    };
    match session {
        Some(session) if session.archived_at.is_none() => Ok(Some(session_id)),
        Some(_) => refuse(format!("Session {session_id} is archived")),
        None => refuse(format!("Session {session_id} not found")),
    }
}

/// A send naming a session it may not use: invalid params, nothing created.
fn refuse(message: String) -> Result<Option<Uuid>, (i64, String)> {
    Err((error_codes::INVALID_PARAMS, message))
}

/// Background task processor: creates a DB session, invokes the agent, updates the A2A task.
#[allow(clippy::too_many_arguments)]
async fn process_task(
    store: TaskStore,
    cancel_store: CancelStore,
    task_id: String,
    context_id: String,
    user_text: String,
    agent_service: Arc<AgentService>,
    service_context: ServiceContext,
    pool: crate::db::Pool,
    is_owner: bool,
) {
    let session_service = SessionService::new(service_context);
    let title = format!(
        "A2A: {}",
        &user_text[..user_text.floor_char_boundary(60.min(user_text.len()))]
    );
    // Conversation continuity (#1159): tasks sharing a context_id continue
    // the same chat session instead of forking a fresh one per task.
    let session_id = match persistence::lookup_session_for_context(&pool, &context_id).await {
        Some(existing) => existing,
        None => match session_service.create_session(Some(title)).await {
            Ok(session) => {
                persistence::save_context_session(&pool, &context_id, session.id).await;
                session.id
            }
            Err(e) => {
                tracing::error!("A2A: Failed to create session for task {}: {}", task_id, e);
                update_task_failed(
                    &store,
                    &task_id,
                    &context_id,
                    &format!("Session creation failed: {}", e),
                    &pool,
                )
                .await;
                return;
            }
        },
    };

    // A slash command runs on the host, as it does on every channel (#3366):
    // the command table answers it, and only a non-command (or the prompt a
    // command resolves to) reaches the agent.
    let user_text = match slash::resolve(
        &user_text,
        is_owner,
        &SlashContext {
            agent: &agent_service,
            sessions: &session_service,
            store: &store,
            cancel_store: &cancel_store,
            pool: &pool,
            session_id,
            context_id: &context_id,
            task_id: &task_id,
        },
    )
    .await
    {
        SlashOutcome::Agent(text) => text,
        SlashOutcome::Reply(reply) => {
            update_task_completed(
                &store,
                &task_id,
                &context_id,
                &reply,
                "Host command reply",
                &pool,
            )
            .await;
            tracing::info!("A2A: Task {} answered by a host command", task_id);
            return;
        }
    };

    let cancel_token = CancellationToken::new();
    {
        let mut tokens = cancel_store.write().await;
        tokens.insert(task_id.clone(), cancel_token.clone());
    }
    // A stop that arrived while the session was being resolved found no
    // token to fire, but it did mark the task `Canceled`: honour it, so the
    // turn ends at once and its watchers see it stopped.
    let stopped_early = store
        .read()
        .await
        .get(&task_id)
        .is_some_and(|task| matches!(task.status.state, TaskState::Canceled));
    if stopped_early {
        cancel_token.cancel();
    }

    // The configured policy grants a tool as it always did. When it leaves
    // the call to a human, the surfaces watching the session are asked and
    // the turn waits for one of them (#3249); with nobody watching the tool
    // is denied at once, as it was before there was anyone to ask.
    let approval_cb = remote_approval::approval_callback(
        Arc::clone(gui_stream::hub()),
        crate::utils::check_approval_policy,
        remote_approval::APPROVAL_TIMEOUT,
        cancel_token.clone(),
    );

    // Every surface watching the session sees the turn run and end (#3247).
    let result = remote_turn::run(
        &agent_service,
        Arc::clone(gui_stream::hub()),
        session_id,
        user_text,
        cancel_token.clone(),
        Some(approval_cb),
    )
    .await;

    // Clean up cancel token
    {
        let mut tokens = cancel_store.write().await;
        tokens.remove(&task_id);
    }

    // Only a stop fires this token, and a stop leaves the task `Canceled`
    // (`tasks/cancel` writes it right after firing). The loop unwinds into
    // `Ok` with partial text or into `Err(Cancelled)`, and neither may
    // overwrite that with `Completed` or `Failed`.
    if cancel_token.is_cancelled() {
        tracing::info!("A2A: Task {} stopped", task_id);
        return;
    }

    match result {
        Ok(response) => {
            update_task_completed(
                &store,
                &task_id,
                &context_id,
                &response.content,
                "Agent response",
                &pool,
            )
            .await;
            tracing::info!(
                "A2A: Task {} completed ({} tokens used)",
                task_id,
                response.usage.input_tokens + response.usage.output_tokens
            );
        }
        Err(e) => {
            tracing::error!("A2A: Task {} failed: {}", task_id, e);
            update_task_failed(&store, &task_id, &context_id, &e.to_string(), &pool).await;
        }
    }
}

/// Mark a task as completed with `content` as its `response` artifact, and
/// persist it. Shared by the agent's answer and a host command's reply
/// (#3366), so the remote panel reads both the same way.
///
/// A task already `Canceled` keeps that state: a stop that landed while a
/// host command ran must not be overwritten as `Completed`.
async fn update_task_completed(
    store: &TaskStore,
    task_id: &str,
    context_id: &str,
    content: &str,
    description: &str,
    pool: &crate::db::Pool,
) {
    let mut tasks = store.write().await;
    if let Some(task) = tasks.get_mut(task_id) {
        if matches!(task.status.state, TaskState::Canceled) {
            return;
        }
        task.status = TaskStatus {
            state: TaskState::Completed,
            message: Some(Message {
                message_id: Some(Uuid::new_v4().to_string()),
                context_id: Some(context_id.to_string()),
                task_id: Some(task_id.to_string()),
                role: Role::Agent,
                parts: vec![Part::text("Task completed.")],
                metadata: None,
            }),
            timestamp: Some(chrono::Utc::now().to_rfc3339()),
        };
        task.artifacts.push(Artifact {
            artifact_id: Some(Uuid::new_v4().to_string()),
            name: Some("response".to_string()),
            description: Some(description.to_string()),
            parts: vec![Part::text(content)],
            metadata: None,
        });
        persistence::upsert_task(pool, task).await;
    }
}

/// Mark a task as failed in the store and persist to DB.
async fn update_task_failed(
    store: &TaskStore,
    task_id: &str,
    context_id: &str,
    error_msg: &str,
    pool: &crate::db::Pool,
) {
    let mut tasks = store.write().await;
    if let Some(task) = tasks.get_mut(task_id) {
        task.status = TaskStatus {
            state: TaskState::Failed,
            message: Some(Message {
                message_id: Some(Uuid::new_v4().to_string()),
                context_id: Some(context_id.to_string()),
                task_id: Some(task_id.to_string()),
                role: Role::Agent,
                parts: vec![Part::text(format!("Task failed: {}", error_msg))],
                metadata: None,
            }),
            timestamp: Some(chrono::Utc::now().to_rfc3339()),
        };
        persistence::upsert_task(pool, task).await;
    }
}
