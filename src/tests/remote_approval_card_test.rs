//! The window's half of a remote tool approval (#3251, answering #3249).
//!
//! A remote turn that reaches a gated tool publishes `ApprovalRequested` and
//! waits for `session/approval-answer`. These pin what the window holds of
//! it, without a window: the countdown comes from the crab, a replay does not
//! stack, a double click sends one answer, the card prints the tool's input
//! with nothing hidden in it, and a token without `a2a:manage` gets the
//! crab's refusal on the card. The last one is answered by the real router.

use std::time::{Duration, Instant};

use serde_json::json;
use uuid::Uuid;

use crate::a2a::handler;
use crate::a2a::pairing_http::new_pair_hits;
use crate::a2a::server::{A2aState, build_router};
use crate::a2a::test_helpers::helpers;
use crate::db::Database;
use crate::remote::events::Event;
use crate::remote::instance_client::{CallError, Failure, failure_of};
use crate::remote::pairing::PairingStore;
use crate::services::ServiceContext;
use crate::services::remote_approval::{APPROVAL_TIMEOUT, Decision};
use crate::ui_core::crab_source::CrabSource;
use crate::ui_core::remote_approval::{
    AnswerOutcome, Approvals, REFUSED_WITHOUT_MANAGE, Settled, describe, from_event, outcome_of,
    visible,
};

fn asked(session: Uuid, request: Uuid, expires_in_ms: u64) -> Event {
    Event::ApprovalRequested {
        session_id: session,
        request_id: request,
        tool_name: "bash".to_string(),
        tool_description: "Run a shell command".to_string(),
        tool_input: json!({ "command": "ls -la" }),
        capabilities: vec!["exec".to_string()],
        expires_in_ms,
    }
}

#[test]
fn the_countdown_is_the_crabs_wait_never_more_than_its_ceiling() {
    let (session, request) = (Uuid::new_v4(), Uuid::new_v4());
    let now = Instant::now();
    let (on, card) = from_event(&asked(session, request, 42_000), now).expect("an approval");
    assert_eq!(on, session);
    assert_eq!(card.request_id, request);
    assert_eq!(card.deadline, now + Duration::from_millis(42_000));
    assert_eq!(card.seconds_left(now), 42);
    assert_eq!(card.seconds_left(now + Duration::from_secs(50)), 0);

    // A crab that claims more than its own ceiling waits the ceiling.
    let (_, long) = from_event(&asked(session, request, u64::MAX), now).expect("an approval");
    assert_eq!(long.deadline, now + APPROVAL_TIMEOUT);

    // Every other event is not an approval.
    assert!(
        from_event(
            &Event::TurnDone {
                session_id: session
            },
            now
        )
        .is_none()
    );
}

#[test]
fn invisible_and_reordering_characters_are_printed_as_escapes() {
    // U+2028/U+2029 break a line where the eye sees none; U+202E turns the
    // rest of the line around; U+200B draws nothing. None may reach the card
    // as itself.
    for (hidden, escape) in [
        ('\u{2028}', "\\u{2028}"),
        ('\u{2029}', "\\u{2029}"),
        ('\u{202e}', "\\u{202e}"),
        ('\u{200b}', "\\u{200b}"),
        ('\u{feff}', "\\u{feff}"),
        ('\u{e0041}', "\\u{e0041}"),
        ('\t', "\\u{0009}"),
        ('\u{1b}', "\\u{001b}"),
    ] {
        let shown = visible(&format!("rm{hidden}-rf"));
        assert_eq!(shown, format!("rm{escape}-rf"), "{:?}", hidden);
        assert!(!shown.contains(hidden));
    }
    // What draws, draws: letters, accents, emoji and the newline.
    assert_eq!(visible("ação 🦀\nok"), "ação 🦀\nok");
}

#[test]
fn the_card_prints_the_whole_input_with_nothing_hidden() {
    let long = "x".repeat(20_000);
    let input = json!({ "command": format!("echo {long}"), "note": "a\u{2028}b" });
    let shown = describe(&input);
    assert!(
        shown.contains(&long),
        "never cut: what is approved is what was read"
    );
    assert!(shown.contains("\\u{2028}"));
    assert!(!shown.contains('\u{2028}'));
    assert!(shown.contains("\"note\""), "every field is on the card");
    assert_eq!(describe(&serde_json::Value::Null), "");

    // The name, the description and the capabilities are the crab's text
    // too, and are escaped the same way.
    let session = Uuid::new_v4();
    let event = Event::ApprovalRequested {
        session_id: session,
        request_id: Uuid::new_v4(),
        tool_name: "ba\u{200b}sh".to_string(),
        tool_description: "safe\u{202e}".to_string(),
        tool_input: json!({}),
        capabilities: vec!["fs\u{2029}".to_string()],
        expires_in_ms: 1_000,
    };
    let (_, card) = from_event(&event, Instant::now()).expect("an approval");
    for text in [
        &card.tool_name,
        &card.tool_description,
        &card.capabilities[0],
    ] {
        assert!(
            text.chars()
                .all(|c| !crate::ui_core::remote_approval::hides(c) || c == '\n')
        );
    }
}

#[test]
fn a_replay_does_not_stack_and_an_expired_card_is_gone() {
    let (session, request) = (Uuid::new_v4(), Uuid::new_v4());
    let now = Instant::now();
    let mut cards = Approvals::default();
    let (_, first) = from_event(&asked(session, request, 10_000), now).expect("an approval");
    assert!(cards.ask(session, first.clone()));
    assert!(
        !cards.ask(session, first),
        "the replay on reconnect is the same card"
    );

    let (_, second) = from_event(&asked(session, Uuid::new_v4(), 60_000), now).expect("one more");
    assert!(cards.ask(session, second));
    let (shown, more) = cards.shown(session, now).expect("a card waits");
    assert_eq!(shown.request_id, request, "the oldest is asked first");
    assert_eq!(more, 1);

    // Past the first card's deadline the crab denied it; the next one shows.
    let later = now + Duration::from_secs(11);
    let (shown, more) = cards.shown(session, later).expect("the second still waits");
    assert_ne!(shown.request_id, request);
    assert_eq!(more, 0);
    assert!(
        cards
            .shown(session, now + Duration::from_secs(61))
            .is_none()
    );
    assert!(cards.is_empty());
}

#[test]
fn one_click_sends_one_answer_and_the_reply_settles_the_card() {
    let (session, request) = (Uuid::new_v4(), Uuid::new_v4());
    let now = Instant::now();
    let mut cards = Approvals::default();
    let (_, card) = from_event(&asked(session, request, 60_000), now).expect("an approval");
    cards.ask(session, card);

    assert!(cards.answering(session, request));
    assert!(
        !cards.answering(session, request),
        "a double click sends one answer"
    );
    assert!(!cards.answering(session, Uuid::new_v4()), "no such card");

    // Refused: the card stays, with the crab's words and its buttons back.
    let refused = cards.settle(
        session,
        request,
        AnswerOutcome::Refused(REFUSED_WITHOUT_MANAGE.to_string()),
    );
    assert_eq!(refused, Settled::Refused);
    let (shown, _) = cards.shown(session, now).expect("still waiting");
    assert!(!shown.sending);
    assert_eq!(shown.refusal.as_deref(), Some(REFUSED_WITHOUT_MANAGE));

    // Answered again and taken: the card goes.
    assert!(cards.answering(session, request));
    assert_eq!(
        cards.settle(session, request, AnswerOutcome::Taken),
        Settled::Quiet
    );
    assert!(cards.shown(session, now).is_none());

    // No longer pending: the card goes and the window says why.
    let other = Uuid::new_v4();
    let (_, card) = from_event(&asked(session, other, 60_000), now).expect("an approval");
    cards.ask(session, card);
    assert!(matches!(
        cards.settle(session, other, AnswerOutcome::NotPending),
        Settled::Stale(_)
    ));
    assert!(cards.is_empty());
}

#[test]
fn a_settled_turn_or_a_crab_swap_takes_the_cards() {
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let now = Instant::now();
    let mut cards = Approvals::default();
    for session in [a, b] {
        let (_, card) = from_event(&asked(session, Uuid::new_v4(), 60_000), now).expect("card");
        cards.ask(session, card);
    }
    assert!(cards.turn_ended(a));
    assert!(!cards.turn_ended(a));
    assert!(
        cards.shown(b, now).is_some(),
        "another session's card stays"
    );
    cards.clear();
    assert!(cards.is_empty());
}

#[test]
fn a_reply_reads_as_taken_stale_or_the_crabs_refusal() {
    let error = |failure: Failure, message: &str| -> anyhow::Result<()> {
        Err(anyhow::Error::new(CallError {
            failure,
            message: message.to_string(),
        }))
    };
    assert_eq!(outcome_of(&Ok(())), AnswerOutcome::Taken);
    assert_eq!(
        outcome_of(&error(Failure::NotPending, "gone")),
        AnswerOutcome::NotPending
    );
    assert_eq!(
        outcome_of(&error(
            Failure::Unauthorized,
            "credential refused (HTTP 403)"
        )),
        AnswerOutcome::Refused(REFUSED_WITHOUT_MANAGE.to_string())
    );
    assert!(REFUSED_WITHOUT_MANAGE.contains("a2a:manage"));
    // Any other refusal is the crab's own words, escaped like its text.
    let AnswerOutcome::Refused(text) = outcome_of(&error(Failure::Other, "no\u{202e}pe")) else {
        panic!("an error is a refusal");
    };
    assert!(text.contains("no\\u{202e}pe"), "{text}");
}

/// The real router behind a paired token, the way a window reaches a crab.
async fn served(scopes: &[&str]) -> (tempfile::TempDir, CrabSource, CrabSource) {
    const KEY: &str = "remote-approval-card-key";
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::connect(&dir.path().join("crab.db"))
        .await
        .expect("connect");
    db.run_migrations().await.expect("migrate");
    let pairing_path = dir.path().join("pairing.json");
    let state = A2aState {
        task_store: handler::new_task_store(),
        cancel_store: handler::new_cancel_store(),
        host: "127.0.0.1".to_string(),
        port: 18790,
        agent_service: helpers::placeholder_agent_service().await,
        service_context: ServiceContext::new(db.pool().clone()),
        api_key: Some(KEY.to_string()),
        pairing: PairingStore::new(&pairing_path),
        pair_hits: new_pair_hits(),
        remote_state_dir: dir.path().to_path_buf(),
    };
    let app = build_router(state, &[]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move { axum::serve(listener, app).await });

    let store = PairingStore::new(&pairing_path);
    let scopes: Vec<String> = scopes.iter().map(|s| (*s).to_string()).collect();
    let code = store.mint_code(&scopes).expect("mint");
    let (token, _) = store
        .verify_code(&code, "approval-card-test")
        .expect("redeem");
    let url = format!("http://{addr}");
    let paired = CrabSource::remote("paired".to_string(), url.clone(), Some(token));
    let owner = CrabSource::remote("owner".to_string(), url, Some(KEY.to_string()));
    (dir, paired, owner)
}

#[tokio::test]
async fn a_token_without_manage_gets_the_crabs_refusal_on_the_card() {
    let (_dir, paired, owner) = served(&["a2a:read", "a2a:send"]).await;
    let (session, request) = (Uuid::new_v4(), Uuid::new_v4());

    let reply = paired
        .require_remote()
        .expect("remote")
        .answer_approval(session, request, Decision::Approve)
        .await;
    assert_eq!(
        failure_of(reply.as_ref().expect_err("refused")),
        Some(Failure::Unauthorized)
    );
    assert_eq!(
        outcome_of(&reply),
        AnswerOutcome::Refused(REFUSED_WITHOUT_MANAGE.to_string())
    );

    // With `manage` the call reaches the handler, and a request nobody is
    // waiting on answers "not pending" rather than a transport error.
    let reply = owner
        .require_remote()
        .expect("remote")
        .answer_approval(session, request, Decision::Deny)
        .await;
    assert_eq!(outcome_of(&reply), AnswerOutcome::NotPending);
}
