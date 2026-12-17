//! Persistent per-session plan card for Slack (Slack parity with Telegram).
//!
//! Slack had no plan surface at all: the agent said "the plan is on the card"
//! and nothing was on the card, because no card existed. The word "plan" did
//! not appear anywhere under `src/channels/slack/`. The plan system itself
//! worked — the user just could never see it: no scope card, no approval
//! buttons, no task bullets.
//!
//! This module is the renderer only: it turns a [`PlanDocument`] into Block
//! Kit blocks plus a plain-text mirror. State tracking, refresh triggers and
//! the button interaction wiring live in their own modules, exactly like
//! Telegram (`telegram/plan_card.rs`) and Discord (`discord/plan_card.rs`).
//!
//! Buttons mirror Telegram's `PlanKb` semantics, which the Slack audit called
//! the source of truth for approval UX: `plan:ok` + `plan:no` while the design
//! plan is Editing, `plan:no` only while the checklist is Active, none
//! otherwise. The footer names the slash commands too, so approval works even
//! where Block Kit buttons do not render.
//!
//! Two Slack limits are load-bearing: a message carries at most
//! [`MAX_BLOCKS`] blocks and one section text is capped at 3000 chars, so the
//! checklist rows are budgeted under [`ROWS_SECTION_CAP`] and [`ROWS_TASK_CAP`]
//! and the dropped tail is announced with a `… +N more` line, the same rule
//! Discord's card uses.

use slack_morphism::prelude::*;

use uuid::Uuid;

use super::governor::GatedWrites;
use super::state::SlackState;
use crate::tui::plan::{PlanDocument, PlanStatus, TaskStatus, status_mark};

/// Per-row text cap. A task title is a sentence, not a paragraph; a wrapped
/// row eats the space a later task would have used. Same cap as Discord.
const ROW_TEXT_CAP: usize = 90;

/// Title cap on the card header. Same cap as Discord.
const TITLE_CAP: usize = 120;

/// Char budget for one checklist section's mrkdwn text. Slack rejects section
/// text over 3000 chars, so the rows stop short of it with headroom for the
/// dropped-row tail.
const ROWS_SECTION_CAP: usize = 2800;

/// Row ceiling: a Slack card is a card, not the whole plan scroll. Rows past
/// it fold into the tail note.
const ROWS_TASK_CAP: usize = 40;

/// Slack renders at most 50 blocks per message. Header, checklist sections,
/// buttons and footer all share the budget; the checklist is what gets cut.
const MAX_BLOCKS: usize = 50;

/// A rendered plan card: Block Kit blocks for the rich post, plain text for
/// the signature dedupe and the text-only fallback when a blocks post is
/// rejected (the `blocks` module's delivery rule).
pub(crate) struct RenderedPlanCard {
    pub(crate) blocks: Vec<SlackBlock>,
    /// Plain-text mirror of the card. Its equality is the repaint signature:
    /// an unchanged checklist paints nothing, per #809.
    pub(crate) text: String,
}

/// Escape the mrkdwn a plan title or task can carry.
///
/// Card text is model-authored. `*foo*` turns a task title into bold noise,
/// and `<@U123>`, `<!here>` or a raw URL in `<...>` would ping people or
/// render as links from inside a checklist row. Slack honors HTML entities
/// for angle brackets (there is no backslash escape for them) and backslash
/// escapes for the formatting characters. `&` first so the entities
/// introduced afterwards are not themselves escaped.
pub(crate) fn escape_mrkdwn(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            // Slack highlights plain @here / @channel / @usergroup text in
            // mrkdwn, so a model-authored title containing one would ping
            // the whole channel. A zero-width space after the @ breaks the
            // highlight without changing what the reader sees — the same
            // neutraliser Discord's card relies on for @everyone.
            '@' => {
                out.push('@');
                out.push('\u{200b}');
            }
            '*' | '_' | '`' | '~' => {
                out.push('\\');
                out.push(c);
            }
            other => out.push(other),
        }
    }
    out
}

/// The plan's own status word. `PlanStatus` serializes by hand and has no
/// `Display`, so the card names the two states here rather than printing a
/// `Debug` form no user should read. Same word as Discord's card.
fn status_word(status: &PlanStatus) -> &'static str {
    match status {
        PlanStatus::Editing => "Editing",
        PlanStatus::Active => "Active",
    }
}

/// Inline buttons for this plan state, `None` when no buttons apply.
///
/// Telegram's `PlanKb` is the source of truth for approval UX, mirrored here:
/// `plan:ok` + `plan:no` while the design plan is Editing, `plan:no` only
/// while the checklist is Active, none otherwise. The session id rides in
/// `value` as a fallback; the authoritative session lookup on a tap is the
/// channel→session mirror in `SlackState`, which the handler reads first.
/// Callback ids use the `plan:` prefix, deliberately distinct from
/// tool-approval `approve:{id}` so the two can never collide.
pub(crate) fn plan_keyboard(plan: &PlanDocument) -> Option<SlackActionsBlock> {
    let session = plan.session_id.to_string();
    let mut buttons: Vec<SlackActionBlockElement> = Vec::new();
    if matches!(plan.status, PlanStatus::Editing) {
        buttons.push(
            SlackBlockButtonElement::new(
                SlackActionId("plan:ok".to_string()),
                "✅ Approve plan".into(),
            )
            .with_value(session.clone())
            .with_style(SlackBlockButtonStyle::Primary)
            .into(),
        );
    }
    if matches!(plan.status, PlanStatus::Editing | PlanStatus::Active) {
        buttons.push(
            SlackBlockButtonElement::new(SlackActionId("plan:no".to_string()), "🗑 Discard".into())
                .with_value(session)
                .with_style(SlackBlockButtonStyle::Danger)
                .into(),
        );
    }
    (!buttons.is_empty()).then(|| SlackActionsBlock::new(buttons))
}

/// The footer guidance line, keyed by plan status. The slash commands are
/// named even when buttons render, so approval works on any client.
fn footer_line(status: &PlanStatus) -> &'static str {
    match status {
        PlanStatus::Editing => "Approve with /execute · Discard with /discard",
        PlanStatus::Active => "Checklist running — this card updates live",
    }
}

/// One checklist row: status mark, escaped title, quality glyph, verdict badge.
fn row_text(task: &crate::tui::plan::PlanTask) -> String {
    let mut row = format!(
        "{} {}",
        status_mark(&task.status),
        escape_mrkdwn(crate::utils::truncate_str(task.title.trim(), ROW_TEXT_CAP))
    );
    row.push_str(&crate::tui::plan::quality_glyph_suffix(task));
    if let Some(verdict) = task.verification.as_ref() {
        row.push_str(&format!(" {}", verdict.badge()));
    }
    row
}

/// Render the card: header with progress, one bullet per task, buttons while
/// they apply, footer guidance.
pub(crate) fn render_plan_card(plan: &PlanDocument) -> RenderedPlanCard {
    let total = plan.tasks.len();
    let done = plan
        .tasks
        .iter()
        .filter(|t| matches!(t.status, TaskStatus::Completed))
        .count();

    // Header: title over progress, one section. An empty title renders the
    // pre-init Editing sidecar as a bare progress line.
    let mut header = String::new();
    let title = plan.title.trim();
    if !title.is_empty() {
        header.push_str(&format!(
            "📋 *{}*\n",
            escape_mrkdwn(crate::utils::truncate_str(title, TITLE_CAP))
        ));
    }
    header.push_str(&format!(
        "`{done}/{total} done` · {}",
        status_word(&plan.status)
    ));

    // Plain-text mirror: header, rows, tail, footer. Signature dedupe reads
    // this, so it must cover everything that can change between paints.
    let mut text = String::new();
    for line in header.lines() {
        text.push_str(line.trim_matches('*'));
        text.push('\n');
    }

    let mut blocks: Vec<SlackBlock> = vec![section(&header)];

    // Checklist. Rows share one budgeted section; a plan that outgrows it
    // announces the dropped tail rather than failing the post.
    if total == 0 {
        blocks.push(context("No checklist yet."));
        text.push_str("No checklist yet.\n");
    } else {
        let rows: Vec<String> = plan.tasks.iter().map(row_text).collect();
        let mut current = String::new();
        let mut painted = 0usize;
        for row in &rows {
            let candidate_len = current.chars().count() + row.chars().count() + 2;
            if candidate_len > ROWS_SECTION_CAP
                || painted >= ROWS_TASK_CAP
                || blocks.len() + 2 >= MAX_BLOCKS
            {
                break;
            }
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(row);
            text.push_str(row);
            text.push('\n');
            painted += 1;
        }
        if painted < rows.len() {
            let tail = format!("… +{} more", rows.len() - painted);
            current.push_str(&format!("\n_{tail}_"));
            text.push_str(&tail);
            text.push('\n');
        }
        blocks.push(section(&current));
    }

    if let Some(keyboard) = plan_keyboard(plan) {
        blocks.push(keyboard.into());
    }
    let footer = footer_line(&plan.status);
    blocks.push(context(footer));
    text.push_str(footer);
    text.push('\n');
    RenderedPlanCard { blocks, text }
}

fn section(mrkdwn: &str) -> SlackBlock {
    SlackBlock::Section(SlackSectionBlock::new().with_text(SlackBlockText::MarkDown(
        SlackBlockMarkDownText::new(mrkdwn.to_string()),
    )))
}

fn context(mrkdwn: &str) -> SlackBlock {
    SlackBlock::Context(SlackContextBlock::new(vec![
        SlackContextBlockElement::MarkDown(SlackBlockMarkDownText::new(mrkdwn.to_string())),
    ]))
}

// ── Lifecycle (#3459, task 3) ────────────────────────────────────────────
//
// Mirror, refresh and cleanup. The renderer above is pure; everything that
// touches SlackState or the Slack API lives here, so the same split the
// Telegram card uses (render vs refresh in `telegram/plan_card.rs`).

/// Store where a session's plan card lives: (channel_id, ts). Called by
/// [`refresh_plan_card`] right after the card is posted, so every later
/// refresh edits in place. `pub(super)`: the button callback (task 4) uses
/// the same mirror to know which message to re-render after a tap.
pub(super) async fn record_plan_card_location(
    state: &SlackState,
    session_id: Uuid,
    channel_id: String,
    ts: String,
) {
    state
        .plan_cards
        .lock()
        .await
        .insert(session_id, (channel_id, ts));
}

/// Where a session's plan card lives, if one was ever posted.
pub(super) async fn plan_card_location(
    state: &SlackState,
    session_id: Uuid,
) -> Option<(String, String)> {
    state.plan_cards.lock().await.get(&session_id).cloned()
}

/// Drop a session's plan-card mirror. The cleanup path: when the plan
/// document disappears (deleted, `/discard`, archived out) the card message
/// has nothing left to show, so the mirror goes with it and the next
/// refresh posts fresh when a new plan is created.
pub(super) async fn clear_plan_card(state: &SlackState, session_id: Uuid) {
    state.plan_cards.lock().await.remove(&session_id);
}

/// Post or edit the session's plan card (#3459).
///
/// Telegram's `refresh_plan_card` semantics, mapped to Slack's chrome API:
/// load the session's plan document, render it, and either `chat.update`
/// the tracked message or post a fresh one in the turn's thread and record
/// its ts. A vanished plan document clears the mirror instead of posting,
/// which is the cleanup path — a discarded plan must not leave a card
/// that pretends a plan still exists.
///
/// Call sites are the progress-event arms in `handler.rs` (plan tool
/// completed, plan completed): the same trigger points Telegram's
/// `stream_loop` refreshes on, narrowed because Slack has no per-tick
/// flow message to piggyback on.
pub(crate) async fn refresh_plan_card(
    client: &SlackHyperClient,
    token: &SlackApiToken,
    state: &SlackState,
    channel: SlackChannelId,
    thread_ts: Option<SlackTs>,
    session_id: Uuid,
) {
    let Some(plan) = crate::utils::plan_files::load_plan(session_id).await else {
        clear_plan_card(state, session_id).await;
        return;
    };

    let rendered = render_plan_card(&plan);
    let content = SlackMessageContent::new()
        .with_text(rendered.text.clone())
        .with_blocks(rendered.blocks);

    let slack = client.open_session(token);

    // Edit in place when the mirror knows the card's message; post fresh
    // and record when it does not. An edit failure is retried as a fresh
    // post once: the old card may have been deleted by a user, and the
    // mirror must not end up pointing at a message that no longer exists.
    if let Some((card_channel, ts)) = plan_card_location(state, session_id).await {
        let upd = SlackApiChatUpdateRequest::new(
            SlackChannelId::new(card_channel.clone()),
            content.clone(),
            SlackTs::new(ts.clone()),
        );
        if let Err(e) = slack.update(&upd).await {
            tracing::warn!("Slack: plan card edit failed (ts={ts}), re-posting fresh: {e}");
        } else {
            return;
        }
    }

    let mut req = SlackApiChatPostMessageRequest::new(channel.clone(), content);
    if let Some(ref t) = thread_ts {
        req = req.with_thread_ts(t.clone());
    }
    match slack.post(&req).await {
        Ok(resp) => {
            let ts = resp.ts.to_string();
            record_plan_card_location(state, session_id, channel.to_string(), ts).await;
        }
        Err(e) => {
            tracing::warn!("Slack: plan card post failed: {e}");
        }
    }
}

/// Tombstone a discarded plan's card: edit the tracked message down to a
/// short note and drop the mirror. Called from the /discard command arm and
/// the `plan:no` button, where no turn runs to refresh the card away — the
/// same reason Telegram removes the whole card on discard. An edit failure
/// is logged and the mirror is cleared regardless: a stale mirror is worse
/// than a stale card, because it blocks the next plan's fresh post.
pub(super) async fn mark_discarded(
    session: &SlackClientSession<'_, slack_morphism::hyper_tokio::SlackClientHyperHttpsConnector>,
    state: &SlackState,
    session_id: Uuid,
) {
    let Some((card_channel, ts)) = plan_card_location(state, session_id).await else {
        return;
    };
    let tombstone = SlackMessageContent::new().with_text("🗑️ Plan discarded.".to_string());
    let upd = SlackApiChatUpdateRequest::new(
        SlackChannelId::new(card_channel),
        tombstone,
        SlackTs::new(ts),
    );
    if let Err(e) = session.update(&upd).await {
        tracing::warn!("Slack: plan card tombstone edit failed: {e}");
    }
    clear_plan_card(state, session_id).await;
}
