//! Slash commands on `message/send` (#3366).
//!
//! A remote crab's composer sends `/usage`, `/models x/y`, `/new`, `/stop` as
//! plain text. Every chat channel catches that text in
//! [`commands::handle_command`] before the agent and executes it
//! mechanically; the A2A send path used to hand it straight to the LLM, which
//! answered with prose about a command that never ran. This module is the
//! channel handlers' command block, for a task instead of a chat: the text
//! either goes on to the agent or becomes the task's reply.

use super::{CancelStore, TaskStore};
use crate::a2a::{persistence, types::TaskState};
use crate::brain::agent::service::AgentService;
use crate::channels::commands::{self, ChannelCommand};
use crate::remote::scopes::{SCOPE_MANAGE, allows};
use crate::services::SessionService;
use uuid::Uuid;

/// What the send path does with one message after the command table saw it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SlashOutcome {
    /// Run the agent with this text: the original message, or the prompt a
    /// command resolved to (a skill body, `/plan <query>`, `/compact`).
    Agent(String),
    /// Complete the task with this text. The agent never runs.
    Reply(String),
}

/// Where a [`ChannelCommand`] goes, before any host-side work runs.
///
/// Split from [`resolve`] so the routing is testable without an agent: the
/// actions below need the session, the task stores and the plan files.
pub(crate) enum SlashRoute {
    /// Decided with no further work.
    Done(SlashOutcome),
    /// A text command, rendered by the channels' shared
    /// [`commands::try_execute_text_command`].
    Text(ChannelCommand),
    /// `/new`: open a fresh session and bind this conversation to it.
    NewSession,
    /// `/stop`: cancel the other A2A turns running in this conversation.
    Stop,
    /// `/clear`: the marker row, no agent turn (#1585).
    ClearContext,
    /// `/execute`: approve the plan unless a turn is running.
    ExecutePlan,
    /// `/discard`: cancel the running turn, then drop the plan.
    DiscardPlan,
}

/// The prompt every channel sends for `/compact`: compaction is an agent
/// turn, so the command resolves to its prompt rather than to a reply.
const COMPACT_PROMPT: &str =
    "[SYSTEM: Compact context now. Summarize this conversation for continuity.]";

/// Is the caller the owner, for the owner-gated commands?
///
/// Decision (#3366): only a credential carrying `a2a:manage` is the owner.
/// `require_bearer` (`a2a::server`) attaches the scopes a request earned:
/// the configured `[a2a].api_key` holds every scope, a paired `ocpair_`
/// token holds what its code carried, and the open loopback posture (no
/// api_key) holds the base scopes only, so it is never the owner. The bar is
/// `a2a:manage` and not "any authenticated caller" because the owner-only
/// commands are the same writes A2A already puts behind `a2a:manage`
/// (`/models x/y` is `models/switch`, `/cd` is `cwd/set`, `/new` and
/// `/rename` are session writes): a base-scope pairing must not reach them
/// through `message/send` text.
pub(crate) fn owner_from_scopes(granted: &[String]) -> bool {
    allows(granted, SCOPE_MANAGE)
}

/// The reply for a command that acts on the host process itself.
fn host_only(command: &str) -> String {
    format!(
        "{command} runs on the host only: it acts on the crab's process, so a remote send \
         cannot trigger it. Run it in the host's own terminal or chat."
    )
}

/// Route one command. `text` is the message as sent, which a non-command
/// hands to the agent unchanged.
///
/// The match is exhaustive on purpose: a new [`ChannelCommand`] variant does
/// not compile until somebody decides what a remote send does with it.
pub(crate) fn route(cmd: ChannelCommand, text: &str) -> SlashRoute {
    use SlashOutcome::{Agent, Reply};
    match cmd {
        ChannelCommand::NotACommand => SlashRoute::Done(Agent(text.to_string())),
        ChannelCommand::UserPrompt(prompt) | ChannelCommand::PlanModeWithQuery(prompt) => {
            SlashRoute::Done(Agent(prompt))
        }
        ChannelCommand::Compact => SlashRoute::Done(Agent(COMPACT_PROMPT.to_string())),
        // Process-level: an update, a restart or a shutdown of the crab is not
        // a remote send's call.
        ChannelCommand::Evolve => SlashRoute::Done(Reply(host_only("/evolve"))),
        ChannelCommand::Restart => SlashRoute::Done(Reply(host_only("/restart"))),
        ChannelCommand::Exit => SlashRoute::Done(Reply(host_only("/exit"))),
        // #2108: the session-prefix resolution lives with the Telegram
        // state; WhatsApp and Discord refuse it the same way.
        ChannelCommand::StopTarget(_) => SlashRoute::Done(Reply(
            "Targeted stop is not available over A2A. Send /stop in that session.".to_string(),
        )),
        // Keyboard pickers: a remote panel has no inline buttons, so they
        // answer with their text listing, as WhatsApp does.
        ChannelCommand::Models(resp) => SlashRoute::Done(Reply(resp.text)),
        ChannelCommand::Sessions(resp) => SlashRoute::Done(Reply(resp.text)),
        ChannelCommand::ChangeDir(resp) => SlashRoute::Done(Reply(resp.text)),
        ChannelCommand::Profiles(resp) => SlashRoute::Done(Reply(resp.text)),
        // `handle_command` already renamed the session; this is its receipt.
        ChannelCommand::Rename(body) => SlashRoute::Done(Reply(body)),
        ChannelCommand::NewSession => SlashRoute::NewSession,
        ChannelCommand::Stop => SlashRoute::Stop,
        ChannelCommand::ClearContext => SlashRoute::ClearContext,
        ChannelCommand::ExecutePlan => SlashRoute::ExecutePlan,
        ChannelCommand::DiscardPlan => SlashRoute::DiscardPlan,
        cmd @ (ChannelCommand::Help(_)
        | ChannelCommand::Usage(_)
        | ChannelCommand::MissionControl(_)
        | ChannelCommand::Doctor
        | ChannelCommand::Rtk(_)
        | ChannelCommand::UserSystem(_)
        | ChannelCommand::ModelSwitched(_)
        | ChannelCommand::UnknownCommand(_)
        | ChannelCommand::Architecture(_)
        | ChannelCommand::Attach(_)
        | ChannelCommand::Audit(_)
        | ChannelCommand::RespondTo(_)
        | ChannelCommand::Redact(_)
        | ChannelCommand::PlanMode(_)
        | ChannelCommand::ShowPlan(_)
        | ChannelCommand::Approve(_)
        | ChannelCommand::Skills(_)
        | ChannelCommand::TuiOnly(_)) => SlashRoute::Text(cmd),
    }
}

/// What one task's command needs from the send path.
pub(crate) struct SlashContext<'a> {
    pub agent: &'a AgentService,
    pub sessions: &'a SessionService,
    pub store: &'a TaskStore,
    pub cancel_store: &'a CancelStore,
    pub pool: &'a crate::db::Pool,
    pub session_id: Uuid,
    pub context_id: &'a str,
    /// The task carrying the command, which `/stop` must not cancel.
    pub task_id: &'a str,
}

/// Run `text` through the channels' command table for this task's session.
///
/// Text that does not open with `/` skips the table entirely: it is never a
/// command, and the table's user-command lookup reads the brain from disk.
pub(crate) async fn resolve(text: &str, is_owner: bool, cx: &SlashContext<'_>) -> SlashOutcome {
    if !text.trim_start().starts_with('/') {
        return SlashOutcome::Agent(text.to_string());
    }
    let cmd =
        commands::handle_command(text, cx.session_id, cx.agent, cx.sessions, is_owner, None).await;
    match route(cmd, text) {
        SlashRoute::Done(outcome) => outcome,
        SlashRoute::Text(cmd) => SlashOutcome::Reply(
            commands::try_execute_text_command(&cmd)
                .await
                .unwrap_or_default(),
        ),
        SlashRoute::NewSession => SlashOutcome::Reply(new_session(cx).await),
        SlashRoute::Stop => SlashOutcome::Reply(
            if stop_conversation(cx).await > 0 {
                "Operation cancelled."
            } else {
                "No operation in progress."
            }
            .to_string(),
        ),
        SlashRoute::ClearContext => {
            SlashOutcome::Reply(match cx.agent.clear_context(cx.session_id).await {
                Ok(receipt) => receipt.user_line(),
                Err(e) => {
                    tracing::error!("A2A /clear failed: {e}");
                    format!("/clear did nothing, the context is unchanged: {e}")
                }
            })
        }
        SlashRoute::ExecutePlan => {
            // Refused while busy, never queued, as on Telegram.
            if !running_in_conversation(cx).await.is_empty() {
                return SlashOutcome::Reply(
                    "⛔ A turn is running. /execute is refused while busy; try again when \
                     the turn finishes."
                        .to_string(),
                );
            }
            match crate::utils::plan_mode::try_approve(
                cx.session_id,
                crate::tui::plan::ApprovalSource::User,
            )
            .await
            {
                crate::utils::plan_mode::ApproveOutcome::Refused(reply) => {
                    SlashOutcome::Reply(reply)
                }
                crate::utils::plan_mode::ApproveOutcome::SeedTurn { prompt, .. } => {
                    SlashOutcome::Agent(prompt)
                }
            }
        }
        SlashRoute::DiscardPlan => {
            let cancelled = stop_conversation(cx).await > 0;
            let reply = crate::utils::plan_mode::discard(cx.session_id, cx.agent.context()).await;
            SlashOutcome::Reply(if cancelled {
                format!("⏹️ Cancelled the running turn. {reply}")
            } else {
                reply
            })
        }
    }
}

/// `/new`: a fresh session that inherits this one's working directory, and
/// this conversation's context bound to it, so the next send in the same
/// conversation lands there (the channels switch their chat's session the
/// same way).
async fn new_session(cx: &SlashContext<'_>) -> String {
    let prior = cx.sessions.get_session(cx.session_id).await.ok().flatten();
    match crate::channels::session_init::create_channel_session(
        cx.sessions,
        Some("A2A: new session".to_string()),
        prior.as_ref(),
    )
    .await
    {
        Ok(session) => {
            persistence::save_context_session(cx.pool, cx.context_id, session.id).await;
            commands::sync_provider_for_session(
                cx.agent,
                session.id,
                session.provider_name.as_deref(),
                session.model.as_deref(),
            )
            .await;
            format!("✅ New session started ({}).", session.id)
        }
        Err(e) => {
            tracing::error!("A2A /new: failed to create session: {e}");
            "Failed to create session.".to_string()
        }
    }
}

/// The other tasks of this conversation that are still running.
async fn running_in_conversation(cx: &SlashContext<'_>) -> Vec<String> {
    cx.store
        .read()
        .await
        .values()
        .filter(|task| {
            task.id != cx.task_id
                && task.context_id.as_deref() == Some(cx.context_id)
                && matches!(task.status.state, TaskState::Working)
        })
        .map(|task| task.id.clone())
        .collect()
}

/// Cancel every other running task of this conversation the way
/// `tasks/cancel` does: fire its token, then mark it `Canceled` so the turn
/// loop does not overwrite it. Returns how many were stopped.
async fn stop_conversation(cx: &SlashContext<'_>) -> usize {
    let running = running_in_conversation(cx).await;
    {
        let tokens = cx.cancel_store.read().await;
        for id in &running {
            if let Some(token) = tokens.get(id) {
                token.cancel();
            }
        }
    }
    let mut tasks = cx.store.write().await;
    for id in &running {
        if let Some(task) = tasks.get_mut(id) {
            task.status.state = TaskState::Canceled;
            task.status.timestamp = Some(chrono::Utc::now().to_rfc3339());
            persistence::upsert_task(cx.pool, task).await;
            tracing::info!("A2A: /stop canceled task {id}");
        }
    }
    running.len()
}
