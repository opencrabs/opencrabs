//! Tool approval on a remote crab (#3249, part of #3210).
//!
//! A turn that came in by A2A asks the surfaces watching its session when
//! the policy leaves a tool to a human, and the answer reaches the tool that
//! waits on it: a yes runs it, a no denies it, "allow for this turn" runs it
//! and every later tool of the turn without asking again. A turn nobody
//! answers is denied and forgotten. The window's own turn asks nobody.
//!
//! The answer is `session/approval-answer`, behind `a2a:manage`: driven
//! through the real router, a credential without it is refused and the
//! request keeps waiting; one with it reaches the tool.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::a2a::handler::gui_stream::{Hub, Subscription, hub};
use crate::a2a::handler::{dispatch, new_cancel_store, new_task_store};
use crate::a2a::server::build_router;
use crate::a2a::types::{JsonRpcRequest, JsonRpcResponse, error_codes};
use crate::brain::agent::ToolApprovalInfo;
use crate::brain::agent::service::AgentService;
use crate::brain::provider::Provider;
use crate::brain::tools::ToolRegistry;
use crate::remote::events::Event;
use crate::remote::pairing::{PairingStore, Selection};
use crate::remote::scopes::{SCOPE_MANAGE, SCOPE_READ, SCOPE_SEND};
use crate::services::remote_approval::{self, AnswerError, Decision};
use crate::services::{ServiceContext, SessionService, remote_turn};
use crate::tests::agent_service_mocks::{MockProviderWithNamedTool, MockProviderWithTwoToolCalls};
use crate::tests::remote_session_write_test::{paired_token, post, state_with};

/// How long a test waits for something it requires.
const PATIENCE: Duration = Duration::from_secs(30);

/// A tool that needs approval and counts the times it ran.
struct CountingGatedTool {
    ran: Arc<AtomicUsize>,
}

#[async_trait]
impl crate::brain::tools::Tool for CountingGatedTool {
    fn name(&self) -> &str {
        "approval_tool"
    }

    fn description(&self) -> &str {
        "A tool that requires approval"
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }

    fn capabilities(&self) -> Vec<crate::brain::tools::ToolCapability> {
        vec![crate::brain::tools::ToolCapability::ExecuteShell]
    }

    fn requires_approval(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        _input: serde_json::Value,
        _context: &crate::brain::tools::ToolExecutionContext,
    ) -> crate::brain::tools::Result<crate::brain::tools::ToolResult> {
        self.ran.fetch_add(1, Ordering::SeqCst);
        Ok(crate::brain::tools::ToolResult::success("ran".to_string()))
    }
}

/// A crab on `provider` with [`CountingGatedTool`] under the gating policy of
/// `new_for_test`, one session, and the tool's run counter.
async fn gated(provider: Arc<dyn Provider>) -> (AgentService, Uuid, Arc<AtomicUsize>) {
    let ctx = crate::a2a::test_helpers::helpers::placeholder_service_context().await;
    let ran = Arc::new(AtomicUsize::new(0));
    let registry = ToolRegistry::new();
    registry.register(Arc::new(CountingGatedTool {
        ran: Arc::clone(&ran),
    }));
    let agent = AgentService::new_for_test(provider, ServiceContext::clone(&ctx))
        .await
        .with_tool_registry(Arc::new(registry));
    assert!(
        !agent.auto_approves_tools(),
        "the test needs a gating policy"
    );
    let session = SessionService::new(ctx)
        .create_session(Some("remote approval".to_string()))
        .await
        .expect("session");
    (agent, session.id, ran)
}

/// The policy read of a crab whose config leaves every gated tool to a human.
fn asks() -> Option<(bool, bool)> {
    None
}

/// The next approval request on `sub`, skipping the turn's progress.
async fn next_request(sub: &mut Subscription) -> (Uuid, Uuid, String, u64) {
    loop {
        let event = tokio::time::timeout(PATIENCE, sub.next())
            .await
            .unwrap_or_else(|_| panic!("no approval request within {PATIENCE:?}"))
            .unwrap_or_else(|| panic!("the session channel closed"));
        if let Event::ApprovalRequested {
            session_id,
            request_id,
            tool_name,
            expires_in_ms,
            ..
        } = event
        {
            return (session_id, request_id, tool_name, expires_in_ms);
        }
    }
}

/// Every approval request `sub` sees within `wait`.
async fn requests_within(sub: &mut Subscription, wait: Duration) -> Vec<Event> {
    let deadline = tokio::time::Instant::now() + wait;
    let mut out = Vec::new();
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, sub.next()).await {
        if matches!(event, Event::ApprovalRequested { .. }) {
            out.push(event);
        }
    }
    out
}

/// Run one remote turn on `session`, answer its first approval request with
/// `decision`, and hand back the subscription that saw it.
async fn turn_answered(
    agent: &AgentService,
    session: Uuid,
    decision: Decision,
) -> (
    crate::brain::agent::Result<crate::brain::agent::AgentResponse>,
    Subscription,
) {
    let hub = Arc::new(Hub::default());
    let mut sub = hub.subscribe(session);
    let cancel = CancellationToken::new();
    let callback =
        remote_approval::approval_callback(Arc::clone(&hub), asks, PATIENCE, cancel.clone());
    let turn = remote_turn::run(
        agent,
        Arc::clone(&hub),
        session,
        "use the tool".to_string(),
        cancel,
        Some(callback),
    );
    let answer = async {
        let (session_id, request_id, tool_name, expires_in_ms) = next_request(&mut sub).await;
        assert_eq!(session_id, session);
        assert_eq!(tool_name, "approval_tool");
        assert!(expires_in_ms > 0, "the request names its wait");
        assert_eq!(
            remote_approval::answer(session_id, request_id, decision),
            Ok(()),
            "the waiting tool took the answer"
        );
        request_id
    };
    let (result, request_id) = tokio::join!(turn, answer);
    assert!(
        !hub.is_waiting(request_id),
        "an answered request is still held for replay"
    );
    let replayed = requests_within(&mut hub.subscribe(session), Duration::from_millis(50)).await;
    assert!(
        replayed.is_empty(),
        "an answered request was replayed: {replayed:?}"
    );
    (result, sub)
}

fn info(session_id: Uuid) -> ToolApprovalInfo {
    ToolApprovalInfo {
        session_id,
        tool_name: "approval_tool".into(),
        tool_description: "A tool that requires approval".into(),
        tool_input: serde_json::json!({}),
        capabilities: Vec::new(),
    }
}

#[tokio::test]
async fn approve_reaches_the_waiting_tool_and_runs_it() {
    let (agent, session, ran) =
        gated(Arc::new(MockProviderWithNamedTool::new("approval_tool"))).await;
    let (result, _sub) = turn_answered(&agent, session, Decision::Approve).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        ran.load(Ordering::SeqCst),
        1,
        "an approved tool did not run"
    );
}

#[tokio::test]
async fn deny_reaches_the_waiting_tool_and_it_does_not_run() {
    let (agent, session, ran) =
        gated(Arc::new(MockProviderWithNamedTool::new("approval_tool"))).await;
    let (result, _sub) = turn_answered(&agent, session, Decision::Deny).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(ran.load(Ordering::SeqCst), 0, "a denied tool ran");
}

#[tokio::test]
async fn allow_for_this_turn_runs_the_rest_of_the_turn_without_asking() {
    let provider = MockProviderWithTwoToolCalls::new("approval_tool", "approval_tool");
    let (agent, session, ran) = gated(Arc::new(provider)).await;
    let (result, mut sub) = turn_answered(&agent, session, Decision::AllowTurn).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(ran.load(Ordering::SeqCst), 2);
    let more = requests_within(&mut sub, Duration::from_millis(200)).await;
    assert!(more.is_empty(), "the turn asked again: {more:?}");
}

#[tokio::test]
async fn a_policy_that_grants_the_tool_asks_nobody() {
    let (agent, session, ran) =
        gated(Arc::new(MockProviderWithNamedTool::new("approval_tool"))).await;
    let hub = Arc::new(Hub::default());
    let mut sub = hub.subscribe(session);
    let cancel = CancellationToken::new();
    let callback = remote_approval::approval_callback(
        Arc::clone(&hub),
        || Some((true, true)),
        PATIENCE,
        cancel.clone(),
    );
    let result = remote_turn::run(
        &agent,
        Arc::clone(&hub),
        session,
        "use the tool".to_string(),
        cancel,
        Some(callback),
    )
    .await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(ran.load(Ordering::SeqCst), 1, "the policy granted it");
    let asked = requests_within(&mut sub, Duration::from_millis(200)).await;
    assert!(asked.is_empty(), "an auto policy still asked: {asked:?}");
}

#[tokio::test]
async fn an_unanswered_request_is_denied_and_forgotten_on_timeout() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let mut sub = hub.subscribe(session);
    let cancel = CancellationToken::new();
    let asking = remote_approval::ask(&hub, info(session), Duration::from_millis(100), &cancel);
    let watching = next_request(&mut sub);
    let (denied, (_, request_id, _, _)) = tokio::join!(asking, watching);
    let text = denied.expect_err("nobody answered").to_string();
    assert!(
        text.contains("Tool 'approval_tool' requires approval"),
        "{text}"
    );
    assert!(text.contains("no remote surface answered"), "{text}");
    assert!(!hub.is_waiting(request_id), "an expired request is held");
    assert_eq!(
        remote_approval::answer(session, request_id, Decision::Approve),
        Err(AnswerError::NotPending(request_id)),
        "a late answer reached a request that gave up"
    );
    assert!(
        requests_within(&mut hub.subscribe(session), Duration::from_millis(50))
            .await
            .is_empty(),
        "an expired request was replayed"
    );
}

#[tokio::test]
async fn a_request_nobody_watches_is_denied_at_once() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let cancel = CancellationToken::new();
    let denied = tokio::time::timeout(
        Duration::from_secs(5),
        remote_approval::ask(
            &hub,
            info(session),
            remote_approval::APPROVAL_TIMEOUT,
            &cancel,
        ),
    )
    .await
    .expect("a request nobody watches must not wait out the timeout");
    assert_eq!(denied.expect("a denial, not an error"), (false, false));
    assert!(
        requests_within(&mut hub.subscribe(session), Duration::from_millis(50))
            .await
            .is_empty(),
        "a request nobody was asked is held for replay"
    );
}

#[tokio::test]
async fn a_stop_while_waiting_denies_and_forgets_the_request() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let mut sub = hub.subscribe(session);
    let cancel = CancellationToken::new();
    let asking = remote_approval::ask(&hub, info(session), PATIENCE, &cancel);
    let stopping = async {
        let (_, request_id, _, _) = next_request(&mut sub).await;
        cancel.cancel();
        request_id
    };
    let (denied, request_id) = tokio::join!(asking, stopping);
    assert_eq!(denied.expect("a stop is a denial"), (false, false));
    assert!(!hub.is_waiting(request_id));
    assert_eq!(
        remote_approval::answer(session, request_id, Decision::Approve),
        Err(AnswerError::NotPending(request_id))
    );
}

#[tokio::test]
async fn an_answer_is_refused_for_another_session_an_unknown_id_and_a_second_time() {
    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let mut sub = hub.subscribe(session);
    let cancel = CancellationToken::new();
    let asking = remote_approval::ask(&hub, info(session), PATIENCE, &cancel);
    let answering = async {
        let (_, request_id, _, _) = next_request(&mut sub).await;
        let unknown = Uuid::new_v4();
        assert_eq!(
            remote_approval::answer(session, unknown, Decision::Approve),
            Err(AnswerError::NotPending(unknown))
        );
        assert_eq!(
            remote_approval::answer(Uuid::new_v4(), request_id, Decision::Approve),
            Err(AnswerError::NotPending(request_id)),
            "another session answered this one's request"
        );
        assert!(hub.is_waiting(request_id), "a refused answer settled it");
        assert_eq!(
            remote_approval::answer(session, request_id, Decision::Deny),
            Ok(())
        );
        assert_eq!(
            remote_approval::answer(session, request_id, Decision::Approve),
            Err(AnswerError::NotPending(request_id)),
            "a request took two answers"
        );
    };
    let (denied, ()) = tokio::join!(asking, answering);
    assert_eq!(
        denied.expect("answered"),
        (false, false),
        "the first answer won"
    );
}

/// The window's own turn, with a remote surface watching its session: no
/// request goes out and the tool is denied by the no-callback path it always
/// took. Watching a session is no say in its local turns.
#[tokio::test]
async fn a_local_turn_publishes_no_approval_request() {
    let (agent, session, ran) =
        gated(Arc::new(MockProviderWithNamedTool::new("approval_tool"))).await;
    let mut sub = hub().subscribe(session);
    let result = agent
        .send_message_with_tools_and_display(
            session,
            "use the tool".to_string(),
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
    assert_eq!(ran.load(Ordering::SeqCst), 0, "denied, as before");
    let asked = requests_within(&mut sub, Duration::from_millis(200)).await;
    assert!(
        asked.is_empty(),
        "a local turn asked a remote watcher: {asked:?}"
    );
}

#[test]
fn each_decision_maps_to_the_tool_loops_answer() {
    assert_eq!(Decision::Approve.as_answer(), (true, false));
    assert_eq!(Decision::AllowTurn.as_answer(), (true, true));
    assert_eq!(Decision::Deny.as_answer(), (false, false));
    for (decision, wire) in [
        (Decision::Approve, "approve"),
        (Decision::AllowTurn, "allow_turn"),
        (Decision::Deny, "deny"),
    ] {
        assert_eq!(
            serde_json::to_value(decision).expect("encode"),
            serde_json::json!(wire)
        );
    }
}

// ── the A2A method and its gate ────────────────────────────────────────────

fn answer_body(session: Uuid, request: Uuid, decision: &str) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "session/approval-answer",
        "params": {"sessionId": session, "requestId": request, "decision": decision},
    })
}

/// Who presents the answer: a paired token with `scopes`, or nobody, under
/// the keyless loopback posture.
#[derive(Clone, Copy)]
enum Caller<'a> {
    Paired(&'a [&'a str]),
    Keyless,
}

/// Put one request waiting on a fresh session, post `approve` for it through
/// the real router as `caller`, and hand back the JSON-RPC answer and what
/// the waiting tool got. A refused answer leaves the request waiting; the
/// test then stops it.
async fn answer_through_router(caller: Caller<'_>) -> (serde_json::Value, (bool, bool)) {
    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = crate::a2a::test_helpers::helpers::placeholder_service_context().await;
    let api_key = match caller {
        Caller::Paired(_) => Some("cfg-key"),
        Caller::Keyless => None,
    };
    let app = build_router(state_with(api_key, dir.path(), ctx).await, &[]);
    let token = match caller {
        Caller::Paired(scopes) => {
            let store = PairingStore::new(dir.path().join("pairing.json"));
            Some(paired_token(&app, &store, scopes, "10.0.9.1").await)
        }
        Caller::Keyless => None,
    };

    let hub = Arc::new(Hub::default());
    let session = Uuid::new_v4();
    let mut sub = hub.subscribe(session);
    let cancel = CancellationToken::new();
    let asking = remote_approval::ask(&hub, info(session), PATIENCE, &cancel);
    let answering = async {
        let (_, request_id, _, _) = next_request(&mut sub).await;
        let (status, answer) = post(
            &app,
            "/a2a/v1",
            answer_body(session, request_id, "approve"),
            token.as_deref(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        if answer["error"].is_object() {
            assert!(hub.is_waiting(request_id), "a refused answer settled it");
            cancel.cancel();
        }
        answer
    };
    let (got, answer) = tokio::join!(asking, answering);
    (answer, got.expect("a decision, not an error"))
}

fn assert_refused_for_scope(answer: &serde_json::Value, got: (bool, bool)) {
    assert_eq!(
        answer["error"]["code"].as_i64(),
        Some(error_codes::INSUFFICIENT_SCOPE),
        "{answer}"
    );
    let message = answer["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(SCOPE_MANAGE), "{message}");
    assert_eq!(got, (false, false), "a refused answer ran the tool");
}

#[tokio::test]
async fn an_answer_is_refused_to_the_default_read_send_token() {
    let (answer, got) = answer_through_router(Caller::Paired(&[SCOPE_READ, SCOPE_SEND])).await;
    assert_refused_for_scope(&answer, got);
}

#[tokio::test]
async fn an_answer_is_refused_under_the_keyless_loopback_posture() {
    let (answer, got) = answer_through_router(Caller::Keyless).await;
    assert_refused_for_scope(&answer, got);
}

#[tokio::test]
async fn an_answer_with_manage_reaches_the_waiting_tool() {
    let (answer, got) = answer_through_router(Caller::Paired(&[SCOPE_MANAGE])).await;
    assert!(answer["error"].is_null(), "{answer}");
    assert_eq!(answer["result"]["decision"], "approve", "{answer}");
    assert_eq!(got, (true, false));
}

async fn dispatch_answer(params: serde_json::Value) -> JsonRpcResponse {
    let ctx = crate::a2a::test_helpers::helpers::placeholder_service_context().await;
    let agent = crate::a2a::test_helpers::helpers::placeholder_agent_service().await;
    let req = JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        method: "session/approval-answer".to_string(),
        params,
        id: serde_json::json!(1),
    };
    dispatch(
        req,
        new_task_store(),
        new_cancel_store(),
        agent,
        ctx,
        false,
        Selection::All,
    )
    .await
}

#[tokio::test]
async fn an_answer_for_an_unknown_request_is_refused_by_name() {
    let request = Uuid::new_v4();
    let resp = dispatch_answer(serde_json::json!({
        "sessionId": Uuid::new_v4(),
        "requestId": request,
        "decision": "deny",
    }))
    .await;
    let error = resp.error.expect("refused");
    assert_eq!(error.code, error_codes::APPROVAL_NOT_PENDING);
    assert!(
        error.message.contains(&request.to_string()),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn an_answer_with_no_known_decision_is_invalid_params() {
    let resp = dispatch_answer(serde_json::json!({
        "sessionId": Uuid::new_v4(),
        "requestId": Uuid::new_v4(),
        "decision": "maybe",
    }))
    .await;
    assert_eq!(
        resp.error.map(|e| e.code),
        Some(error_codes::INVALID_PARAMS)
    );
}
