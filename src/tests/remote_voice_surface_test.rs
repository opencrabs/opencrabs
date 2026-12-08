//! The voice surface of the instance rail (#3322).
//!
//! A window driving a paired crab has the microphone and the host has the
//! chains: `providers.stt` and `providers.tts` and the keys behind them never
//! leave the machine that owns them. Two methods close that gap, and the tests
//! here pin the rules that make them safe rather than the prose that explains
//! them:
//!
//! * a take is gated by the host's own switch BEFORE a byte is stored, and a
//!   spoken reply by its switch before a row is read;
//! * every refusal carries a sentence the peer's notice bar can show, because
//!   the local window treats silence as normal and a peer cannot;
//! * the marker the peer sends names the copy the HOST wrote, never a path in
//!   this machine's `voice/` folder, and the local copy is still kept for the
//!   preview under the composer;
//! * the speaker is asked once, after the turn ended, and the answer is played
//!   from a cache the player can open.
//!
//! The GUI has no boot harness in this crate, so the window's half is read as
//! source: ordering and structure are what can regress, and they are exactly
//! what a string pin can catch.

use crate::remote::instance_client::{self, Target};
use crate::remote::scopes::{SCOPE_MANAGE, scope_for_method};
use crate::ui_core::crab_source::CrabSource;

/// The slice of a file from `start` up to the next `end` marker.
fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let rest = from(source, start);
    let to = rest
        .find(end)
        .unwrap_or_else(|| panic!("{end} is missing after {start}"));
    &rest[..to]
}

/// Everything from `start` to the end of the file.
fn from<'a>(source: &'a str, start: &str) -> &'a str {
    let at = source
        .find(start)
        .unwrap_or_else(|| panic!("{start} is missing"));
    &source[at..]
}

fn at(source: &str, needle: &str) -> usize {
    source
        .find(needle)
        .unwrap_or_else(|| panic!("{needle} is missing"))
}

#[test]
fn both_voice_methods_are_routed_and_managed() {
    let dispatch = include_str!("../a2a/handler/dispatch.rs");
    assert!(
        dispatch.contains("\"voice/transcribe\" => voice::handle_voice_transcribe"),
        "the take must reach the host's chain"
    );
    assert!(
        dispatch.contains("\"voice/speak\" => voice::handle_voice_speak"),
        "the answer must be speakable on the host"
    );
    assert_eq!(scope_for_method("voice/transcribe"), Some(SCOPE_MANAGE));
    assert_eq!(scope_for_method("voice/speak"), Some(SCOPE_MANAGE));
}

/// The host's switch comes first: a crab that never enabled speech
/// recognition must not write a 20 MiB take into its attachment store to then
/// discover it has no chain to hear it.
#[test]
fn a_take_is_refused_before_a_byte_is_stored() {
    let handler = include_str!("../a2a/handler/voice.rs");
    let body = from(handler, "pub async fn handle_voice_transcribe(");
    assert!(
        at(body, "stt_enabled") < at(body, "store_upload("),
        "the switch must be read before the take is written"
    );
    assert!(
        at(body, "store_upload(") < at(body, "transcribe(bytes"),
        "the take is written once, then heard"
    );
}

/// Same rule on the speaking side: no row is read for a crab whose speech
/// output is off, because the person reading the answer gets text either way.
#[test]
fn a_spoken_reply_is_refused_before_the_row_is_read() {
    let handler = include_str!("../a2a/handler/voice.rs");
    let body = between(
        handler,
        "pub async fn handle_voice_speak(",
        "pub async fn handle_voice_transcribe(",
    );
    assert!(
        at(body, "tts_enabled") < at(body, "list_messages_for_session("),
        "the switch must be read before the ledger is touched"
    );
    assert!(
        at(body, "list_messages_for_session(") < at(body, "synthesize("),
        "the row is found, then spoken"
    );
}

/// A peer asked for this explicitly, so every refusal names itself.
#[test]
fn both_refusals_have_a_sentence_the_peer_can_show() {
    let handler = include_str!("../a2a/handler/voice.rs");
    assert!(handler.contains("\"speech recognition is off on this crab\""));
    assert!(handler.contains("\"speech output is off on this crab\""));
    assert!(handler.contains("\"this conversation has no answer to speak yet\""));
    assert!(handler.contains("\"Synthesis failed on this crab: "));
    assert!(handler.contains("\"Transcription failed on this crab: "));
}

/// One clip per row. A second marker under one answer would stack players and
/// the bytes are already served from the peer's cache after the first.
#[test]
fn a_row_keeps_one_clip() {
    let handler = include_str!("../a2a/handler/voice.rs");
    assert!(
        handler.contains("if !row.content.contains(\"<<AUD:\")"),
        "the marker is appended only to a row that has none"
    );
}

/// The marker in the SENT message names the host's copy (#3322): the clip in
/// this machine's `voice/` folder is what the preview plays, and the crab can
/// never open it.
#[test]
fn the_sent_marker_names_the_copy_the_host_wrote() {
    let editor = include_str!("../gui/editor.rs");
    assert!(
        editor.contains("let named = draft.wire.as_ref().unwrap_or(&draft.clip);"),
        "the marker prefers the host's path over the local preview copy"
    );
    assert!(
        editor.contains("payload.push_str(&format!(\"<<AUD:{}>>\", named.display()));"),
        "the rewrite must reach the wire format"
    );
    let voice = include_str!("../gui/voice_input.rs");
    assert!(
        voice.contains("wire: Some(host_path)"),
        "the host's path is carried beside the local copy"
    );
    assert!(
        editor.contains("wire: spoken.wire"),
        "the draft keeps it for the send"
    );
}

/// A take that the crab could not hear must leave nothing behind: the local
/// copy is written only after the words arrived, exactly like the local path.
#[test]
fn a_take_is_heard_before_it_is_kept() {
    let voice = include_str!("../gui/voice_input.rs");
    let body = between(
        voice,
        "fn transcribe_over_the_wire(",
        "\nfn transcribe_words(",
    );
    assert!(
        at(body, "crab.hear_take(") < at(body, "save_voice_note("),
        "the clip is saved after the host answered, not before"
    );
    assert!(
        body.contains("if text.is_empty()"),
        "a take nobody could hear becomes no message"
    );
}

/// The microphone follows the crab on screen, because the STT chain belongs
/// to the host.
#[test]
fn the_microphone_follows_the_crab_on_screen() {
    let instances = include_str!("../gui/dashboard_instances.rs");
    let swap = between(instances, "pub(crate) fn crab_switch(", "self.crab_epoch");
    assert!(
        swap.contains("editor.set_voice_crab(voice_crab)"),
        "the swap must point the field at the new crab"
    );
    let editor = include_str!("../gui/editor.rs");
    assert!(
        editor.contains("Some(crab) => voice_input::Transcription::start_remote("),
        "a paired crab hears the take"
    );
    assert!(
        editor.contains("None => voice_input::Transcription::start(recording, self.session),"),
        "no pair means this machine's own chain"
    );
}

/// The speaker is asked once, after the turn ended, and the flag is spent
/// immediately: a settle that arrives twice must not speak the answer twice.
#[test]
fn the_speaker_is_asked_once_the_turn_ended() {
    let instances = include_str!("../gui/dashboard_instances.rs");
    let ask = "if ended && transcript.spoken_wanted && !transcript.speaking {\n                            transcript.spoken_wanted = false;";
    assert!(
        instances.contains(ask),
        "the ask is spent as it is made, and only on a finished turn"
    );
    assert!(
        instances.contains("transcript.spoken_wanted = heard;"),
        "a take is what earns a spoken answer"
    );
    assert!(
        instances.contains("spoken_wanted: false,"),
        "a fresh transcript owes nothing"
    );
}

/// The client refuses an oversized take before it encodes a byte, so a big
/// file never turns into a bigger base64 string just to be refused.
#[test]
fn the_client_ceiling_is_checked_before_the_bytes_are_encoded() {
    let client = include_str!("../remote/instance_client.rs");
    let body = between(
        client,
        "pub async fn voice_transcribe(",
        "pub async fn voice_speak(",
    );
    assert!(
        at(body, "MAX_UPLOAD_BYTES") < at(body, "encode(bytes"),
        "one ceiling, checked on the way in"
    );
}

#[tokio::test]
async fn a_take_over_the_ceiling_never_reaches_the_socket() {
    let target = Target::new("http://127.0.0.1:1", Some("token"));
    let too_big = vec![0u8; crate::ui_core::attachments::MAX_UPLOAD_BYTES + 1];
    let error = instance_client::voice_transcribe(&target, "take.wav", &too_big)
        .await
        .expect_err("an oversized take is refused here, not on the far side");
    let said = format!("{error:#}");
    assert!(
        said.contains("the wire carries"),
        "the refusal names the ceiling: {said}"
    );
}

/// One answer to one take: the local window transcribes through
/// `voice_input`, which owns the microphone and the clip folder, and the rail
/// refuses rather than become a second path through the same engine.
#[tokio::test]
async fn the_local_window_does_not_route_its_voice_through_the_rail() {
    let crab = CrabSource::local(std::path::PathBuf::from("/nonexistent/oc.db"));
    let heard = crab
        .hear_take("take.wav", Vec::new())
        .await
        .expect_err("a local turn hears its own takes");
    assert!(format!("{heard:#}").contains("transcribes its own takes"));
    let spoken = crab
        .speak_answer(uuid::Uuid::nil())
        .await
        .expect_err("a local spoken reply runs in the window's own bridge");
    assert!(format!("{spoken:#}").contains("agent bridge"));
}
