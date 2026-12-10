//! A slash command sent to a remote crab runs on the host (#3366).
//!
//! `message/send` used to hand every text to the agent, so `/usage` typed
//! into a remote crab's composer came back as the far side's LLM prose about
//! usage. Every channel runs the text through `channels::commands` first; the
//! A2A send path now does the same, and answers a command with its text as
//! the task's reply. Owner-only commands are honoured only for a credential
//! carrying `a2a:manage`.

use std::sync::Arc;
use std::time::Duration;

use crate::a2a::handler::slash::{SlashOutcome, SlashRoute, owner_from_scopes, route};
use crate::a2a::handler::{TaskStore, handle_send_message, new_cancel_store, new_task_store};
use crate::a2a::test_helpers::helpers;
use crate::a2a::types::{Task, TaskState};
use crate::brain::agent::service::AgentService;
use crate::channels::commands::{ChannelCommand, ProvidersResponse};
use crate::remote::scopes::{ALL_SCOPES, BASE_SCOPES, SCOPE_MANAGE};
use crate::services::ServiceContext;
use crate::tests::agent_service_mocks::MockProvider;

/// How long a test waits for the background task to settle.
const PATIENCE: Duration = Duration::from_secs(10);

fn scopes(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// Send `text` as a new conversation and wait for the task to leave
/// `Working`.
async fn send_and_settle(
    text: &str,
    is_owner: bool,
    agent: Arc<AgentService>,
    ctx: ServiceContext,
) -> Task {
    let store: TaskStore = new_task_store();
    let sent = handle_send_message(
        serde_json::json!(1),
        serde_json::json!({
            "message": {
                "role": "user",
                "parts": [{"text": text}],
            }
        }),
        store.clone(),
        new_cancel_store(),
        agent,
        ctx,
        is_owner,
    )
    .await;
    let task_id = sent
        .result
        .as_ref()
        .and_then(|r| r["id"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no task id: {:?}", sent.error));

    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let task = store.read().await.get(&task_id).cloned();
        if let Some(task) = task
            && !matches!(task.status.state, TaskState::Working)
        {
            return task;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "task {task_id} never settled"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Every text part of every artifact, joined: what the remote panel shows.
fn answer_of(task: &Task) -> String {
    task.artifacts
        .iter()
        .flat_map(|a| a.parts.iter())
        .filter_map(|p| p.text.as_deref())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_slash_usage_is_answered_on_the_host_not_by_the_agent() {
    // The placeholder provider fails every completion, so a task that reached
    // the agent would end `Failed`. `Completed` with the dashboard proves the
    // command table answered it.
    let ctx = helpers::placeholder_service_context().await;
    let agent = helpers::placeholder_agent_service().await;

    let task = send_and_settle("/usage", true, agent, ctx).await;

    assert!(
        matches!(task.status.state, TaskState::Completed),
        "{:?}: {}",
        task.status.state,
        answer_of(&task)
    );
    assert!(
        answer_of(&task).contains("Usage Dashboard"),
        "the reply is the host's /usage text: {}",
        answer_of(&task)
    );
}

#[tokio::test]
async fn plain_text_still_reaches_the_agent() {
    let ctx = helpers::placeholder_service_context().await;
    let agent = Arc::new(AgentService::new_for_test(Arc::new(MockProvider), ctx.clone()).await);

    let task = send_and_settle("hello there", true, agent, ctx).await;

    assert!(
        matches!(task.status.state, TaskState::Completed),
        "{:?}",
        task.status.state
    );
    assert!(
        answer_of(&task).contains("This is a test response"),
        "plain text is the agent's turn: {}",
        answer_of(&task)
    );
}

#[tokio::test]
async fn an_unauthenticated_caller_gets_the_owner_only_refusal() {
    // The open loopback posture and a default pairing both hold the base
    // scopes only: neither is the owner.
    assert!(!owner_from_scopes(&scopes(BASE_SCOPES)));
    assert!(owner_from_scopes(&scopes(ALL_SCOPES)));
    assert!(owner_from_scopes(&scopes(&[SCOPE_MANAGE])));

    let ctx = helpers::placeholder_service_context().await;
    let agent = helpers::placeholder_agent_service().await;

    let task = send_and_settle(
        "/usage",
        owner_from_scopes(&scopes(BASE_SCOPES)),
        agent,
        ctx,
    )
    .await;

    assert!(
        matches!(task.status.state, TaskState::Completed),
        "a refusal is an answer, not a failure: {:?}",
        task.status.state
    );
    let answer = answer_of(&task);
    assert!(
        answer.to_lowercase().contains("owner"),
        "the refusal names owner-only: {answer}"
    );
    assert!(
        !answer.contains("Usage Dashboard"),
        "a non-owner must not see the dashboard: {answer}"
    );
}

#[test]
fn not_a_command_goes_to_the_agent_unchanged() {
    match route(ChannelCommand::NotACommand, "/home/me/notes.txt says hi") {
        SlashRoute::Done(SlashOutcome::Agent(text)) => {
            assert_eq!(text, "/home/me/notes.txt says hi")
        }
        _ => panic!("NotACommand must fall through to the agent"),
    }
}

#[test]
fn a_user_prompt_forwards_its_prompt_to_the_agent() {
    match route(
        ChannelCommand::UserPrompt("run the skill body".to_string()),
        "/myskill",
    ) {
        SlashRoute::Done(SlashOutcome::Agent(text)) => assert_eq!(text, "run the skill body"),
        _ => panic!("UserPrompt must reach the agent with its prompt"),
    }
}

#[test]
fn a_keyboard_picker_answers_with_its_text_form() {
    let picker = ProvidersResponse {
        current_provider: "anthropic".to_string(),
        current_model: "m".to_string(),
        providers: vec![],
        text: "providers listed here".to_string(),
    };
    match route(ChannelCommand::Models(picker), "/models") {
        SlashRoute::Done(SlashOutcome::Reply(text)) => assert_eq!(text, "providers listed here"),
        _ => panic!("/models must answer with its text listing"),
    }
}

#[test]
fn process_level_commands_are_refused_over_a2a() {
    for cmd in [
        ChannelCommand::Evolve,
        ChannelCommand::Restart,
        ChannelCommand::Exit,
    ] {
        match route(cmd, "/restart") {
            SlashRoute::Done(SlashOutcome::Reply(text)) => {
                assert!(text.contains("host"), "the refusal says where: {text}")
            }
            _ => panic!("evolve/restart/exit must not run from a remote send"),
        }
    }
}

#[test]
fn usage_text_is_rendered_by_the_shared_text_renderer() {
    assert!(matches!(
        route(ChannelCommand::Usage("stats".to_string()), "/usage"),
        SlashRoute::Text(ChannelCommand::Usage(_))
    ));
}
