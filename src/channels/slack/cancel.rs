//! Per-session cancel tokens so `/stop` can abort an in-flight agent call.

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::SlackState;

impl SlackState {
    /// Store a cancel token for a session (before starting agent call).
    /// If a token already exists for this session, cancel it first to abort the
    /// previous in-flight agent call — prevents concurrent uncancellable agents.
    pub async fn store_cancel_token(&self, session_id: Uuid, token: CancellationToken) {
        let mut tokens = self.cancel_tokens.lock().await;
        if let Some(old) = tokens.remove(&session_id) {
            tracing::warn!(
                "Slack: cancelling previous in-flight agent call for session {}",
                session_id
            );
            old.cancel();
        }
        tokens.insert(session_id, token);
    }

    /// Cancel and remove the token for a session. Returns true if a token existed.
    pub async fn cancel_session(&self, session_id: Uuid) -> bool {
        if let Some(token) = self.cancel_tokens.lock().await.remove(&session_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    /// Remove the cancel token after the agent call completes (cleanup).
    /// `token` is the calling turn's own token. Remove the stored entry only
    /// while that token is still uncancelled, meaning no newer turn replaced it
    /// (store_cancel_token cancels the old token when it inserts a newer one).
    /// A normally finished turn's token is uncancelled, so it is removed and the
    /// session stops looking live; a turn superseded by a newer one was already
    /// cancelled, so the newer live token is left intact.
    pub async fn remove_cancel_token(&self, session_id: Uuid, token: &CancellationToken) {
        let mut tokens = self.cancel_tokens.lock().await;
        if !token.is_cancelled() {
            tokens.remove(&session_id);
        }
    }

    /// Whether a live (registered, uncancelled) turn is running for the
    /// session. The Slack busy gate for plan approval (#3459): Approve and
    /// /execute are FORBIDDEN while a turn runs — refuse, never queue, the
    /// same rule Telegram's `is_turn_active` enforces.
    pub async fn has_live_turn(&self, session_id: Uuid) -> bool {
        self.cancel_tokens
            .lock()
            .await
            .get(&session_id)
            .is_some_and(|t| !t.is_cancelled())
    }
}
