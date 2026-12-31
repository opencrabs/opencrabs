//! The voice step, walked the way the window walks it (#3262).
//!
//! The window used to paint every engine, every local model and all 54
//! voices in one column, and a pick saved the moment it was clicked. These
//! cases pin the flow: Enter walks transcription, then speech, and an engine
//! that has voices walks straight into them, because they are that engine's
//! list and not a third section. A pick waits for a dialog that names it.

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
    onboard.wizard.stt_model_downloaded = true;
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
            "Enter on a speech engine moves on to its voices"
        );
        assert!(
            matches!(onboard.focused_choice(), Some(ChoiceRow::Voice(_))),
            "the caret stands on a voice, not on a third section"
        );
        assert_eq!(
            onboard.voice_section(),
            1,
            "the voices belong to speech, so the section does not change"
        );
    });
}

/// Clicking an engine selects and focuses that exact card. Its voices appear
/// below it, but they do not steal the ring from the card the user clicked.
#[test]
fn clicking_a_speech_engine_keeps_its_ring() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.set_tts_provider(TtsProvider::OpenAi);
        assert!(onboard.focus_choice(ChoiceRow::Tts(TtsProvider::OpenAi)));
        assert_eq!(
            onboard.focused_choice(),
            Some(ChoiceRow::Tts(TtsProvider::OpenAi))
        );
        assert_eq!(onboard.wizard.tts_provider, TtsProvider::OpenAi);
        assert!(
            onboard.voice_option_count() > 0,
            "the picked engine still reveals its voices"
        );
    });
}

/// Transcription engines follow the same mouse rule as speech engines.
#[test]
fn clicking_a_transcription_engine_moves_its_ring() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.set_stt_provider(SttProvider::OpenAiCompatible);
        assert!(onboard.focus_choice(ChoiceRow::Stt(SttProvider::OpenAiCompatible)));
        assert_eq!(
            onboard.focused_choice(),
            Some(ChoiceRow::Stt(SttProvider::OpenAiCompatible))
        );
        assert_eq!(onboard.wizard.stt_provider, SttProvider::OpenAiCompatible);
        assert_eq!(onboard.voice_section(), 0);
    });
}

/// The dot means picked, never downloaded. With no weights on disk at all,
/// exactly one Piper voice is picked and not one of them is ready (#3262).
#[test]
fn a_piper_voice_is_picked_not_merely_downloaded() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.wizard.tts_provider = TtsProvider::Local;
        onboard.wizard.selected_tts_voice = 2;
        let rows = onboard.voice_rows();
        assert!(rows.len() > 3, "piper offers a list of voices");
        assert_eq!(
            rows.iter().filter(|row| row.2).count(),
            1,
            "one pick, not one dot per voice on disk"
        );
        assert!(rows[2].2, "the picked voice is the one marked");
        for (index, _, _picked, ready) in &rows {
            assert_eq!(
                *ready,
                onboard.piper_voice_downloaded(*index),
                "readiness follows this voice's own weights, not the pick or another voice"
            );
        }
        assert!(
            rows.iter().filter(|row| row.2).count() == 1,
            "downloaded weights cannot create another selection"
        );
    });
}

/// The window keeps the picked voice on screen and accounts for every row it
/// hides, so 54 Kokoro voices never become a wall under the engine (#3262).
#[test]
fn the_voice_window_keeps_the_pick_on_screen() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.request_voice(30);
        onboard.confirm_voice_pick();
        let total = onboard.voice_option_count();
        let (visible, above, below) = onboard.visible_voice_rows(8);
        assert!(visible.len() <= 8, "the window is bounded");
        assert_eq!(
            above + visible.len() + below,
            total,
            "the counts and the window account for every voice"
        );
        assert!(
            visible.iter().any(|row| row.2),
            "the picked voice is inside the window"
        );
    });
}

/// Both paging buttons work from the initial selected-centred window. Paging
/// down must not snap back to the pick, and paging up must not be a no-op.
#[test]
fn the_voice_window_pages_from_its_current_start() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.request_voice(24);
        onboard.confirm_voice_pick();
        let (initial, above, _) = onboard.visible_voice_rows(8);
        let first = initial[0].0;
        assert!(above > 0, "the centred pick has rows above it");

        onboard.voice_scroll_down(8);
        let (down, _, _) = onboard.visible_voice_rows(8);
        assert_eq!(down[0].0, first + 8, "down advances from the shown start");

        onboard.voice_scroll_up(8);
        onboard.voice_scroll_up(8);
        let (up, above, _) = onboard.visible_voice_rows(8);
        assert_eq!(up[0].0, first.saturating_sub(8));
        assert_eq!(above, first.saturating_sub(8));

        onboard.voice_scroll_up(8);
        onboard.voice_scroll_up(8);
        let (top, above, _) = onboard.visible_voice_rows(8);
        assert_eq!(top[0].0, 0);
        assert_eq!(above, 0, "paging cannot underflow before the first voice");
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
        let (label, _) = onboard.kokoro_voice_options()[1];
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

/// Enter on the voice the step already picked finishes the step instead of
/// re-opening the confirm for the same pick: confirm, preview, Enter opened
/// the dialog again with no way out except walking every row (#3284). A row
/// that is not the pick still asks first.
#[test]
fn enter_on_the_picked_voice_finishes_and_a_new_pick_still_asks() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.focus_voice_list();
        assert!(
            matches!(onboard.focused_choice(), Some(ChoiceRow::Voice(_))),
            "the keyboard stands on the voice list"
        );

        // Nothing picked yet: Enter must open the dialog, not finish.
        assert!(
            !onboard.voice_enter(),
            "an unpicked row asks before it saves"
        );
        assert!(
            onboard.voice_confirm.is_some(),
            "the confirm dialog is what an unpicked pick opens"
        );
        onboard.confirm_voice_pick();
        let saved = onboard.wizard.tts_api_voice.clone();
        assert!(!saved.is_empty(), "the pick applied");

        // The keyboard never moved: the same row is now the pick, and Enter
        // on it finishes the step instead of re-asking.
        assert!(
            matches!(onboard.focused_choice(), Some(ChoiceRow::Voice(_))),
            "focus stays on the voice row after a confirm"
        );
        assert!(
            onboard.voice_enter(),
            "Enter on the picked voice finishes the step"
        );
        assert!(
            onboard.voice_confirm.is_none(),
            "finishing does not leave a dialog behind"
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

/// An incomplete Whisper cache adds a real keyboard stop between the model
/// sizes and speech. Enter on the engine leads there instead of skipping the
/// required download (#3355).
#[test]
fn incomplete_whisper_moves_enter_to_the_fetch_row() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.wizard.stt_model_downloaded = false;
        assert!(onboard.focus_choice(ChoiceRow::Stt(SttProvider::Local)));

        assert!(!onboard.voice_enter());
        assert_eq!(onboard.focused_choice(), Some(ChoiceRow::SttDownload));
        assert_eq!(onboard.voice_section(), 0);
    });
}

/// Enter and Space both queue the same one-shot request Dashboard turns into
/// the existing confirmation dialog. A running or complete fetch cannot queue
/// a duplicate dialog.
#[test]
fn whisper_fetch_requests_are_keyboard_reachable_and_one_shot() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.wizard.stt_model_downloaded = false;
        assert!(rows(&onboard).contains(&ChoiceRow::SttDownload));
        assert!(onboard.focus_choice(ChoiceRow::SttDownload));

        assert!(!onboard.voice_enter());
        assert!(onboard.take_stt_download_request());
        assert!(!onboard.take_stt_download_request());

        assert!(onboard.activate_focused_choice());
        assert!(onboard.take_stt_download_request());

        onboard.wizard.stt_model_download_progress = Some(0.25);
        onboard.request_stt_download();
        assert!(!onboard.take_stt_download_request());

        onboard.wizard.stt_model_download_progress = None;
        onboard.wizard.stt_model_downloaded = true;
        assert!(!rows(&onboard).contains(&ChoiceRow::SttDownload));
        onboard.request_stt_download();
        assert!(!onboard.take_stt_download_request());
    });
}

/// The window-level seams are source-pinned because there is no headless GPUI
/// harness: confirming an uncached size opens the fetch dialog, and worker
/// success is not readiness until the real artifact check passes.
#[test]
fn dashboard_connects_confirmation_and_rechecks_download_artifacts() {
    const CONFIG: &str = include_str!("../dashboard_config.rs");
    const MODELS: &str = include_str!("../dashboard_models.rs");

    let confirm = CONFIG
        .split("fn confirm_onboard_voice_pick(")
        .nth(1)
        .and_then(|tail| tail.split("/// An audible preview").next())
        .expect("the voice confirmation handler exists");
    assert!(confirm.contains("VoicePick::SttModel(_) if !stt_downloaded"));
    assert!(confirm.contains("self.stt_download_confirm = true;"));

    let download = CONFIG
        .split("fn start_stt_download(")
        .nth(1)
        .and_then(|tail| tail.split("fn start_piper_download(").next())
        .expect("the local STT download handler exists");
    assert!(download.contains("is_local_stt_downloaded"));
    assert!(download.contains("missing or empty model files"));
    assert!(download.contains("stt_model_download_error = Some(message.clone())"));
    assert!(!download.contains("stt_model_downloaded = true;"));

    assert!(MODELS.contains("take_stt_download_request()"));
    assert!(MODELS.contains("if stt_download_requested {"));
}

#[test]
fn voicebox_speech_preview_is_retryable_and_gates_completion() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.set_tts_provider(TtsProvider::Voicebox);
        assert!(onboard.focus_choice(ChoiceRow::Tts(TtsProvider::Voicebox)));

        assert!(!onboard.voice_enter());
        assert!(onboard.take_voicebox_tts_preview_request());
        assert!(!onboard.take_voicebox_tts_preview_request());

        onboard.begin_voice_preview("voicebox · profile-1 (qwen)");
        assert!(
            !onboard.voice_enter(),
            "a running preview is not duplicated"
        );
        assert!(!onboard.take_voicebox_tts_preview_request());

        onboard.finish_voicebox_tts_preview(
            "voicebox · profile-1 (qwen)",
            Err("Voicebox TTS generation failed: model unavailable".to_string()),
        );
        let feedback = onboard.voice_feedback().expect("the failure is painted");
        assert_eq!(feedback.state, crate::onboard::VoiceFeedbackState::Error);
        assert!(feedback.message.contains("model unavailable"));

        assert!(feedback.message.contains("Enter saves anyway"));
        assert!(onboard.activate_focused_choice(), "Space retries a failure");
        assert!(onboard.take_voicebox_tts_preview_request());
        onboard.begin_voice_preview("voicebox · profile-1 (qwen)");
        onboard.finish_voicebox_tts_preview("voicebox · profile-1 (qwen)", Ok(()));
        let feedback = onboard.voice_feedback().expect("the success is painted");
        assert_eq!(feedback.state, crate::onboard::VoiceFeedbackState::Ready);
        assert!(feedback.message.contains("preview played"));

        assert!(
            onboard.voice_enter(),
            "only the successful preview advances"
        );

        let mut escape = voice_setup();
        escape.set_tts_provider(TtsProvider::Voicebox);
        assert!(escape.focus_choice(ChoiceRow::Tts(TtsProvider::Voicebox)));
        escape.finish_voicebox_tts_preview(
            "voicebox · profile-1 (qwen)",
            Err("service offline".to_string()),
        );
        assert!(
            escape.voice_enter(),
            "an optional failed preview cannot trap the user"
        );
    });
}

#[test]
fn voicebox_stt_reports_model_probe_failure_and_success() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.set_stt_provider(SttProvider::Voicebox);
        assert!(onboard.focus_choice(ChoiceRow::Stt(SttProvider::Voicebox)));

        assert!(!onboard.voice_enter());
        assert!(onboard.take_voicebox_stt_probe_request());
        onboard.begin_voicebox_stt_probe("http://localhost:17493");
        onboard.finish_voicebox_stt_probe(Err("connection refused".to_string()));
        let feedback = onboard
            .voice_feedback()
            .expect("the probe error is painted");
        assert_eq!(feedback.state, crate::onboard::VoiceFeedbackState::Error);
        assert!(feedback.message.contains("connection refused"));
        assert!(feedback.message.contains("Enter continues anyway"));

        assert!(onboard.activate_focused_choice(), "Space retries a failure");
        assert!(onboard.take_voicebox_stt_probe_request());
        onboard.begin_voicebox_stt_probe("http://localhost:17493");
        onboard.finish_voicebox_stt_probe(Ok(()));
        let feedback = onboard
            .voice_feedback()
            .expect("the probe result is painted");
        assert_eq!(feedback.state, crate::onboard::VoiceFeedbackState::Ready);
        assert!(feedback.message.contains("transcription model answered"));

        assert!(!onboard.voice_enter());
        assert_eq!(onboard.voice_section(), 1);

        let mut escape = voice_setup();
        escape.set_stt_provider(SttProvider::Voicebox);
        assert!(escape.focus_choice(ChoiceRow::Stt(SttProvider::Voicebox)));
        escape.finish_voicebox_stt_probe(Err("service offline".to_string()));
        assert!(!escape.voice_enter());
        assert_eq!(
            escape.voice_section(),
            1,
            "a failed optional probe cannot trap the transcription section"
        );
    });
}

#[test]
fn editing_remote_voice_settings_invalidates_previous_readiness() {
    let dir = home();
    with_home_override(dir.path().to_path_buf(), || {
        let mut onboard = voice_setup();
        onboard.set_stt_provider(SttProvider::Voicebox);
        onboard.finish_voicebox_stt_probe(Ok(()));
        onboard.focus_text(crate::onboard::TextTarget::SttVoiceboxUrl);
        onboard.type_char('x');
        assert!(onboard.voice_feedback().is_none());
        assert!(onboard.focus_choice(ChoiceRow::Stt(SttProvider::Voicebox)));
        assert!(
            !onboard.voice_enter(),
            "the edited URL must be checked again"
        );
        assert!(onboard.take_voicebox_stt_probe_request());

        let mut onboard = voice_setup();
        onboard.set_tts_provider(TtsProvider::Voicebox);
        onboard.finish_voicebox_tts_preview("voicebox · old (qwen)", Ok(()));
        onboard.focus_text(crate::onboard::TextTarget::TtsVoiceboxProfile);
        onboard.type_char('x');
        assert!(onboard.voice_feedback().is_none());
        assert!(onboard.focus_choice(ChoiceRow::Tts(TtsProvider::Voicebox)));
        assert!(
            !onboard.voice_enter(),
            "the edited profile must be previewed again"
        );
        assert!(onboard.take_voicebox_tts_preview_request());
    });
}

#[test]
fn every_voice_engine_uses_the_visible_preview_completion_path() {
    const CONFIG: &str = include_str!("../dashboard_config.rs");
    const MODELS: &str = include_str!("../dashboard_models.rs");
    const RENDER: &str = include_str!("../dashboard_render.rs");
    const PIPER: &str = include_str!("../../channels/voice/local_tts.rs");
    const KOKORO: &str = include_str!("../../channels/voice/kokoro_tts.rs");

    let confirm = CONFIG
        .split("fn confirm_onboard_voice_pick(")
        .nth(1)
        .and_then(|tail| tail.split("/// An audible preview").next())
        .expect("voice confirmation exists");
    for seam in [
        "VoicePreview::Piper",
        "VoicePick::TtsVoice(_)",
        "openai_voice_preview",
        "preview_kokoro_voice",
    ] {
        assert!(confirm.contains(seam), "confirmation is missing {seam}");
    }
    for seam in [
        "voicebox_tts::preview_voice",
        "voicebox_stt::probe_readiness",
        "openai_tts::preview_voice",
        "local_tts::preview_voice",
        "kokoro_tts::preview_voice",
        "voice_preview_pending = None",
        "finish_voice_preview",
        "finish_voicebox_tts_preview",
    ] {
        assert!(
            CONFIG.contains(seam),
            "preview completion is missing {seam}"
        );
    }
    assert!(!PIPER.contains("Ok(()) // non-fatal"));
    assert!(!KOKORO.contains("Ok(()) // non-fatal"));
    assert!(PIPER.contains("super::preview::play"));
    assert!(KOKORO.contains("super::preview::play"));
    assert!(MODELS.contains("drain_voice_action_requests(cx)"));
    assert!(RENDER.contains("onboard::VoiceFeedbackState::Error"));
    assert!(RENDER.contains("feedback.message"));
}
