//! One repair pass for a voice turn that closed without a spoken block (#3344).
//!
//! The block is what gets read aloud. A reply without one is voiced from its
//! first paragraph instead, and a report's first paragraph is the worst part of
//! a report to hear: paths, commit ids, punctuation that only means something on
//! a screen. #3343 makes that fallback survive a speaker, this module makes it
//! rare, and #3345 makes the model skip the block less often in the first place.
//!
//! The retry lives at the turn's settle point, once, instead of in every
//! surface. The GUI and the channels each carry their own fallback, and adding
//! a second request to each of them would mean six places to keep in step; here
//! the answer either leaves with a block or it does not, and every surface gets
//! the same text.

use super::builder::AgentService;
use crate::brain::provider::{LLMRequest, Message};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// How much of the answer the repair prompt carries.
///
/// The whole answer would be exact and expensive, and a report long enough to
/// matter is also long enough that its last third says nothing new. The opening
/// is where the summary lives.
const REPAIR_EXCERPT_CHARS: usize = 6_000;

/// How long the repair may take before the turn settles without it.
///
/// A voice answer is already late by the time it is spoken, and this request is
/// an improvement rather than a step the answer depends on.
const REPAIR_TIMEOUT_SECS: u64 = 20;

impl AgentService {
    /// Ask once for the block, when the turn should have carried one.
    ///
    /// Returns `None` for every failure path: a cancelled turn, a provider
    /// error, a timeout, a model that answers without a block. The caller then
    /// keeps the sanitized fallback it already had, so this can only add a
    /// block, never take the answer away.
    pub(super) async fn repair_spoken_block(
        &self,
        session_id: Uuid,
        model: &str,
        answer: &str,
        cancel: Option<&CancellationToken>,
    ) -> Option<String> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return None;
        }
        let request = LLMRequest::new(
            model.to_string(),
            vec![Message::user(repair_prompt(answer))],
        );
        let provider = self.provider_for_session(session_id);
        let reply = match tokio::time::timeout(
            std::time::Duration::from_secs(REPAIR_TIMEOUT_SECS),
            provider.complete(request),
        )
        .await
        {
            Ok(Ok(reply)) => reply,
            Ok(Err(error)) => {
                tracing::warn!("spoken block repair request failed: {error}");
                return None;
            }
            Err(_) => {
                tracing::warn!(
                    "spoken block repair timed out after {REPAIR_TIMEOUT_SECS}s; settling without one"
                );
                return None;
            }
        };
        let text = Self::extract_text_from_response(&reply);
        extract_block(&text)
    }
}

/// Whether an answer still needs the repair pass.
///
/// Only the content decides: the caller already knows the turn was spoken, and
/// an empty answer has nothing to summarize.
pub(crate) fn needs_repair(answer: &str) -> bool {
    !answer.trim().is_empty() && crate::channels::voice::spoken::split(answer).1.is_none()
}

/// The block from a repair reply, if the model wrote a usable one.
///
/// Parsed by the same [`split`](crate::channels::voice::spoken::split) every
/// surface uses, so a repair that answers with prose, or with a block that never
/// closes, is dropped rather than pasted into the answer as a marker.
pub(crate) fn extract_block(reply: &str) -> Option<String> {
    crate::channels::voice::spoken::split(reply).1
}

/// Put a repaired block on the answer, where `split` will find it.
pub(crate) fn with_block(answer: &str, block: &str) -> String {
    format!(
        "{}\n\n<<SPOKEN:{}>>",
        answer.trim_end(),
        block.trim().trim_end_matches('>').trim_end()
    )
}

/// What the repair request asks for.
///
/// The answer stays as it is, the ask is one block, and the payload rules are
/// repeated because this request has no conversation in it: the only thing the
/// model knows about the turn is what arrives here.
fn repair_prompt(answer: &str) -> String {
    let excerpt: String = answer.chars().take(REPAIR_EXCERPT_CHARS).collect();
    format!(
        "You wrote the answer below on a turn that was spoken, and it went out without \
         the spoken block. The answer stays exactly as it is; nothing is being rewritten.\n\n\
         Reply with one block and nothing else, in this shape: <<SPOKEN:...>>. The payload \
         is two to four plain sentences for the ear: first what was done or found, then \
         what the person has to do next. No markdown, no file paths, no commit ids, no \
         lists, no code, and never a >> inside the payload, because that closes the block \
         early. Write it in the same language as the answer.\n\n\
         The answer:\n{excerpt}"
    )
}
