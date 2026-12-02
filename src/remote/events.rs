//! The events a remote surface watches a session through.
//!
//! A crab serves them on `GET /gui/events` (SSE) and `GET /gui/events/ws`
//! (WebSocket), one [`Event`] as JSON per frame. Both ends share this type,
//! so the wire shape is written down once.
//!
//! An event carries what a surface shows, a turn's text included, and never
//! a key or a token: no variant has a field that could hold one.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::brain::agent::ProgressEvent;

/// One thing that happened in a session a surface is watching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// A step of a running turn: thinking, a chunk of text, a tool call.
    Turn {
        session_id: Uuid,
        progress: ProgressEvent,
    },
    /// The turn finished and its reply is in the transcript.
    TurnDone { session_id: Uuid },
    /// The turn ended with an error the surface shows as is.
    TurnFailed { session_id: Uuid, message: String },
    /// The turn was stopped before it finished.
    TurnCancelled { session_id: Uuid },
    /// The session changed in a way a patch cannot follow: reload it.
    TranscriptChanged { session_id: Uuid },
    /// A remote turn reached a tool that needs a human's yes and is waiting
    /// for one. A surface asks its user and answers with
    /// `session/approval-answer`, copying `request_id`.
    ///
    /// `expires_in_ms` is how long the crab still waits, counted when the
    /// event left it. A surface that opens the session while the request
    /// waits receives it again with what is left, so its countdown ends when
    /// the crab's does. Past it the tool is denied.
    ApprovalRequested {
        session_id: Uuid,
        request_id: Uuid,
        tool_name: String,
        tool_description: String,
        /// The JSON the model gave the tool, as it will run.
        tool_input: serde_json::Value,
        /// What the tool may touch.
        capabilities: Vec<String>,
        expires_in_ms: u64,
    },
}

impl Event {
    /// The session this event belongs to. Every event names one, so a
    /// subscriber of one session never sees another's.
    pub fn session_id(&self) -> Uuid {
        match self {
            Event::Turn { session_id, .. }
            | Event::TurnDone { session_id }
            | Event::TurnFailed { session_id, .. }
            | Event::TurnCancelled { session_id }
            | Event::TranscriptChanged { session_id }
            | Event::ApprovalRequested { session_id, .. } => *session_id,
        }
    }
}
