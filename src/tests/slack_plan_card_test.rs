//! Slack plan card pins (#3459): what the renderer paints, which buttons
//! each plan status gets, and the wiring that makes taps and /execute act.
//!
//! The renderer is pure, so it is asserted directly. The handler wiring
//! (command arms, button arms, refresh triggers) is pinned with
//! `include_str!` slice assertions, the same split the GUI plan-strip pins
//! use: structural, no network, no cargo gates at authoring time.

use slack_morphism::prelude::*;

use crate::channels::slack::plan_card::{escape_mrkdwn, plan_keyboard, render_plan_card};
use crate::tui::plan::{PlanDocument, PlanStatus, PlanTask, TaskStatus};

const SESSION: &str = "0d1b7c00-0000-4000-8000-000000000345";

fn task(title: &str, status: TaskStatus) -> PlanTask {
    let mut t = PlanTask::new(
        1,
        title.to_string(),
        String::new(),
        crate::tui::plan::TaskType::Other(String::new()),
    );
    t.status = status;
    t
}

fn plan(title: &str, status: PlanStatus, tasks: Vec<PlanTask>) -> PlanDocument {
    PlanDocument {
        title: title.to_string(),
        status,
        tasks,
        ..PlanDocument::new(SESSION.parse().unwrap(), title.to_string())
    }
}

fn button_ids(kb: &SlackActionsBlock) -> Vec<String> {
    kb.elements
        .iter()
        .filter_map(|e| match e {
            SlackActionBlockElement::Button(b) => Some(b.action_id.0.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn an_editing_plan_offers_approve_and_discard() {
    let p = plan(
        "Slack card",
        PlanStatus::Editing,
        vec![task("first", TaskStatus::Pending)],
    );
    let kb = plan_keyboard(&p).expect("editing plan carries buttons");
    let ids = button_ids(&kb);
    assert_eq!(ids, vec!["plan:ok".to_string(), "plan:no".to_string()]);
}

#[test]
fn an_active_plan_offers_discard_only() {
    let p = plan(
        "Slack card",
        PlanStatus::Active,
        vec![task("first", TaskStatus::InProgress)],
    );
    let kb = plan_keyboard(&p).expect("active plan keeps discard");
    let ids = button_ids(&kb);
    assert_eq!(ids, vec!["plan:no".to_string()]);
}

#[test]
fn a_task_title_cannot_ping_the_channel() {
    // Slack highlights plain @here / @channel in mrkdwn, and a task title is
    // model-authored: one bad title would otherwise ping every member. The
    // zero-width space after @ breaks the highlight invisibly.
    let escaped = escape_mrkdwn("ping @here and @channel now");
    assert!(escaped.contains('\u{200b}'), "no @ neutraliser: {escaped}");
    assert!(!escaped.contains("@here"), "raw @here survived: {escaped}");
}

#[test]
fn formatting_marks_cannot_inject_mrkdwn() {
    let escaped = escape_mrkdwn("*bold* _ital_ `code` ~strike~");
    assert!(!escaped.contains("*bold*"), "raw * survived: {escaped}");
    assert!(!escaped.contains("_ital_"), "raw _ survived: {escaped}");
}

#[test]
fn the_card_header_carries_title_progress_and_status() {
    let p = plan(
        "Landing page",
        PlanStatus::Editing,
        vec![
            task("draft", TaskStatus::Completed),
            task("review", TaskStatus::Pending),
        ],
    );
    let rendered = render_plan_card(&p);
    assert!(rendered.text.contains("Landing page"), "{}", rendered.text);
    assert!(rendered.text.contains("1/2 done"), "{}", rendered.text);
    assert!(rendered.text.contains("Editing"), "{}", rendered.text);
}

#[test]
fn a_huge_checklist_is_bounded_with_a_tail_note() {
    // Slack caps a message at 50 blocks and section text at 3000 chars; the
    // renderer must stay inside both and announce what it dropped.
    let tasks: Vec<PlanTask> = (0..200)
        .map(|i| task(&format!("task {i}"), TaskStatus::Pending))
        .collect();
    let p = plan("Big plan", PlanStatus::Editing, tasks);
    let rendered = render_plan_card(&p);
    assert!(
        rendered.blocks.len() <= 50,
        "{} blocks",
        rendered.blocks.len()
    );
    assert!(
        rendered.text.contains("more"),
        "no tail note: {}",
        rendered.text
    );
}

#[test]
fn the_handler_wiring_acts_on_plans() {
    let handler = include_str!("../../src/channels/slack/handler.rs");

    // The three plan commands have their own arms before the catch-all,
    // so /execute can never fall into the `_ => {}` drop again.
    let exec = handler
        .find("ChannelCommand::ExecutePlan => {")
        .expect("ExecutePlan arm");
    let disc = handler
        .find("ChannelCommand::DiscardPlan => {")
        .expect("DiscardPlan arm");
    let show = handler
        .find("ChannelCommand::ShowPlan(body) => {")
        .expect("ShowPlan arm");
    let catch_all = handler.rfind("_ => {}").expect("catch-all");
    assert!(exec < catch_all && disc < catch_all && show < catch_all);

    // Busy gate: Approve and /execute are refused, never queued.
    assert!(handler.contains("/execute and Approve are refused while"));
    assert!(handler.contains("has_live_turn(session_id)"));
    assert!(handler.contains("plan_mode::try_approve("));

    // Discard cancels the turn first, then tombstones the card.
    assert!(handler.contains("cancel_session(session_id).await"));
    assert!(handler.contains("mark_discarded(&session, &state.slack_state, session_id)"));

    // Button taps: owner-gated, session resolved from the channel mirror.
    assert!(handler.contains("action_id == \"plan:ok\" || action_id == \"plan:no\""));
    assert!(handler.contains("channel_sessions"));
    assert!(handler.contains("non-owner {} clicked '{}' — refused (OC-01)"));
}

#[test]
fn the_card_refreshes_on_plan_events() {
    let handler = include_str!("../../src/channels/slack/handler.rs");
    let plan_card = include_str!("../../src/channels/slack/plan_card.rs");
    let state = include_str!("../../src/channels/slack/state.rs");

    // Two triggers: the plan tool completing, and PlanCompleted settle.
    assert!(handler.contains("if tool_name == \"plan\" {"));
    assert!(handler.contains("ProgressEvent::PlanCompleted { .. } =>"));
    assert_eq!(
        handler.matches("plan_card::refresh_plan_card").count(),
        2,
        "refresh must fire on exactly the two plan triggers"
    );

    // The mirror and its cleanup live in state + plan_card.
    assert!(state.contains("plan_cards: Mutex<HashMap<Uuid, (String, String)>>"));
    assert!(plan_card.contains("pub(super) async fn record_plan_card_location"));
    assert!(plan_card.contains("pub(super) async fn clear_plan_card"));
    assert!(plan_card.contains("clear_plan_card(state, session_id).await"));

    // A discarded plan never leaves a live card behind.
    assert!(plan_card.contains("🗑️ Plan discarded."));
}

// #3459 busy-gate regression: a normally finished turn must reap its cancel
// token so has_live_turn flips false and Approve is no longer refused. The old
// cleanup only reaped already-cancelled tokens, leaking every completed turn's
// token and deadlocking Approve. A superseded turn must still leave the newer
// live token intact.
#[tokio::test]
async fn finished_turn_reaps_its_token_so_approve_is_not_busy() {
    use crate::channels::slack::SlackState;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    let state = SlackState::new();
    let sid = Uuid::new_v4();
    let token = CancellationToken::new();
    state.store_cancel_token(sid, token.clone()).await;
    assert!(state.has_live_turn(sid).await, "a running turn is live");

    // Normal completion: the turn's own token is uncancelled, so cleanup reaps
    // it and the session stops looking live.
    state.remove_cancel_token(sid, &token).await;
    assert!(
        !state.has_live_turn(sid).await,
        "a finished turn must not keep the session busy"
    );
}

#[tokio::test]
async fn superseded_turn_keeps_the_newer_live_token() {
    use crate::channels::slack::SlackState;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    let state = SlackState::new();
    let sid = Uuid::new_v4();
    let old = CancellationToken::new();
    state.store_cancel_token(sid, old.clone()).await;

    // A newer turn replaces the old token (store cancels the old one).
    let new = CancellationToken::new();
    state.store_cancel_token(sid, new.clone()).await;
    assert!(old.is_cancelled(), "the superseded token is cancelled");

    // The old turn finishing must NOT reap the newer live token.
    state.remove_cancel_token(sid, &old).await;
    assert!(
        state.has_live_turn(sid).await,
        "the newer live turn must survive the old turn's cleanup"
    );

    // The newer turn finishing reaps its own token.
    state.remove_cancel_token(sid, &new).await;
    assert!(
        !state.has_live_turn(sid).await,
        "newer turn cleanup reaps it"
    );
}
