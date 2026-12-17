//! Live turn for a background-task completion on Slack (#1986).
//!
//! A detached command finishing resumes its session. This runs that turn the
//! way a typed message runs: a tool-group flow message opens in the session's
//! thread, tool steps fold into it while the agent works, the answer posts
//! back into the same thread, and the group settles with its footer.

use super::SlackState;
use super::final_body::strip_folded_notes;
use super::flow_progress::build_flow_progress;
use super::handler::{
    make_approval_callback, post_final_text, settle_step_group, spawn_flow_ticker, sync_step_group,
};
use super::tool_group::TurnOutcome;
use crate::brain::agent::{AgentService, QueuedUserMessage};
use crate::utils::sanitize::strip_llm_artifacts;
use futures::future::BoxFuture;
use slack_morphism::prelude::*;
use std::sync::Arc;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Map a failed resume turn to the outcome its flow message settles on.
///
/// Mirrors the follow-up tap: a deadline or timeout reads as timed out,
/// anything else as failed.
pub(crate) fn resume_failure_outcome(message: &str) -> TurnOutcome {
    let lower = message.to_lowercase();
    if lower.contains("timed out") || lower.contains("timeout") || lower.contains("deadline") {
        TurnOutcome::TimedOut
    } else {
        TurnOutcome::Failed
    }
}

/// Run one resumed turn and deliver its answer into the session's thread.
pub(crate) async fn run_resume_flow_turn(
    state: Arc<SlackState>,
    client: Arc<SlackHyperClient>,
    agent: Arc<AgentService>,
    bot_token: String,
    session_id: Uuid,
    channel_id: String,
    context_text: String,
) {
    // A completion that lands while ANY turn is live queues instead of
    // forking a second concurrent turn (#845): N completions become ONE
    // combined follow-up, not N stacked groups and N simultaneous provider
    // calls (the Slack 403 concurrency storm). A typed main turn holds the
    // cancel token, not the resume slot, so check it first; the resume slot
    // is then reserved atomically against other resume turns.
    if state.has_live_turn(session_id).await {
        state.enqueue_completion(session_id, QueuedUserMessage::plain(context_text));
        return;
    }
    let Some(guard) = state.try_begin_resume_turn(session_id) else {
        state.enqueue_completion(session_id, QueuedUserMessage::plain(context_text));
        return;
    };
    let channel = SlackChannelId::new(channel_id.clone());
    // Slack's own DM rule (handle_message parity): a DM channel id starts
    // with 'D' (#3228).
    let is_dm = channel_id.starts_with('D');
    let thread = state.session_thread(session_id).await.map(SlackTs::new);
    let token = SlackApiToken::new(SlackApiTokenValue::from(bot_token.clone()));
    let session = client.open_session(&token);

    // Open the flow group before the agent starts, so the live clock covers
    // the thinking latency as it does for a typed message.
    let turn_group_ts: Arc<Mutex<Option<SlackTs>>> = Arc::new(Mutex::new(None));
    sync_step_group(
        &session,
        &state,
        channel.clone(),
        thread.clone(),
        &turn_group_ts,
        Vec::new(),
    )
    .await;
    spawn_flow_ticker(client.clone(), state.clone(), turn_group_ts.clone());

    let flow = build_flow_progress(
        client.clone(),
        state.clone(),
        channel.clone(),
        thread.clone(),
        turn_group_ts.clone(),
        bot_token.clone(),
    );
    let approval_cb = make_approval_callback(state.clone());

    let result = agent
        .send_push_turn(
            session_id,
            context_text,
            None,
            None,
            Some(approval_cb),
            Some(flow.cb),
            "slack",
            Some(&channel_id),
            None,
        )
        .await;

    // Drain narration tasks so the group is settled from its full contents.
    let pending = {
        let mut g = flow.intermediate_handles.lock().expect("poisoned");
        std::mem::take(&mut *g)
    };
    for h in pending {
        if let Err(e) = h.await {
            tracing::warn!(error = %e, "Slack resume: intermediate fold task panicked");
        }
    }

    match result {
        Ok(response) => {
            let answer = strip_llm_artifacts(&response.content);
            let (answer, _img) = crate::utils::extract_img_markers(&answer);
            let (answer, _vid) = crate::utils::extract_vid_markers(&answer);
            let answer = crate::utils::redact_secrets_scoped(&answer, is_dm);
            // The answer a halted turn posted before its buttons is not
            // posted again from the sign-off (#2029).
            let answer = {
                let held = flow.posted.lock().await;
                strip_folded_notes(&answer, &super::options_host::held_paragraphs(&held))
            };
            if !answer.trim().is_empty() {
                for chunk in super::handler::split_message(&answer, 3000) {
                    if chunk.trim().is_empty() {
                        continue;
                    }
                    post_final_text(&session, &channel_id, thread.as_ref(), chunk).await;
                }
            }
            let ctx_max = agent.context_limit_for_session(session_id);
            let footer = crate::utils::format_ctx_footer(
                response.context_tokens,
                ctx_max,
                response.tokens_per_second,
            );
            settle_step_group(
                &session,
                &state,
                agent.as_ref(),
                session_id,
                channel.clone(),
                &channel_id,
                &turn_group_ts,
                TurnOutcome::Finished,
                &footer,
            )
            .await;
        }
        Err(e) => {
            tracing::warn!("[bg-resume] slack: resume turn failed for session {session_id}: {e}");
            let outcome = resume_failure_outcome(&e.to_string());
            settle_step_group(
                &session,
                &state,
                agent.as_ref(),
                session_id,
                channel.clone(),
                &channel_id,
                &turn_group_ts,
                outcome,
                "",
            )
            .await;
        }
    }

    // Release the slot before flushing so the follow-up turn can take it,
    // then drain+combine everything queued during this turn into ONE resume.
    drop(guard);
    flush_completions_after_turn(state, client, agent, bot_token, session_id, channel_id).await;
}

/// End-of-turn flush: drain everything queued for the session, combine the
/// context into ONE message (blank-line join, mirroring Telegram's detached
/// flush in `telegram/resume.rs`) and spawn a single guarded resume turn.
///
/// Spawned so the caller never blocks on the whole follow-up turn; that turn
/// flushes again at its end, so a continuing burst stays serialized into one
/// turn at a time rather than forking concurrent turns.
///
/// Returns a boxed future, not `async fn`: the resume turn awaits this flush
/// and the flush spawns the resume turn, so a concrete future would recurse
/// into itself and fail the `Send` bound `tokio::spawn` requires. Boxing erases
/// the recursive type, the same rail Telegram's `flush_queued_after_turn` uses.
pub(crate) fn flush_completions_after_turn(
    state: Arc<SlackState>,
    client: Arc<SlackHyperClient>,
    agent: Arc<AgentService>,
    bot_token: String,
    session_id: Uuid,
    channel_id: String,
) -> BoxFuture<'static, ()> {
    Box::pin(async move {
        let drained = state.drain_completions(session_id);
        if drained.is_empty() {
            return;
        }
        let combined = drained
            .iter()
            .map(|m| m.context_text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        tracing::info!(
            "Slack: {} background completion(s) queued during the turn for session \
             {session_id}, combining into one resume turn",
            drained.len()
        );
        let flip_client = client.clone();
        let flip_state = state.clone();
        let flip_agent = agent.clone();
        let flip_token = bot_token.clone();
        let flip_channel = channel_id.clone();
        tokio::spawn(async move {
            run_resume_flow_turn(
                state,
                client,
                agent,
                bot_token,
                session_id,
                channel_id,
                combined,
            )
            .await;
            // The combined delivery is the event the waiting step group holds
            // for (#1988): flip it now, exactly as the per-completion callback
            // does, so a queued burst does not leave the waiting line until the
            // next inbound message. Cheap no-op when nothing is waiting.
            super::handler::flip_waiting_group(
                &flip_client,
                &flip_state,
                flip_agent.as_ref(),
                flip_token,
                &flip_channel,
            )
            .await;
        });
    })
}
