//! A turn a remote app sends over A2A, as the surfaces in the same process
//! see it (#3456).
//!
//! The hub fanned a remote turn out to `/gui/events` subscribers only, so the
//! desktop window and the terminal showing the same session drew nothing of
//! it until the session was reloaded. The hub now echoes every event, plus the
//! turn's question, to in-process listeners. The echo is not a watcher: it
//! must not change what `publish` reports or turn an unanswerable approval
//! into a wait.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::a2a::handler::gui_stream::{Echo, Hub};
use crate::brain::agent::ProgressEvent;
use crate::brain::agent::service::AgentService;
use crate::db::Database;
use crate::db::models::Session;
use crate::remote::events::Event;
use crate::services::{ServiceContext, remote_turn};
use crate::tests::agent_service_mocks::{MockProvider, create_test_service_with_provider};
use crate::tui::app::App;
use crate::tui::app::events::TuiEvent;
use crate::ui_core::remote_turn::adopts;

/// Everything already echoed, without waiting.
fn drain(echo: &mut broadcast::Receiver<Echo>) -> Vec<Echo> {
    let mut out = Vec::new();
    while let Ok(item) = echo.try_recv() {
        out.push(item);
    }
    out
}

#[tokio::test]
async fn a_remote_turn_echoes_its_question_its_steps_and_its_end() {
    let (agent, session) = create_test_service_with_provider(Arc::new(MockProvider)).await;
    let hub = Arc::new(Hub::default());
    let mut echo = hub.echo();

    let result = remote_turn::run(
        &agent,
        Arc::clone(&hub),
        session,
        "hello from the tv".to_string(),
        CancellationToken::new(),
        None,
    )
    .await;
    assert!(result.is_ok(), "{result:?}");

    let echoed = drain(&mut echo);
    assert_eq!(
        echoed.first(),
        Some(&Echo::Started {
            session_id: session,
            text: "hello from the tv".to_string(),
            origin: remote_turn::CHANNEL.to_string(),
        }),
        "the question comes first, before the agent runs: {echoed:?}"
    );
    assert!(
        echoed.iter().any(|e| matches!(
            e,
            Echo::Event(Event::Turn {
                progress: ProgressEvent::Thinking,
                ..
            })
        )),
        "the turn's steps never reached the echo: {echoed:?}"
    );
    assert_eq!(
        echoed.last(),
        Some(&Echo::Event(Event::TurnDone {
            session_id: session
        }))
    );
    assert!(echoed.iter().all(|e| e.session_id() == session));
}

#[tokio::test]
async fn the_echo_never_shows_a_secret_the_user_row_would_not() {
    let (agent, session) = create_test_service_with_provider(Arc::new(MockProvider)).await;
    let hub = Arc::new(Hub::default());
    let mut echo = hub.echo();
    let text = "use Bearer sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 please";

    let _ = remote_turn::run(
        &agent,
        Arc::clone(&hub),
        session,
        text.to_string(),
        CancellationToken::new(),
        None,
    )
    .await;

    let Some(Echo::Started { text: shown, .. }) = drain(&mut echo).into_iter().next() else {
        panic!("no question was echoed");
    };
    assert_eq!(shown, crate::utils::sanitize::redact_secrets(text));
    assert!(!shown.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
}

#[tokio::test]
async fn a_local_echo_is_not_a_watcher() {
    let hub = Hub::default();
    let session = Uuid::new_v4();
    let mut echo = hub.echo();

    assert!(!hub.is_watched(session));
    let done = Event::TurnDone {
        session_id: session,
    };
    assert_eq!(hub.publish(&done), 0, "the echo counted as a subscriber");

    // A question nobody remote can answer is still refused at once: the
    // approval path reads this count, and an echo listener must not turn it
    // into a wait the window cannot end.
    let asked = Event::ApprovalRequested {
        session_id: session,
        request_id: Uuid::new_v4(),
        tool_name: "bash".to_string(),
        tool_description: "run".to_string(),
        tool_input: serde_json::json!({}),
        capabilities: Vec::new(),
        expires_in_ms: 0,
    };
    assert_eq!(hub.publish_waiting(&asked, Duration::from_secs(5)), 0);
    assert!(!hub.is_watched(session));

    let echoed = drain(&mut echo);
    assert_eq!(echoed.len(), 2, "{echoed:?}");
    assert_eq!(echoed[0], Echo::Event(done));
}

#[test]
fn only_an_idle_card_takes_a_remote_turn() {
    assert!(adopts(false, false, false));
    assert!(
        !adopts(true, false, false),
        "the window's own turn is running"
    );
    assert!(
        !adopts(false, true, false),
        "a split leaf's turn is running"
    );
    assert!(!adopts(false, false, true), "a parked turn is running");
}

async fn app_on(session: Uuid) -> App {
    let db = Database::connect_in_memory().await.unwrap();
    db.run_migrations().await.unwrap();
    let context = ServiceContext::new(db.pool().clone());
    let provider: Arc<dyn crate::brain::provider::Provider> = Arc::new(MockProvider);
    let service = Arc::new(AgentService::new_for_test(provider, context.clone()).await);
    #[cfg(feature = "whatsapp")]
    let mut app = App::new(
        service,
        context,
        Arc::new(crate::channels::whatsapp::WhatsAppState::new()),
    );
    #[cfg(not(feature = "whatsapp"))]
    let mut app = App::new(service, context);
    let mut open = Session::new(Some("remote".to_string()), None, None);
    open.id = session;
    app.current_session = Some(open);
    app
}

fn remote_question(session_id: Uuid, text: &str) -> TuiEvent {
    TuiEvent::RemoteUserMessage {
        session_id,
        text: text.to_string(),
    }
}

#[tokio::test]
async fn the_terminal_draws_a_remote_question_in_the_open_session() {
    let session = Uuid::new_v4();
    let mut app = app_on(session).await;

    app.handle_event(remote_question(session, "what is on the tv"))
        .await
        .unwrap();

    let last = app.messages.last().expect("the question was not drawn");
    assert_eq!(last.role, "user");
    assert_eq!(last.content, "what is on the tv");
}

#[tokio::test]
async fn the_terminal_leaves_other_sessions_and_hidden_prompts_alone() {
    let session = Uuid::new_v4();
    let mut app = app_on(session).await;
    let before = app.messages.len();

    app.handle_event(remote_question(Uuid::new_v4(), "not this session"))
        .await
        .unwrap();
    app.handle_event(remote_question(session, "[SYSTEM: a seeded prompt]"))
        .await
        .unwrap();

    assert_eq!(app.messages.len(), before);
}

#[test]
fn only_a_remote_row_is_labelled() {
    use crate::ui_core::remote_turn::stamp_with_origin;
    assert_eq!(
        stamp_with_origin("12-16 10:22:03".to_string(), Some("a2a")),
        "12-16 10:22:03 \u{b7} via Crab Remote"
    );
    assert_eq!(
        stamp_with_origin("12-16 10:22:03".to_string(), None),
        "12-16 10:22:03"
    );
    assert_eq!(
        stamp_with_origin("12-16 10:22:03".to_string(), Some("telegram")),
        "12-16 10:22:03"
    );
    assert_eq!(remote_turn::row_origin("a2a").as_deref(), Some("a2a"));
    assert_eq!(remote_turn::row_origin("tui"), None);
}

#[tokio::test]
async fn a_remote_turn_stores_its_origin_on_the_user_row_and_a_local_one_does_not() {
    let (agent, session) = create_test_service_with_provider(Arc::new(MockProvider)).await;
    let hub = Arc::new(Hub::default());

    remote_turn::run(
        &agent,
        Arc::clone(&hub),
        session,
        "sent from the tv".to_string(),
        CancellationToken::new(),
        None,
    )
    .await
    .unwrap();
    agent
        .send_message_with_tools_and_callback(
            session,
            "typed here".to_string(),
            None,
            None,
            None,
            None,
            "tui",
            None,
            None,
        )
        .await
        .unwrap();

    let rows = crate::services::MessageService::new(agent.context().clone())
        .list_messages_for_session(session)
        .await
        .unwrap();
    let user = |text: &str| {
        rows.iter()
            .find(|m| m.role == "user" && m.content == text)
            .unwrap_or_else(|| panic!("no user row {text:?} in {rows:?}"))
            .origin
            .clone()
    };
    assert_eq!(user("sent from the tv").as_deref(), Some("a2a"));
    assert_eq!(user("typed here"), None);
    assert!(
        rows.iter()
            .filter(|m| m.role == "assistant")
            .all(|m| m.origin.is_none()),
        "an answer is never stamped with an origin"
    );
}
