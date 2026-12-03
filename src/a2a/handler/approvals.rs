//! `session/approval-answer`: a surface's answer to a remote turn's tool
//! approval request (#3249).
//!
//! The request reached the surface as [`Event::ApprovalRequested`] on the
//! session's event stream. The answer names the session, the request and a
//! decision (`approve`, `allow_turn` or `deny`), and reaches the tool that
//! waits on it through [`remote_approval::answer`].
//!
//! `a2a:manage`, gated in `a2a::server` before dispatch: a yes runs a tool on
//! the crab, more than sending a turn does.
//!
//! A request that is not waiting on that session (unknown, already answered,
//! given up, or another session's) answers `APPROVAL_NOT_PENDING` and changes
//! nothing.
//!
//! [`Event::ApprovalRequested`]: crate::remote::events::Event::ApprovalRequested

use serde::Deserialize;
use uuid::Uuid;

use crate::a2a::types::*;
use crate::services::remote_approval::{self, Decision};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerParams {
    session_id: Uuid,
    request_id: Uuid,
    decision: Decision,
}

/// `session/approval-answer`: hand `decision` to the waiting tool.
/// Answers `{ sessionId, requestId, decision }` once the tool took it.
pub fn handle_approval_answer(id: serde_json::Value, params: serde_json::Value) -> JsonRpcResponse {
    let AnswerParams {
        session_id,
        request_id,
        decision,
    } = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    match remote_approval::answer(session_id, request_id, decision) {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "sessionId": session_id,
                "requestId": request_id,
                "decision": decision,
            }),
        ),
        Err(e) => JsonRpcResponse::error(id, error_codes::APPROVAL_NOT_PENDING, e.to_string()),
    }
}
