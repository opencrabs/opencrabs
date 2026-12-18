//! A remote turn on a crab, as its session's watchers see it (#3247).
//!
//! A turn that came in by A2A `message/send` publishes every progress step
//! to the session's hub, then exactly one terminal event. The window's own
//! turn publishes nothing there. A stop by `tasks/cancel` ends the turn as
//! cancelled on the hub and leaves the task `Canceled`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::a2a::handler::gui_stream::{Hub, Subscription, hub};
use crate::a2a::handler::{handle_send_message, new_cancel_store, new_task_store, tasks};
use crate::a2a::persistence;
use crate::a2a::test_helpers::helpers;
use crate::a2a::types::TaskState;
use crate::brain::agent::ProgressEvent;
use crate::brain::agent::service::AgentService;
use crate::brain::provider::{LLMRequest, LLMResponse, Provider, ProviderStream};
use crate::remote::events::Event;
use crate::services::{SessionService, remote_turn};
use crate::tests::agent_service_mocks::{MockProvider, create_test_service_with_provider};

/// How long a test waits for one event before it calls the stream silent.
const QUIET: Duration = Duration::from_millis(200);
/// How long a test waits for something it requires.
const PATIENCE: Duration = Duration::from_secs(10);

/// The events already waiting for `sub`, without waiting for more.
async fn drain(sub: &mut Subscription) -> Vec<Event> {
    let mut out = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout(QUIET, sub.next()).await {
        out.push(event);
    }
    out
}

fn is_terminal(event: &Event) -> bool {
    matches!(
        event,
        Event::TurnDone { .. } | Event::TurnFailed { .. } | Event::TurnCancelled { .. }
    )
}

/// The mock answer, held back until `gate` opens, so a test can stop the
/// turn while it is provably running.
struct GatedProvider {
    gate: CancellationToken,
}

#[async_trait]
impl Provider for GatedProvider {
    async fn complete(&self, request: LLMRequest) -> crate::brain::provider::Result<LLMResponse> {
        self.gate.cancelled().await;
        MockProvider.complete(request).await
    }

    async fn stream(&self, request: LLMRequest) -> crate::brain::provider::Result<ProviderStream> {
        self.gate.cancelled().await;
        MockProvider.stream(request).await
    }

    fn name(&self) -> &str {
        "gated"
    }

    fn default_model(&self) -> &str {
        "mock-model"
    }

    fn supported_models(&self) -> Vec<String> {
        vec!["mock-model".to_string()]
    }

    fn context_window(&self, _model: &str) -> Option<u32> {
        Some(4096)
    }

    fn calculate_cost(&self, _model: &str, _input: u32, _output: u32) -> f64 {
        0.0
    }
}

#[tokio::test]
async fn a_remote_turn_publishes_its_progress_then_done_in_order() {
    let (agent, session) = create_test_service_with_provider(Arc::new(MockProvider)).await;
    let hub = Arc::new(Hub::default());
    let mut sub = hub.subscribe(session);

    let result = remote_turn::run(
        &agent,
        Arc::clone(&hub),
        session,
        "hello".to_string(),
        CancellationToken::new(),
        None,
    )
    .await;
    assert!(result.is_ok(), "{result:?}");

    let events = drain(&mut sub).await;
    let (last, progress) = events
        .split_last()
        .unwrap_or_else(|| panic!("the watcher saw nothing"));
    assert_eq!(
        last,
        &Event::TurnDone {
            session_id: session
        }
    );
    assert!(
        progress.iter().any(|event| matches!(
            event,
            Event::Turn {
                progress: ProgressEvent::Thinking,
                ..
            }
        )),
        "the turn's steps never reached the watcher: {events:?}"
    );
    for event in progress {
        match event {
            Event::Turn { session_id, .. } => assert_eq!(*session_id, session),
            other => panic!("a non-progress event before the end: {other:?}"),
        }
    }
}

#[tokio::test]
async fn the_progress_callback_publishes_each_step_on_its_own_session() {
    let hub = Arc::new(Hub::default());
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let mut on_a = hub.subscribe(a);
    let mut on_b = hub.subscribe(b);
    let publish = remote_turn::progress_to(Arc::clone(&hub));
    let steps = [
        ProgressEvent::Thinking,
        ProgressEvent::StreamingChunk { text: "one".into() },
        ProgressEvent::StreamingChunk { text: "two".into() },
    ];
    for step in steps.iter().cloned() {
        publish(a, step);
    }
    let want: Vec<Event> = steps
        .into_iter()
        .map(|progress| Event::Turn {
            session_id: a,
            progress,
        })
        .collect();
    assert_eq!(drain(&mut on_a).await, want);
    assert!(drain(&mut on_b).await.is_empty(), "b saw a's turn");
}

#[tokio::test]
async fn a_local_window_turn_publishes_nothing_on_the_hub() {
    let (agent, session) = create_test_service_with_provider(Arc::new(MockProvider)).await;
    let mut sub = hub().subscribe(session);

    // The window's own call (gui/agent_bridge.rs): no per-call progress
    // callback, channel `tui`.
    let result = agent
        .send_message_with_tools_and_display(
            session,
            "hello".to_string(),
            None,
            None,
            Some(CancellationToken::new()),
            None,
            None,
            "tui",
            None,
            None,
        )
        .await;
    assert!(result.is_ok(), "{result:?}");
    let seen = drain(&mut sub).await;
    assert!(seen.is_empty(), "a local turn reached the hub: {seen:?}");
}

#[tokio::test]
async fn a_remote_turn_stopped_before_it_ends_closes_as_cancelled() {
    let (agent, session) = create_test_service_with_provider(Arc::new(MockProvider)).await;
    let hub = Arc::new(Hub::default());
    let mut sub = hub.subscribe(session);
    let cancel = CancellationToken::new();
    cancel.cancel();

    let _ = remote_turn::run(
        &agent,
        Arc::clone(&hub),
        session,
        "hello".to_string(),
        cancel,
        None,
    )
    .await;

    let events = drain(&mut sub).await;
    let terminal: Vec<&Event> = events.iter().filter(|e| is_terminal(e)).collect();
    assert_eq!(
        terminal,
        vec![&Event::TurnCancelled {
            session_id: session
        }],
        "{events:?}"
    );
    assert_eq!(events.last(), terminal.first().copied());
}

#[tokio::test]
async fn tasks_cancel_on_a_running_remote_turn_emits_cancelled_and_keeps_canceled() {
    let ctx = helpers::placeholder_service_context().await;
    let gate = CancellationToken::new();
    let provider = Arc::new(GatedProvider { gate: gate.clone() });
    let agent = Arc::new(AgentService::new_for_test(provider, ctx.clone()).await);
    let session = SessionService::new(ctx.clone())
        .create_session(Some("remote stop".to_string()))
        .await
        .expect("session");
    let context_id = format!("ctx-stop-{}", session.id);
    persistence::save_context_session(&ctx.pool(), &context_id, session.id).await;
    let mut sub = hub().subscribe(session.id);
    let store = new_task_store();
    let cancels = new_cancel_store();

    let sent = handle_send_message(
        serde_json::json!(1),
        serde_json::json!({
            "message": {
                "role": "user",
                "parts": [{"text": "a long one"}],
                "contextId": context_id,
            }
        }),
        store.clone(),
        cancels.clone(),
        agent,
        ctx.clone(),
        false,
    )
    .await;
    let task_id = sent
        .result
        .as_ref()
        .and_then(|r| r["id"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no task id: {:?}", sent.error));

    // The first step proves the turn is running with its token registered.
    let first = tokio::time::timeout(PATIENCE, sub.next())
        .await
        .unwrap_or_else(|_| panic!("the turn never started"));
    assert!(matches!(first, Some(Event::Turn { .. })), "{first:?}");

    let stopped = tasks::handle_cancel_task(
        serde_json::json!(2),
        serde_json::json!({ "id": task_id }),
        store.clone(),
        cancels.clone(),
        &ctx.pool(),
    )
    .await;
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    gate.cancel();

    let terminal = loop {
        let next = tokio::time::timeout(PATIENCE, sub.next())
            .await
            .unwrap_or_else(|_| panic!("the turn never ended"));
        match next {
            Some(event) if is_terminal(&event) => break event,
            Some(_) => {}
            None => panic!("the session channel closed"),
        }
    };
    assert_eq!(
        terminal,
        Event::TurnCancelled {
            session_id: session.id
        }
    );

    // The turn is done once its token leaves the store; the stop it saw must
    // not have been overwritten as `Completed` or `Failed`.
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while cancels.read().await.contains_key(&task_id) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the turn kept its token"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let state = store
        .read()
        .await
        .get(&task_id)
        .map(|task| task.status.state.clone());
    assert!(matches!(state, Some(TaskState::Canceled)), "{state:?}");
}

/// The class, not one call site: only the remote turn builds a turn event in
/// shipped code, so no window, channel or brain path can start publishing
/// its turns on the hub without passing through `services::remote_turn`.
#[test]
fn only_the_remote_turn_builds_turn_events() {
    // Consumers of `a2a::Event::Turn*` may match on them (and stay audited
    // here); only `services::remote_turn` may construct them. Same audited-
    // consumer pattern as `remote/events.rs`.
    const ALLOWED: &[&str] = &[
        "remote/events.rs",
        "services/remote_turn.rs",
        "gui/agent_bridge.rs",
        "cli/ui.rs",
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![root.clone()];
    let mut offenders = Vec::new();
    let mut builders = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{dir:?}: {e}"));
        for entry in entries {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "tests") {
                    stack.push(path);
                }
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let rel = path
                .strip_prefix(&root)
                .unwrap_or(path.as_path())
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&path).expect("read source");
            let shipped = text.split("#[cfg(test)]").next().unwrap_or_default();
            for (n, line) in shipped.lines().enumerate() {
                if line.trim_start().starts_with("//") || !names_turn_event(line) {
                    continue;
                }
                if ALLOWED.contains(&rel.as_str()) {
                    builders += 1;
                } else {
                    offenders.push(format!("src/{rel}:{}", n + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "turn events built outside services::remote_turn: {offenders:?}"
    );
    assert!(builders > 0, "the scan found no turn event at all");
}

/// Whether `line` names `Event::Turn*` itself, not a longer type that ends in
/// `Event` (`TurnEvent::TurnDone`, `CliEvent::TurnFailed`).
fn names_turn_event(line: &str) -> bool {
    line.match_indices("Event::Turn").any(|(at, _)| {
        line.get(..at)
            .and_then(|before| before.chars().next_back())
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
    })
}
