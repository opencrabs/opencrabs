//! The voice and channel steps, walked the way the window walks them (#3262).
//!
//! The window's voice step used to paint every engine, every Whisper size and
//! all 54 voices in one column, and a pick saved the moment it was clicked.
//! These cases pin the flow the terminal has: Enter walks transcription, then
//! speech, then the voices; a pick waits for a dialog that names it; and the
//! channel step shows the fields of one channel at a time, with the channel
//! named above them.

use crate::onboard::{ChoiceRow, Onboard, VoicePick};
use opencrabs::config::profile::with_home_override;
use opencrabs::tui::onboarding::{OnboardingStep, SttProvider, TtsProvider};

/// A throwaway home: the wizard reads the live config on construction, and a
/// test must never see or touch it.
fn home() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp home")
}

/// The wizard parked on the voice step with the Kokoro engine picked, so the
/// step has a voice list to walk.
fn voice_setup() -> Onboard {
    let mut onboard = Onboard::open_at(OnboardingStep::VoiceSetup);
    onboard.wizard.stt_provider = SttProvider::Local;
    onboard.wizard.tts_provider = TtsProvider::Kokoro;
    onboard
}

/// The rows of the voice step, in paint order.
fn rows(onboard: &Onboard) -> Vec<ChoiceRow> {
    onboard.choice_rows()
}

/// Enter on the voice step walks the sections. It never confirms the step and
/// never drops the user into the chat: that was the bug, a press of Enter on
/// a voice row saved the voice and left the wizard (#3262).
#[test]
fn enter_walks_the_voice_sections() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        // The caret starts on the first transcription engine.
        assert_eq!(onboard.voice_section(), 0);
        assert!(
            !onboard.voice_enter(),
            "Enter on an engine moves on, it does not finish the step"
        );
        assert_eq!(
            onboard.voice_section(),
            1,
            "transcription is done, so the keyboard stands on speech"
        );
        assert!(
            !onboard.voice_enter(),
            "Enter on a speech engine moves on to the voices"
        );
        assert_eq!(onboard.voice_section(), 2, "the voices are next");
    });
}

/// A voice pick waits for the dialog. Nothing is written until the dialog
/// says yes, so a click cannot save a voice behind the user's back.
#[test]
fn a_voice_pick_waits_for_the_confirm() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        let before = onboard.wizard.tts_api_voice.clone();
        onboard.request_voice(0);
        let label = onboard
            .voice_confirm_label()
            .expect("the dialog names the voice")
            .to_string();
        assert!(
            label.starts_with("kokoro \u{b7} "),
            "the dialog names the engine and the voice: {label}"
        );
        assert_eq!(
            onboard.wizard.tts_api_voice, before,
            "the pick is held, not written"
        );
    });
}

/// The dialog is what writes. Confirming applies the pick through the same
/// setter the terminal uses, so the saved index and the saved id agree.
#[test]
fn the_confirm_applies_the_pick() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        let (_, label) = onboard.kokoro_voice_options()[1];
        let id = onboard
            .kokoro_voice_id(label)
            .expect("the kokoro list knows its own ids");
        onboard.request_voice(1);
        let applied = onboard.confirm_voice_pick();
        assert_eq!(
            applied,
            Some(VoicePick::KokoroVoice(id.clone())),
            "the dialog hands back the pick it applied"
        );
        assert_eq!(
            onboard.wizard.tts_api_voice, id,
            "the voice is saved, not just marked"
        );
        assert!(
            onboard.voice_confirm.is_none(),
            "the dialog is gone once it has done its job"
        );
    });
}

/// Cancelling writes nothing and leaves the keyboard where it was.
#[test]
fn cancelling_the_pick_writes_nothing() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        let before = onboard.wizard.tts_api_voice.clone();
        onboard.request_voice(0);
        onboard.cancel_voice_confirm();
        assert!(onboard.voice_confirm.is_none(), "the dialog is closed");
        assert_eq!(
            onboard.wizard.tts_api_voice, before,
            "the pick was dropped, not saved"
        );
    });
}

/// Every voice the active engine offers is a row the keyboard can stand on,
/// and every row is a row the arrows reach.
#[test]
fn every_voice_is_a_reachable_row() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let onboard = voice_setup();
        let voices = rows(&onboard)
            .into_iter()
            .filter(|row| matches!(row, ChoiceRow::Voice(_)))
            .count();
        assert_eq!(
            voices,
            onboard.voice_option_count(),
            "every voice of the active engine is a row"
        );
        assert!(
            voices > 1,
            "the kokoro engine offers more than one voice to pick"
        );
    });
}

/// The channel step shows one channel at a time and says which one. Before
/// this the step stacked every enabled channel's fields under three rows all
/// called "bot token", with nothing naming the channel (#3263).
#[test]
fn the_channel_step_names_the_channel_it_shows() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = Onboard::open_at(OnboardingStep::Channels);
        onboard.set_channel_cursor(0);
        assert_eq!(onboard.channel_cursor_name(), "telegram");
        onboard.set_channel_cursor(1);
        assert_eq!(onboard.channel_cursor_name(), "discord");
    });
}

/// The rows on screen belong to the channel the cursor stands on, and to no
/// other one.
#[test]
fn only_the_picked_channel_asks_for_its_fields() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = Onboard::open_at(OnboardingStep::Channels);
        // Both channels on, so the stack that used to show two "bot token"
        // rows is real.
        onboard.wizard.channel_toggles[0].1 = true;
        onboard.wizard.channel_toggles[1].1 = true;
        onboard.set_channel_cursor(0);
        let telegram: Vec<&str> = onboard
            .slots()
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        assert!(
            telegram.contains(&"owner user id"),
            "telegram asks for its own fields: {telegram:?}"
        );
        onboard.set_channel_cursor(1);
        let discord: Vec<&str> = onboard
            .slots()
            .into_iter()
            .map(|(label, _)| label)
            .collect();
        assert!(
            discord.contains(&"channel id"),
            "discord asks for its own fields: {discord:?}"
        );
        assert!(
            !discord.contains(&"owner user id"),
            "the other channel's fields are not on screen: {discord:?}"
        );
    });
}

/// A channel that is off asks for nothing. The fields only appear once the
/// channel is switched on, so the window never asks for a token nothing will
/// read.
#[test]
fn a_channel_that_is_off_asks_for_nothing() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = Onboard::open_at(OnboardingStep::Channels);
        onboard.set_channel_cursor(0);
        assert!(
            onboard.slots().is_empty(),
            "an off channel has no fields on screen"
        );
    });
}
