//! A turn a remote caller started, and what the session's watchers see of it.
//!
//! A remote turn comes in by A2A `message/send` with a context that names a
//! session. The crab runs it like any other turn, and every surface that has
//! the session open on `GET /gui/events` (or its WebSocket) sees it run: each
//! [`ProgressEvent`] as [`Event::Turn`], then exactly one terminal event,
//! [`Event::TurnDone`], [`Event::TurnFailed`] or [`Event::TurnCancelled`].
//!
//! The progress rides a per-call progress callback, the way a channel passes
//! its own, so the service's own forwarder is untouched. The window's turn
//! does not come through here and publishes nothing on the hub: its card
//! already follows it through that forwarder.
//!
//! A stop is the cancellation token the caller registered for the turn
//! (`tasks/cancel` fires it). The terminal event is decided by the token, not
//! by the result: a cancelled tool loop can break out with `Ok` and the text
//! it had so far, and that is still a stopped turn.
//!
//! A surface in this process (the desktop window, the TUI) reads the same
//! turn from [`Hub::echo`], which also carries the turn's question as
//! [`Echo::Started`](crate::a2a::handler::gui_stream::Echo::Started) before
//! the agent runs, so the window shows the message the moment it arrives
//! instead of when the session is next reloaded (#3456).
//!
//! [`ProgressEvent`]: crate::brain::agent::ProgressEvent

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::a2a::handler::gui_stream::Hub;
use crate::brain::agent::{
    AgentResponse, AgentService, ApprovalCallback, ProgressCallback, Result as AgentResult,
};
use crate::remote::events::Event;

/// The channel a remote turn runs under.
pub const CHANNEL: &str = "a2a";

/// The origin a turn's user row records (#3456): the A2A channel for a turn
/// a remote app sent, nothing for any other. Only the remote case is labelled
/// on screen, so only it is stored; a NULL row reads as typed locally.
pub fn row_origin(channel: &str) -> Option<String> {
    (channel == CHANNEL).then(|| CHANNEL.to_string())
}

/// A per-call progress callback that hands every step of a turn to `hub`, on
/// the session the step belongs to.
pub fn progress_to(hub: Arc<Hub>) -> ProgressCallback {
    Arc::new(move |session_id, progress| {
        hub.publish(&Event::Turn {
            session_id,
            progress,
        });
    })
}

/// The one event that closes a turn on `session_id`. `cancelled` wins over
/// the result, see the module docs.
pub fn outcome(session_id: Uuid, cancelled: bool, result: &AgentResult<AgentResponse>) -> Event {
    match result {
        _ if cancelled => Event::TurnCancelled { session_id },
        Ok(_) => Event::TurnDone { session_id },
        Err(e) => Event::TurnFailed {
            session_id,
            message: e.to_string(),
        },
    }
}

/// Run one remote turn on `session_id` and publish it to `hub`: its progress
/// while it runs, then its outcome. Returns the turn's result unchanged.
pub async fn run(
    agent_service: &AgentService,
    hub: Arc<Hub>,
    session_id: Uuid,
    text: String,
    cancel: CancellationToken,
    approval: Option<ApprovalCallback>,
) -> AgentResult<AgentResponse> {
    // The text the user row will hold: the tool loop stores it redacted, so
    // the echo never shows a secret the transcript would not.
    hub.started(
        session_id,
        &crate::utils::sanitize::redact_secrets(&text),
        CHANNEL,
    );
    // Cooperative on purpose: the loop checks the token between steps and
    // inside a stream, and unwinding through it is what sends
    // `ProcessingFinished` and deletes the turn's recovery row. Dropping the
    // future would skip both and leave a stopped turn to resume on next boot.
    let result = agent_service
        .send_message_with_tools_and_callback(
            session_id,
            text,
            None,
            Some(cancel.clone()),
            approval,
            Some(progress_to(Arc::clone(&hub))),
            CHANNEL,
            None,
            None,
        )
        .await;
    hub.publish(&outcome(session_id, cancel.is_cancelled(), &result));
    result
}
