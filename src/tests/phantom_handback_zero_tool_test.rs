//! Tests for the hand-back exemption in the phantom detectors
//! (`hands_back_to_user`) and the stash/kill agreement on CLI providers.
//!
//! Regression context (2026-12-17 04:57:41, guest session 7acf8d59): a
//! plain conversational reply asking the user to send a file was buried as
//! phantom ("Blocked narration (phantom tool calls, never delivered)")
//! because the intent list matched "I'll check" inside it. A reply that
//! hands the turn back to the user is conversation, not a dropped promise.
//! The same report showed the zero-tool stash gate burying an honest
//! "what did we do in this chat?" answer on phrase match alone.

use crate::brain::agent::service::phantom::{
    has_forward_intent_post_success, has_phantom_tool_intent_no_tools,
};

/// Verified verbatim from the 2026-12-17 04:57:41 guest turn (log:
/// text_chars=78, text_len=82, stashed with branches=["intent_no_tools"]).
const GUEST_HAND_BACK: &str =
    "I don\u{2019}t see a link or file attached. Send it here and I\u{2019}ll check it read-only.";

#[test]
fn verified_guest_hand_back_is_not_phantom() {
    assert!(!has_phantom_tool_intent_no_tools(GUEST_HAND_BACK));
}

#[test]
fn verified_guest_hand_back_passes_post_success_gate() {
    assert!(!has_forward_intent_post_success(GUEST_HAND_BACK));
}

#[test]
fn question_ending_is_not_phantom() {
    let text = "I\u{2019}ll look into the config next. Could you share the exact error?";
    assert!(!has_phantom_tool_intent_no_tools(text));
    assert!(!has_forward_intent_post_success(text));
}

#[test]
fn imperative_request_for_input_is_not_phantom() {
    let text = "I\u{2019}ll verify the diff once it lands. Please send the full failing log.";
    assert!(!has_phantom_tool_intent_no_tools(text));
    assert!(!has_forward_intent_post_success(text));
}

#[test]
fn work_announcement_still_counts_as_phantom() {
    let text = "Running the checks now. Send me the file if you want it verified too.";
    assert!(has_phantom_tool_intent_no_tools(text));
    assert!(has_forward_intent_post_success(text));
}

#[test]
fn genuine_dropped_promise_still_counts() {
    let text = "Let me check the logs and find the bug in the retry path.";
    assert!(has_phantom_tool_intent_no_tools(text));
}

#[test]
fn unbacked_claims_with_closing_still_count() {
    // Adolfo's 2026-12-17 voice note: the "what did we do in this chat?"
    // block may have been a TRUE positive, the model claiming session
    // context work ("pushed", "closed", "filed") it never executed. A
    // past-tense claim wrapped in an innocuous closer ("So far, that's
    // all...") must stay blocked; exempt shapes are question endings,
    // imperative input requests, and conversation-grounded recaps.
    let text = "We pushed the fixes and closed the PRs. So far, that\u{2019}s all...";
    assert!(has_phantom_tool_intent_no_tools(text));
}

#[test]
fn conversation_recap_en_is_not_phantom() {
    // Reporter chat, 2026-12-17: the recap answer shape the 29-minute stall
    // buried. The claims cite chat history the model already holds, so the
    // closer phrase must not stash it.
    let text = "In this chat you asked me to say ok, I answered, and nothing else happened. So far, that\u{2019}s all...";
    assert!(!has_phantom_tool_intent_no_tools(text));
}

#[test]
fn conversation_recap_ru_is_not_phantom() {
    // The reporter's chat ran in Russian; this is the recap shape that only
    // landed on the third attempt (screenshot turn 3, cut mid-word).
    let text = "В этом чате ты попросил сказать «ок», я ответил. По сути, больше ничего.";
    assert!(!has_phantom_tool_intent_no_tools(text));
}

#[test]
fn recap_with_tool_action_claim_still_counts() {
    let text = "In this chat you asked for the deploy. I deployed and pushed the branch. So far, that\u{2019}s all...";
    assert!(has_phantom_tool_intent_no_tools(text));
}

#[test]
fn lazy_chat_check_without_recap_still_counts() {
    // Naming the chat is not recapping it: no past-tense conversational
    // claim, so the intent phrase still blocks and the enforcement retry can
    // produce a real answer.
    let text = "Let me check this chat\u{2019}s history. So far, that\u{2019}s all...";
    assert!(has_phantom_tool_intent_no_tools(text));
}

#[test]
fn past_tense_input_request_is_not_exempted() {
    // "Attached" must not match the "attach " opener: a reply whose final
    // sentence merely starts with a derived form of an opener stays phantom
    // when the lead carries a real intent phrase. The trailing spaces in
    // HAND_BACK_OPENERS are what keep this from being exempted.
    let text = "I\u{2019}ll push the fix now. Attached below is the proof.";
    assert!(has_phantom_tool_intent_no_tools(text));
}
