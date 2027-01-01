//! A private chat has no forum topics, so an explicit `thread_id` there is
//! provably wrong — refuse it BEFORE the wire call.
//!
//! On 2027-01-01 a `send_document` went out with `chat_id: 8910648287` (the
//! owner's DM) and `thread_id: 19188` (a topic of the group -1005642213292):
//! the topic id was paired with the wrong chat. Telegram answered
//! `Bad Request: message thread not found`; the stale-topic ladder then
//! retried unthreaded and the file landed in the DM — the wrong destination
//! entirely, reported as a success.
//!
//! Telegram's id space makes this checkable locally: private chats are
//! positive, groups/supergroups/channels negative (see `poll_answer.rs` and
//! `resume.rs`, which both treat `chat_id > 0` as "private chat"). Refusing
//! here costs nothing and turns a silent wrong-chat landing into an error
//! the caller can act on.

use crate::brain::tools::telegram_send::resolve_new_target;
use crate::channels::telegram::TelegramState;
use serde_json::{Value, json};
use teloxide::types::{MessageId, ThreadId};
use uuid::Uuid;

const OWNER_DM: i64 = 8_910_648_287;
const GROUP: i64 = -1_005_642_213_292;
const TOPIC: i64 = 19_188;

fn empty_state() -> TelegramState {
    TelegramState::new()
}

fn error_text(r: crate::brain::tools::r#trait::ToolResult) -> String {
    assert!(!r.success, "expected an error ToolResult");
    r.error.unwrap_or_default()
}

#[tokio::test]
async fn explicit_thread_on_a_private_chat_is_refused() {
    let input = json!({ "chat_id": OWNER_DM, "thread_id": TOPIC });
    let err = resolve_new_target(&input, Uuid::nil(), &empty_state())
        .await
        .expect_err("a topic id cannot exist in a private chat");
    let text = error_text(err);
    assert!(
        text.contains("private chat"),
        "error must say the chat is private: {text}"
    );
    assert!(
        text.contains(&OWNER_DM.to_string()) && text.contains(&TOPIC.to_string()),
        "error must name both sides of the mismatch: {text}"
    );
}

#[tokio::test]
async fn the_same_thread_on_a_group_chat_still_resolves() {
    // The guard must not touch the legitimate shape: topic id + the group's
    // own (negative) chat id.
    let input = json!({ "chat_id": GROUP, "thread_id": TOPIC });
    let target = resolve_new_target(&input, Uuid::nil(), &empty_state())
        .await
        .expect("group + topic must resolve");
    assert_eq!(target.chat_id, GROUP);
    assert_eq!(target.thread_id, Some(ThreadId(MessageId(TOPIC as i32))));
}

#[tokio::test]
async fn general_topic_on_a_private_chat_is_not_refused() {
    // #1319: thread 1 is the General scoping KEY, and General is addressed by
    // the ABSENCE of a thread — so it never reaches the wire. Nothing to
    // refuse, and refusing would break a caller that spells General out.
    let input = json!({ "chat_id": OWNER_DM, "thread_id": 1 });
    let target = resolve_new_target(&input, Uuid::nil(), &empty_state())
        .await
        .expect("General on a DM resolves to no thread");
    assert_eq!(target.thread_id, None);
}

#[tokio::test]
async fn a_private_chat_without_a_thread_is_untouched() {
    let input = json!({ "chat_id": OWNER_DM });
    let target = resolve_new_target(&input, Uuid::nil(), &empty_state())
        .await
        .expect("plain DM send must resolve");
    assert_eq!(target.chat_id, OWNER_DM);
    assert_eq!(target.thread_id, None);
}

#[tokio::test]
async fn a_derived_topic_on_a_private_chat_is_dropped_not_refused() {
    // A DM session binding that somehow carries a topic (#116 poisoning) must
    // not put that topic on the wire. It is NOT an error: the caller never
    // asked for a thread, and a DM addressed with no thread is the correct
    // destination. Refusing here would break a send that used to work.
    let state = empty_state();
    let session_id = Uuid::from_u128(0xABCD);
    state
        .register_session_chat(session_id, OWNER_DM, Some(TOPIC as i32))
        .await;

    let input = json!({ "chat_id": OWNER_DM });
    let target = resolve_new_target(&input, session_id, &state)
        .await
        .expect("a DM send with no explicit thread must still resolve");
    assert_eq!(target.chat_id, OWNER_DM);
    assert_eq!(target.thread_id, None, "the DM topic must be dropped");
}

#[tokio::test]
async fn explicit_null_thread_on_a_private_chat_is_not_refused() {
    // `thread_id: null` is the explicit "General / no thread" spelling.
    let input: Value = json!({ "chat_id": OWNER_DM, "thread_id": null });
    let target = resolve_new_target(&input, Uuid::nil(), &empty_state())
        .await
        .expect("explicit null is a valid no-thread request");
    assert_eq!(target.thread_id, None);
}
