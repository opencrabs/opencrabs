//! Handlers for `tasks/get` and `tasks/cancel` operations.
//!
//! Plus the two that answer what is RUNNING on this machine (#3323): the
//! `tasks/get` above is about A2A turns, and a window driving a paired crab
//! asked a different question. The strip above a composer, the card it opens
//! into, the detail modal and the rail all want the detached commands this
//! crab is running, and they want them for a conversation on the OTHER side.

use super::{CancelStore, TaskStore};
use crate::a2a::{persistence, types::*};
use crate::brain::agent::service::AgentService;
use std::sync::Arc;

/// Handle `tasks/get` — retrieve a task by ID.
pub async fn handle_get_task(
    id: serde_json::Value,
    params: serde_json::Value,
    store: TaskStore,
) -> JsonRpcResponse {
    let get_params: GetTaskParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {}", e),
            );
        }
    };

    let tasks = store.read().await;
    match tasks.get(&get_params.id) {
        Some(task) => {
            let task_json = serde_json::to_value(task)
                .unwrap_or_else(|_| serde_json::json!({"error": "serialize"}));
            JsonRpcResponse::success(id, task_json)
        }
        None => JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            format!("Task not found: {}", get_params.id),
        ),
    }
}

/// Handle `tasks/cancel` — cancel a running task and its background agent.
pub async fn handle_cancel_task(
    id: serde_json::Value,
    params: serde_json::Value,
    store: TaskStore,
    cancel_store: CancelStore,
    pool: &crate::db::Pool,
) -> JsonRpcResponse {
    let cancel_params: CancelTaskParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {}", e),
            );
        }
    };

    // Cancel the background agent if running
    {
        let tokens = cancel_store.read().await;
        if let Some(token) = tokens.get(&cancel_params.id) {
            token.cancel();
            tracing::info!(
                "A2A: Sent cancellation signal for task {}",
                cancel_params.id
            );
        }
    }

    let mut tasks = store.write().await;
    match tasks.get_mut(&cancel_params.id) {
        Some(task) => match task.status.state {
            TaskState::Completed | TaskState::Failed | TaskState::Canceled => {
                JsonRpcResponse::error(
                    id,
                    error_codes::UNSUPPORTED_OPERATION,
                    format!("Cannot cancel task in {:?} state", task.status.state),
                )
            }
            _ => {
                task.status.state = TaskState::Canceled;
                task.status.timestamp = Some(chrono::Utc::now().to_rfc3339());
                persistence::upsert_task(pool, task).await;
                tracing::info!("A2A: Canceled task {}", cancel_params.id);
                let task_json = serde_json::to_value(&*task)
                    .unwrap_or_else(|_| serde_json::json!({"error": "serialize"}));
                JsonRpcResponse::success(id, task_json)
            }
        },
        None => JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            format!("Task not found: {}", cancel_params.id),
        ),
    }
}

/// How many lines of a task's output travel when its detail is asked for.
///
/// The host scrubs the text before it goes out (the same scrub the local
/// detail modal gets), and the window keeps the last screenful: a log that
/// grew to a megabyte must not turn every detail view into a download.
const OUTPUT_LINES: usize = 200;

/// `tasks/running`: what this crab is running right now.
///
/// Params: `{ session }` (optional). Without it the answer is every session's
/// roster, which is what the rail wants; with it, only that conversation's,
/// which is what the strip above a composer wants.
///
/// The command travels redacted: the host scrubs the same inline secrets the
/// local surfaces scrub, because a paired window is another machine's reader
/// and a command line is where a token is most likely to sit.
pub async fn handle_running_tasks(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: Arc<AgentService>,
) -> JsonRpcResponse {
    #[derive(serde::Deserialize)]
    struct Params {
        #[serde(default)]
        session: Option<String>,
    }
    let wanted: Option<uuid::Uuid> = match serde_json::from_value::<Params>(params) {
        Ok(p) => match p.session {
            Some(raw) => match uuid::Uuid::parse_str(&raw) {
                Ok(u) => Some(u),
                Err(_) => {
                    return JsonRpcResponse::error(
                        id,
                        error_codes::INVALID_PARAMS,
                        "session must be a UUID".to_string(),
                    );
                }
            },
            None => None,
        },
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };

    let Some(manager) = agent_service.background_manager() else {
        return JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            "this crab runs no detached commands".to_string(),
        );
    };

    let rows: Vec<serde_json::Value> = manager
        .all_running_tasks()
        .into_iter()
        .filter(|(session, _)| wanted.is_none_or(|w| w == *session))
        .map(|(session, task)| {
            serde_json::json!({
                "id": task.task_id.to_string(),
                "session": session.to_string(),
                "label": task.label,
                "command": task
                    .command
                    .as_deref()
                    .map(crate::utils::sanitize::redact_command_always),
                "tag": task.source.tag(),
                "elapsedSecs": task.started.elapsed().as_secs(),
                // The path is the HOST's and only the host can open it. It
                // travels so the detail modal can name the file, and the
                // window knows to read it over the wire instead of locally.
                "output": task.output().map(|o| o.path().display().to_string()),
                "cancellable": task.cancel.is_some(),
            })
        })
        .collect();

    JsonRpcResponse::success(id, serde_json::json!({ "tasks": rows }))
}

/// `tasks/output`: the tail of one task's output, scrubbed here.
///
/// Params: `{ session, task }`. The answer is `{ path, text }`: the path is
/// the host's (the window names it, it does not open it) and the text is the
/// last screenful of what the command printed, read and scrubbed on the side
/// that owns the file.
pub async fn handle_task_output(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: Arc<AgentService>,
) -> JsonRpcResponse {
    #[derive(serde::Deserialize)]
    struct Params {
        session: String,
        task: String,
    }
    let (session, task) = match serde_json::from_value::<Params>(params) {
        Ok(p) => match (
            uuid::Uuid::parse_str(&p.session),
            uuid::Uuid::parse_str(&p.task),
        ) {
            (Ok(session), Ok(task)) => (session, task),
            _ => {
                return JsonRpcResponse::error(
                    id,
                    error_codes::INVALID_PARAMS,
                    "session and task must be UUIDs".to_string(),
                );
            }
        },
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };

    let Some(manager) = agent_service.background_manager() else {
        return JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            "this crab runs no detached commands".to_string(),
        );
    };
    let Some(output) = manager.output_for(session, task) else {
        return JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            "this task has no output file on this crab".to_string(),
        );
    };
    let text = manager.output_tail(&output, OUTPUT_LINES);
    JsonRpcResponse::success(
        id,
        serde_json::json!({
            "path": output.path().display().to_string(),
            "text": text,
        }),
    )
}
