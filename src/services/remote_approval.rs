//! Tool approval for a turn a remote caller started (#3249).
//!
//! A turn that came in by A2A `message/send` runs with a per-call approval
//! callback, the way a channel passes its own. When the configured policy
//! grants the tool, the callback answers at once, as it always did. When the
//! policy leaves the call to a human, the callback asks the surfaces watching
//! the session: it publishes [`Event::ApprovalRequested`] on the session's
//! hub and waits for an [`answer`] (`session/approval-answer`, behind
//! `a2a:manage`).
//!
//! The ways out, all of them denials except a yes:
//!
//! - nobody is watching the session when the request goes out: denied at
//!   once, exactly the denial an A2A turn got before there was anyone to ask;
//! - no answer within the wait ([`APPROVAL_TIMEOUT`] in production): denied,
//!   with a tool result that says nobody answered;
//! - the turn is stopped while it waits: denied, and the stop ends the turn.
//!
//! However the wait ends, the request leaves the pending map and the hub's
//! hold, so a late answer is refused by name and a surface that opens the
//! session afterwards is not asked a question nobody waits on.
//!
//! The local window's turn and every channel keep their own callbacks and
//! never come through here: a remote watcher has no say in them.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::a2a::handler::gui_stream::Hub;
use crate::brain::agent::{AgentError, ApprovalCallback, Result as AgentResult, ToolApprovalInfo};
use crate::remote::events::Event;

/// How long a remote approval request waits for its answer. Past this the
/// tool is denied, so a surface that went quiet cannot hold a turn forever.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);

/// A read of the configured approval policy: `Some` grants the tool with
/// that answer and asks nobody, `None` leaves the call to a human.
/// Production passes `crate::utils::check_approval_policy`.
pub type PolicyGrant = fn() -> Option<(bool, bool)>;

/// What a surface answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Run this one call.
    Approve,
    /// Run this call and every later tool of the same turn without asking.
    AllowTurn,
    /// Do not run it.
    Deny,
}

impl Decision {
    /// The `(approved, always)` pair the tool loop reads from an approval
    /// callback. `always` is the turn-wide grant of the window's own prompt.
    pub fn as_answer(self) -> (bool, bool) {
        match self {
            Decision::Approve => (true, false),
            Decision::AllowTurn => (true, true),
            Decision::Deny => (false, false),
        }
    }
}

/// Why an answer reached no waiting tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    /// No request by that id waits on that session: it never existed, it
    /// belongs to another session, or it was already answered or gave up.
    #[error(
        "approval request {0} is not pending on this session: unknown, already answered or \
         no longer waiting"
    )]
    NotPending(Uuid),
    /// The request's wait ran out before the answer arrived. The tool is
    /// denied.
    #[error("approval request {0} expired: the tool was denied")]
    Expired(Uuid),
}

/// One request waiting for its answer.
struct Pending {
    session_id: Uuid,
    deadline: Instant,
    answer: oneshot::Sender<Decision>,
}

/// Every approval request of this process still waiting, by request id.
/// Global for the same reason the hub is: the answer arrives on a JSON-RPC
/// call that holds nothing of the turn it answers.
static PENDING: LazyLock<Mutex<HashMap<Uuid, Pending>>> = LazyLock::new(Mutex::default);

/// The pending map. A holder that panicked left the map itself intact, so a
/// poisoned lock is read through.
fn pending() -> MutexGuard<'static, HashMap<Uuid, Pending>> {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hand `decision` to the request `request_id` of `session_id`, if it waits.
///
/// An id that is unknown, already answered, or waiting on another session is
/// [`AnswerError::NotPending`]; the other session's request keeps waiting.
/// One whose wait already ran out is [`AnswerError::Expired`].
pub fn answer(session_id: Uuid, request_id: Uuid, decision: Decision) -> Result<(), AnswerError> {
    let mut map = pending();
    let Entry::Occupied(entry) = map.entry(request_id) else {
        return Err(AnswerError::NotPending(request_id));
    };
    if entry.get().session_id != session_id {
        return Err(AnswerError::NotPending(request_id));
    }
    let waiting = entry.remove();
    if Instant::now() >= waiting.deadline {
        return Err(AnswerError::Expired(request_id));
    }
    waiting
        .answer
        .send(decision)
        .map_err(|_| AnswerError::NotPending(request_id))
}

/// The approval callback a remote turn on `hub` runs with: what `policy`
/// grants it grants, the rest it [`ask`]s for, waiting `timeout`, until
/// `cancel` stops the turn.
pub fn approval_callback(
    hub: Arc<Hub>,
    policy: PolicyGrant,
    timeout: Duration,
    cancel: CancellationToken,
) -> ApprovalCallback {
    Arc::new(move |info| {
        let hub = Arc::clone(&hub);
        let cancel = cancel.clone();
        Box::pin(async move {
            match policy() {
                Some(granted) => Ok(granted),
                None => ask(&hub, info, timeout, &cancel).await,
            }
        })
    })
}

/// Removes its request from the pending map and the hub's hold however the
/// wait ends: answered, timed out, nobody watching, or dropped with the turn.
struct Waiting<'a> {
    hub: &'a Hub,
    request_id: Uuid,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        pending().remove(&self.request_id);
        self.hub.settled(self.request_id);
    }
}

/// Publish the request on the tool's session and wait for its answer.
///
/// See the module docs for the ways out. A timeout is an error the tool loop
/// turns into a denied tool result whose text says nobody answered.
pub async fn ask(
    hub: &Hub,
    info: ToolApprovalInfo,
    timeout: Duration,
    cancel: &CancellationToken,
) -> AgentResult<(bool, bool)> {
    let ToolApprovalInfo {
        session_id,
        tool_name,
        tool_description,
        tool_input,
        capabilities,
    } = info;
    let request_id = Uuid::new_v4();
    let (tx, rx) = oneshot::channel();
    // In the map before the event leaves, so an answer as fast as the
    // network finds it.
    pending().insert(
        request_id,
        Pending {
            session_id,
            deadline: Instant::now() + timeout,
            answer: tx,
        },
    );
    let _waiting = Waiting { hub, request_id };
    let asked = hub.publish_waiting(
        &Event::ApprovalRequested {
            session_id,
            request_id,
            tool_name: tool_name.clone(),
            tool_description,
            tool_input,
            capabilities,
            expires_in_ms: 0,
        },
        timeout,
    );
    if asked == 0 {
        tracing::warn!(
            "A2A: Tool '{tool_name}' requires approval, the policy is not auto-always and no \
             surface is watching session {session_id}: denied"
        );
        return Ok((false, false));
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok((false, false)),
        answered = tokio::time::timeout(timeout, rx) => match answered {
            Ok(Ok(decision)) => Ok(decision.as_answer()),
            Ok(Err(_)) | Err(_) => {
                tracing::warn!(
                    "A2A: Tool '{tool_name}' requires approval and no surface answered within \
                     {}s: denied",
                    timeout.as_secs()
                );
                Err(AgentError::Internal(format!(
                    "Tool '{tool_name}' requires approval. The current `agent.approval_policy` \
                     does not auto-approve, and no remote surface answered within {}s. Set \
                     `agent.approval_policy` to \"auto-always\", or re-run with \
                     `--auto-approve`.",
                    timeout.as_secs()
                )))
            }
        },
    }
}
