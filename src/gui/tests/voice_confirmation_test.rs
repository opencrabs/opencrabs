//! The desktop voice receipt outlives the live welcome turn (#3359).
//! It lives in the window crate because it exercises window state directly.

use crate::dashboard_state::SetupConfirmation;
use crate::transcript::LiveTurn;
use uuid::Uuid;

#[test]
fn pending_receipt_survives_the_live_turn_clear() {
    let session = Uuid::new_v4();
    let line = "Voice active: STT: Whisper (local-base) | TTS: Piper TTS (voice ryan)";
    let mut confirmation = SetupConfirmation::pending(line.to_string(), Some(session));
    confirmation.writing = true;
    let mut live = LiveTurn::default();
    live.notices.push("Setup complete!".to_string());

    live.clear();

    assert!(live.notices.is_empty(), "the old transient copy is gone");
    assert_eq!(
        confirmation.lines(),
        vec![line, "Saving the voice confirmation to chat..."],
        "the durable confirmation is independent of that clear"
    );
}

#[test]
fn ledger_failure_keeps_the_selection_and_adds_an_action() {
    let line = "Voice active: STT: Voicebox | TTS: Voicebox TTS (engine qwen, profile p1)";
    let mut confirmation = SetupConfirmation::pending(line.to_string(), None);
    let id = confirmation.id;
    confirmation.writing = true;

    assert!(confirmation.fail(id, "disk full".to_string()));
    assert!(
        !confirmation.writing,
        "a finished failure is not still writing"
    );
    assert_eq!(
        confirmation.lines(),
        vec![
            line,
            "Voice confirmation was not stored in chat: disk full. Reopen /voice to check the active settings."
        ]
    );
}

#[test]
fn stale_failure_cannot_overwrite_a_new_setup() {
    let mut confirmation = SetupConfirmation::pending("new receipt".to_string(), None);
    confirmation.writing = true;
    let stale = Uuid::new_v4();

    assert!(!confirmation.fail(stale, "old worker failed".to_string()));
    assert!(confirmation.writing);
    assert_eq!(
        confirmation.lines(),
        vec!["new receipt", "Saving the voice confirmation to chat..."]
    );
}

#[test]
fn unreadable_settings_never_guess_an_active_engine() {
    let confirmation = SetupConfirmation::failed(
        "Voice settings were saved, but active STT/TTS could not be confirmed. Reopen /voice to check them.".to_string(),
        "config read failed".to_string(),
    );
    let lines = confirmation.lines();
    assert_eq!(
        lines[0],
        "Voice settings were saved, but active STT/TTS could not be confirmed. Reopen /voice to check them."
    );
    assert!(lines[1].contains("config read failed"));
    assert!(!lines.iter().any(|line| line.contains("Voice active:")));
}
