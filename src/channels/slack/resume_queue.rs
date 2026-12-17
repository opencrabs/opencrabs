//! Per-session background-completion queue and atomic resume-turn guard.
//!
//! Mirrors Telegram's `try_begin_turn` + `pending_reactions` (#845, #1837):
//! a detached completion that lands while a turn is live is queued, not
//! forked into a second concurrent turn. At the turn's end the queue is
//! drained and combined into ONE follow-up resume turn, so N completions
//! produce one grouped answer instead of N stacked groups, N answers and N
//! simultaneous provider calls (the Slack 403 concurrency storm).
//!
//! The guard is a std-Mutex set so its Drop releases the slot synchronously,
//! even when the turn's future is cancelled mid-await. It is separate from
//! `cancel_tokens`: the main turn keeps its interrupt semantics unchanged,
//! and this slot only serializes resume turns against each other.

use std::sync::Arc;
use uuid::Uuid;

use super::SlackState;
use crate::brain::agent::QueuedUserMessage;

/// Drop-guard that releases a session's resume-turn slot.
pub(crate) struct ResumeTurnGuard {
    state: Arc<SlackState>,
    session_id: Uuid,
}

impl Drop for ResumeTurnGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.state.resume_turns.lock() {
            set.remove(&self.session_id);
        }
    }
}

impl SlackState {
    /// Atomically reserve the resume-turn slot for `session_id`. Returns
    /// `Some(guard)` when no resume turn is running, `None` when one already
    /// is (the caller queues the completion instead of forking). Check and
    /// insert share one lock, so two completions racing cannot both win.
    pub(crate) fn try_begin_resume_turn(
        self: &Arc<Self>,
        session_id: Uuid,
    ) -> Option<ResumeTurnGuard> {
        let mut set = self.resume_turns.lock().ok()?;
        if !set.insert(session_id) {
            return None;
        }
        Some(ResumeTurnGuard {
            state: self.clone(),
            session_id,
        })
    }

    /// True while a resume turn holds the session's slot.
    pub(crate) fn has_live_resume_turn(&self, session_id: Uuid) -> bool {
        self.resume_turns
            .lock()
            .map(|s| s.contains(&session_id))
            .unwrap_or(false)
    }

    /// Queue a background completion for the session (FIFO). Used when a
    /// turn is already live so the completion rides the next drain instead
    /// of forking a concurrent turn.
    pub(crate) fn enqueue_completion(&self, session_id: Uuid, msg: QueuedUserMessage) {
        match self.pending_completions.lock() {
            Ok(mut map) => map.entry(session_id).or_default().push_back(msg),
            Err(e) => tracing::error!(
                "Slack: could not queue a background completion for session \
                 {session_id}, it is dropped: {e}"
            ),
        }
    }

    /// Take everything queued for `session_id` (FIFO), leaving no husk.
    pub(crate) fn drain_completions(&self, session_id: Uuid) -> Vec<QueuedUserMessage> {
        match self.pending_completions.lock() {
            Ok(mut map) => map.remove(&session_id).map(Vec::from).unwrap_or_default(),
            Err(e) => {
                tracing::error!(
                    "Slack: could not drain queued completions for session {session_id}: {e}"
                );
                Vec::new()
            }
        }
    }
}