//! Voice Onboarding & Local STT Tests
//!
//! Tests for the voice setup step in the onboarding wizard:
//! STT mode selection (API vs Local), key handling, navigation,
//! config persistence, TuiEvent wiring, and local whisper presets.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::profile::with_home_override;
use crate::config::Config;
use crate::tui::onboarding::{
    OnboardingStep, OnboardingWizard, SttProvider, TtsProvider, VoiceField, WizardAction,
};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::empty())
}

/// Step-scoped saves (#926) mean leaving VoiceSetup/Channels writes config
/// on transition, so tests that cross those boundaries run against a temp
/// home instead of the user's real one (#912 isolation pattern).
fn in_temp_home(f: impl FnOnce()) {
    let dir = tempfile::tempdir().expect("tempdir");
    let opencrabs = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&opencrabs).expect("create .opencrabs");
    with_home_override(opencrabs, f);
}

// ─── STT mode selection ─────────────────────────────────────────────────────

#[test]
fn voice_step_starts_on_stt_mode_select() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    assert_eq!(wizard.voice_field, VoiceField::SttModeSelect);
    assert_eq!(wizard.stt_provider, SttProvider::Off); // Off by default
}

#[test]
fn stt_mode_cycles_with_up_down() {
    let local_stt = crate::channels::voice::local_stt_available();
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;

    // Start at Off, press Down -> Groq
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.stt_provider, SttProvider::Groq);

    if local_stt {
        // Down -> Local
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.stt_provider, SttProvider::Local);

        // Down -> OpenAiCompatible
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.stt_provider, SttProvider::OpenAiCompatible);

        // Down -> Voicebox
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.stt_provider, SttProvider::Voicebox);

        // Down -> wraps to Off
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.stt_provider, SttProvider::Off);

        // Up from Off -> Voicebox
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.stt_provider, SttProvider::Voicebox);

        // Up -> OpenAiCompatible
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.stt_provider, SttProvider::OpenAiCompatible);

        // Up -> Local
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.stt_provider, SttProvider::Local);

        // Up -> Groq
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.stt_provider, SttProvider::Groq);
    } else {
        // Down -> OpenAiCompatible (skipping Local)
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.stt_provider, SttProvider::OpenAiCompatible);

        // Down -> Voicebox
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.stt_provider, SttProvider::Voicebox);

        // Down -> wraps to Off
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.stt_provider, SttProvider::Off);

        // Up from Off -> Voicebox
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.stt_provider, SttProvider::Voicebox);

        // Up -> OpenAiCompatible
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.stt_provider, SttProvider::OpenAiCompatible);

        // Up -> Groq
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.stt_provider, SttProvider::Groq);
    }
}

#[test]
fn stt_mode_off_tab_goes_to_tts() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;
    wizard.stt_provider = SttProvider::Off; // Off

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
    assert_eq!(wizard.voice_field, VoiceField::TtsModeSelect);
}

#[test]
fn stt_mode_api_tab_goes_to_groq_key() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;
    wizard.stt_provider = SttProvider::Groq; // API

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
    assert_eq!(wizard.voice_field, VoiceField::GroqApiKey);
}

#[test]
fn stt_mode_local_tab_goes_to_local_model() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;
    wizard.stt_provider = SttProvider::Local; // Local

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
    assert_eq!(wizard.voice_field, VoiceField::LocalModelSelect);
}

#[test]
fn stt_mode_enter_navigates_same_as_tab() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;
    wizard.stt_provider = SttProvider::Groq; // API

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
    assert_eq!(wizard.voice_field, VoiceField::GroqApiKey);
}

// ─── Groq API key input ────────────────────────────────────────────────────

#[test]
fn groq_key_typing_appends_chars() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::GroqApiKey;

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Char('a')));
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Char('b')));
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Char('c')));
    assert_eq!(wizard.groq_api_key_input, "abc");
}

#[test]
fn groq_key_backspace_removes_char() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::GroqApiKey;
    wizard.groq_api_key_input = "hello".to_string();

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Backspace));
    assert_eq!(wizard.groq_api_key_input, "hell");
}

#[test]
fn groq_key_tab_goes_to_tts() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::GroqApiKey;

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
    assert_eq!(wizard.voice_field, VoiceField::TtsModeSelect);
}

#[test]
fn groq_key_backtab_goes_to_stt_mode() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::GroqApiKey;

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::BackTab));
    assert_eq!(wizard.voice_field, VoiceField::SttModeSelect);
}

// ─── Local model selection ──────────────────────────────────────────────────

#[test]
fn local_model_tab_goes_to_tts() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::LocalModelSelect;

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
    assert_eq!(wizard.voice_field, VoiceField::TtsModeSelect);
}

#[test]
fn local_model_backtab_goes_to_stt_mode() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::LocalModelSelect;

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::BackTab));
    assert_eq!(wizard.voice_field, VoiceField::SttModeSelect);
}

#[test]
fn local_model_enter_when_not_downloaded_returns_download_action() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::LocalModelSelect;
    wizard.stt_model_downloaded = false;
    wizard.stt_model_download_progress = None;

    let action = crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
    assert_eq!(action, WizardAction::DownloadWhisperModel);
}

#[test]
fn local_model_enter_when_downloaded_goes_to_tts() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::LocalModelSelect;
    wizard.stt_model_downloaded = true;

    let action = crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
    assert_eq!(action, WizardAction::None);
    assert_eq!(wizard.voice_field, VoiceField::TtsModeSelect);
}

#[test]
fn local_model_enter_during_download_does_nothing() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::LocalModelSelect;
    wizard.stt_model_downloaded = false;
    wizard.stt_model_download_progress = Some(0.5); // downloading

    let action = crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
    assert_eq!(action, WizardAction::None);
    assert_eq!(wizard.voice_field, VoiceField::LocalModelSelect); // stays
}

// ─── TTS mode selection ─────────────────────────────────────────────────────

#[test]
fn tts_mode_cycles_with_down() {
    let local_tts = crate::channels::voice::local_tts_available();
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;
    assert_eq!(wizard.tts_provider, TtsProvider::Off);

    // Down -> OpenAi
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.tts_provider, TtsProvider::OpenAi);

    // Down -> Local if available, else OpenAiCompatible
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    if local_tts {
        assert_eq!(wizard.tts_provider, TtsProvider::Local);

        // Down -> Kokoro (Local and Kokoro share the local engine; Kokoro sits
        // between Local and OpenAiCompatible in TtsProvider::ALL)
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.tts_provider, TtsProvider::Kokoro);

        // Down -> OpenAiCompatible
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.tts_provider, TtsProvider::OpenAiCompatible);

        // Down -> Voicebox
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.tts_provider, TtsProvider::Voicebox);

        // Down -> wraps to Off
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
        assert_eq!(wizard.tts_provider, TtsProvider::Off);
    }
}

#[test]
fn tts_mode_cycles_with_up() {
    let local_tts = crate::channels::voice::local_tts_available();
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;

    // Up from Off -> Voicebox (last in the list)
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
    if local_tts {
        assert_eq!(wizard.tts_provider, TtsProvider::Voicebox);

        // Up -> OpenAiCompatible
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.tts_provider, TtsProvider::OpenAiCompatible);

        // Up -> Kokoro (sits between Local and OpenAiCompatible in TtsProvider::ALL)
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.tts_provider, TtsProvider::Kokoro);

        // Up -> Local
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.tts_provider, TtsProvider::Local);

        // Up -> OpenAi
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.tts_provider, TtsProvider::OpenAi);
    } else {
        assert_eq!(wizard.tts_provider, TtsProvider::Voicebox);

        // Up -> OpenAiCompatible
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.tts_provider, TtsProvider::OpenAiCompatible);

        // Up -> OpenAi
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
        assert_eq!(wizard.tts_provider, TtsProvider::OpenAi);
    }
}

#[test]
fn tts_off_enter_advances_to_next_step() {
    in_temp_home(|| {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;
        wizard.voice_field = VoiceField::TtsModeSelect;
        wizard.tts_provider = TtsProvider::Off; // Off

        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.voice_field, VoiceField::Continue);
        // Enter on Continue advances to next step
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.step, OnboardingStep::ImageSetup);
    });
}

#[test]
fn tts_api_enter_advances_to_next_step() {
    in_temp_home(|| {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;
        wizard.voice_field = VoiceField::TtsModeSelect;
        wizard.tts_provider = TtsProvider::OpenAi; // API

        // TtsModeSelect -> TtsApiVoiceSelect
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.voice_field, VoiceField::TtsApiVoiceSelect);
        // TtsApiVoiceSelect -> TtsApiKey
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.voice_field, VoiceField::TtsApiKey);
        // TtsApiKey -> Continue
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.voice_field, VoiceField::Continue);
        // Continue -> ImageSetup
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.step, OnboardingStep::ImageSetup);
    });
}

/// The OpenAI voice is written to the provider entry the loader reads it
/// from, never to the derived read-only [voice] view (#1387).
#[test]
fn tts_api_voice_is_written_to_the_openai_provider_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let opencrabs = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&opencrabs).expect("create .opencrabs");
    let config_path = opencrabs.join("config.toml");
    with_home_override(opencrabs, || {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;
        wizard.voice_field = VoiceField::Continue;
        wizard.tts_provider = TtsProvider::OpenAi;
        wizard.tts_api_voice = "echo".to_string();

        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(
            wizard.step,
            OnboardingStep::ImageSetup,
            "error_message={:?}",
            wizard.error_message
        );
    });

    let written = std::fs::read_to_string(&config_path).expect("wizard wrote config.toml");
    let doc: toml::Value = toml::from_str(&written).expect("valid toml");
    assert_eq!(
        doc.get("providers")
            .and_then(|p| p.get("tts"))
            .and_then(|t| t.get("openai"))
            .and_then(|o| o.get("voice"))
            .and_then(|v| v.as_str()),
        Some("echo"),
        "the voice must land on providers.tts.openai.voice:\n{written}"
    );
    assert!(
        doc.get("voice").is_none(),
        "no [voice] section may be written; it is a derived view:\n{written}"
    );
}

#[test]
fn tts_local_enter_goes_to_voice_select() {
    if !crate::channels::voice::local_tts_available() {
        return; // Local TTS not available — Enter on mode 2 won't navigate to voice select
    }
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;
    wizard.tts_provider = TtsProvider::Local; // Local

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
    assert_eq!(wizard.voice_field, VoiceField::TtsLocalVoiceSelect);
}

#[test]
fn tts_backtab_goes_to_stt_mode_when_stt_off() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;
    wizard.stt_provider = SttProvider::Off; // Off

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::BackTab));
    assert_eq!(wizard.voice_field, VoiceField::SttModeSelect);
}

#[test]
fn tts_backtab_goes_to_groq_key_in_api_mode() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;
    wizard.stt_provider = SttProvider::Groq; // API

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::BackTab));
    assert_eq!(wizard.voice_field, VoiceField::GroqApiKey);
}

#[test]
fn tts_backtab_goes_to_local_model_in_local_mode() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;
    wizard.stt_provider = SttProvider::Local; // Local

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::BackTab));
    assert_eq!(wizard.voice_field, VoiceField::LocalModelSelect);
}

// ─── Full navigation flow ───────────────────────────────────────────────────

#[test]
fn full_api_flow_stt_to_tts_to_next_step() {
    in_temp_home(|| {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;
        wizard.voice_field = VoiceField::SttModeSelect;
        wizard.stt_provider = SttProvider::Groq; // API mode

        // Tab → GroqApiKey
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
        assert_eq!(wizard.voice_field, VoiceField::GroqApiKey);

        // Type a key
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Char('x')));
        assert_eq!(wizard.groq_api_key_input, "x");

        // Tab → TtsModeSelect
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
        assert_eq!(wizard.voice_field, VoiceField::TtsModeSelect);

        // Enter (tts_mode=0 Off) → Continue
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.voice_field, VoiceField::Continue);
        // Enter on Continue → next step
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.step, OnboardingStep::ImageSetup);
    });
}

#[test]
fn navigation_channels_to_voice_sets_stt_mode_select() {
    in_temp_home(|| {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::Channels;

        wizard.next_step();
        assert_eq!(wizard.step, OnboardingStep::VoiceSetup);
        assert_eq!(wizard.voice_field, VoiceField::SttModeSelect);
    });
}

#[test]
fn navigation_voice_to_image() {
    in_temp_home(|| {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;

        wizard.next_step();
        assert_eq!(wizard.step, OnboardingStep::ImageSetup);
    });
}

#[test]
fn navigation_image_back_to_voice() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::ImageSetup;

    wizard.prev_step();
    assert_eq!(wizard.step, OnboardingStep::VoiceSetup);
    assert_eq!(wizard.voice_field, VoiceField::SttModeSelect);
}

// ─── Config persistence ────────────────────────────────────────────────────

#[test]
fn stt_mode_config_round_trip() {
    use crate::config::SttMode;

    // Default is API
    let mode = SttMode::default();
    assert_eq!(mode, SttMode::Api);

    // Serialize/deserialize
    let json = serde_json::to_string(&SttMode::Local).unwrap();
    assert_eq!(json, "\"local\"");

    let parsed: SttMode = serde_json::from_str("\"api\"").unwrap();
    assert_eq!(parsed, SttMode::Api);

    let parsed: SttMode = serde_json::from_str("\"local\"").unwrap();
    assert_eq!(parsed, SttMode::Local);
}

// ─── TuiEvent variants ────────────────────────────────────────────────────

#[test]
fn tui_event_whisper_progress_variant_exists() {
    use crate::tui::events::TuiEvent;

    let event = TuiEvent::WhisperDownloadProgress(0.5);
    match event {
        TuiEvent::WhisperDownloadProgress(p) => assert!((p - 0.5).abs() < f64::EPSILON),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn tui_event_whisper_complete_ok() {
    use crate::tui::events::TuiEvent;

    let event = TuiEvent::WhisperDownloadComplete(Ok(()));
    match event {
        TuiEvent::WhisperDownloadComplete(Ok(())) => {}
        _ => panic!("wrong variant"),
    }
}

#[test]
fn tui_event_whisper_complete_err() {
    use crate::tui::events::TuiEvent;

    let event = TuiEvent::WhisperDownloadComplete(Err("network error".to_string()));
    match event {
        TuiEvent::WhisperDownloadComplete(Err(msg)) => {
            assert_eq!(msg, "network error");
        }
        _ => panic!("wrong variant"),
    }
}

// ─── Local whisper presets ──────────────────────────────────────────────────

#[cfg(feature = "local-stt")]
mod local_stt_tests {
    use crate::channels::voice::local_whisper::*;

    #[test]
    fn preset_count() {
        assert_eq!(LOCAL_MODEL_PRESETS.len(), 4);
    }

    #[test]
    fn preset_ids_unique() {
        let ids: Vec<&str> = LOCAL_MODEL_PRESETS.iter().map(|p| p.id).collect();
        let mut deduped = ids.clone();
        deduped.sort();
        deduped.dedup();
        assert_eq!(ids.len(), deduped.len());
    }

    #[test]
    fn find_local_model_by_id() {
        let tiny = find_local_model("local-tiny");
        assert!(tiny.is_some());
        assert!(tiny.unwrap().label.contains("Tiny"));

        let medium = find_local_model("local-medium");
        assert!(medium.is_some());
        assert!(medium.unwrap().label.contains("Medium"));

        assert!(find_local_model("nonexistent").is_none());
    }

    #[test]
    fn model_path_contains_file_name() {
        let preset = &LOCAL_MODEL_PRESETS[0];
        let path = model_path(preset);
        assert!(path.ends_with(preset.file_name));
    }

    #[test]
    fn model_presets_have_valid_repo_ids() {
        let valid_sources = [
            "QuantizedTiny",
            "QuantizedTinyEn",
            "Tiny",
            "TinyEn",
            "Base",
            "BaseEn",
            "Small",
            "SmallEn",
            "Medium",
            "MediumEn",
            "Large",
            "LargeV2",
        ];
        for preset in LOCAL_MODEL_PRESETS {
            assert!(
                valid_sources.contains(&preset.repo_id),
                "Repo ID should be a valid rwhisper source: {}",
                preset.repo_id
            );
        }
    }

    #[test]
    fn models_dir_is_inside_opencrabs() {
        let dir = models_dir();
        let dir_str = dir.to_string_lossy();
        assert!(dir_str.contains("opencrabs"));
        assert!(dir_str.contains("whisper"));
    }

    #[test]
    fn download_progress_struct_fields() {
        let progress = DownloadProgress {
            downloaded: 1024,
            total: Some(2048),
            done: false,
            error: None,
        };
        assert_eq!(progress.downloaded, 1024);
        assert_eq!(progress.total, Some(2048));
        assert!(!progress.done);
        assert!(progress.error.is_none());
    }
}

// ─── Capability detection ──────────────────────────────────────────────────

#[test]
fn local_stt_available_matches_feature() {
    let available = crate::channels::voice::local_stt_available();
    let expected = cfg!(feature = "local-stt");
    assert_eq!(available, expected);
}

#[test]
fn local_tts_available_matches_feature_and_python() {
    let available = crate::channels::voice::local_tts_available();
    if cfg!(feature = "local-tts") {
        // With the feature compiled in, result depends on python3 being on PATH.
        // We just verify it returns a bool without panicking.
        let _ = available;
    } else {
        assert!(!available, "Should be false without local-tts feature");
    }
}

#[test]
fn local_tts_available_is_cached() {
    // Calling twice should return the same value (OnceLock caching).
    let first = crate::channels::voice::local_tts_available();
    let second = crate::channels::voice::local_tts_available();
    assert_eq!(first, second);
}

// ─── STT mode cycling respects availability ────────────────────────────────

#[cfg(feature = "local-stt")]
#[test]
fn stt_mode_cycles_to_local_when_available() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;
    wizard.stt_provider = SttProvider::Groq; // API

    // Down → Local — available because local-stt feature is on
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.stt_provider, SttProvider::Local);

    // Down → OpenAiCompatible
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.stt_provider, SttProvider::OpenAiCompatible);
}

#[cfg(feature = "local-stt")]
#[test]
fn stt_mode_up_from_off_goes_to_local_when_available() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;
    wizard.stt_provider = SttProvider::Off; // Off

    // Up from Off → Voicebox (last in list) when local-stt is available
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
    assert_eq!(wizard.stt_provider, SttProvider::Voicebox);
}

// ─── Wizard resets unavailable modes ────────────────────────────────────────

#[test]
fn wizard_from_config_resets_local_stt_when_unavailable() {
    // Build a config with local STT mode
    let toml_str = r#"
[providers.stt.local]
enabled = true
model = "local-tiny"
"#;
    let config: crate::config::Config = toml::from_str(toml_str).unwrap();
    let wizard = OnboardingWizard::from_config(&config);

    if crate::channels::voice::local_stt_available() {
        // local-stt feature is compiled in → mode should be 2 (Local)
        assert_eq!(wizard.stt_provider, SttProvider::Local);
    } else {
        // local-stt not available → should be reset to 0 (Off)
        assert_eq!(wizard.stt_provider, SttProvider::Off);
    }
}

// ─── TTS mode cycling respects availability ─────────────────────────────────

#[cfg(feature = "local-tts")]
#[test]
fn tts_mode_cycles_to_local_when_available() {
    // This test only runs when local-tts feature is compiled in AND python3 is on PATH
    if !crate::channels::voice::local_tts_available() {
        return; // Skip — python3 not found
    }
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;
    wizard.tts_provider = TtsProvider::OpenAi; // API

    // Down → Local — available because local-tts + python3
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.tts_provider, TtsProvider::Local);

    // Down → Kokoro (between Local and OpenAiCompatible in TtsProvider::ALL)
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.tts_provider, TtsProvider::Kokoro);

    // Down → OpenAiCompatible
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.tts_provider, TtsProvider::OpenAiCompatible);
}

#[test]
fn tts_mode_skips_local_when_unavailable() {
    if crate::channels::voice::local_tts_available() {
        return; // Skip — local TTS is available on this machine
    }
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsModeSelect;
    wizard.tts_provider = TtsProvider::Off; // Off

    // Down → OpenAi
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.tts_provider, TtsProvider::OpenAi);

    // Down → OpenAiCompatible (skipping Local)
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.tts_provider, TtsProvider::OpenAiCompatible);
}

#[test]
fn stt_mode_skips_local_when_unavailable() {
    if crate::channels::voice::local_stt_available() {
        return; // Skip — local STT is available on this machine
    }
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::SttModeSelect;
    wizard.stt_provider = SttProvider::Off; // Off

    // Down → Groq
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.stt_provider, SttProvider::Groq);

    // Down → OpenAiCompatible (skipping Local)
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.stt_provider, SttProvider::OpenAiCompatible);
}

// ─── Wizard resets unavailable TTS mode ─────────────────────────────────────

#[test]
fn wizard_from_config_resets_local_tts_when_unavailable() {
    let toml_str = r#"
[providers.tts.local]
enabled = true
"#;
    let config: crate::config::Config = toml::from_str(toml_str).unwrap();
    let wizard = OnboardingWizard::from_config(&config);

    if crate::channels::voice::local_tts_available() {
        assert_eq!(wizard.tts_provider, TtsProvider::Local);
        assert!(wizard.tts_enabled);
    } else {
        assert_eq!(
            wizard.tts_provider,
            TtsProvider::Off,
            "Should reset Local TTS to Off when unavailable"
        );
        assert!(!wizard.tts_enabled);
    }
}

// ─── Wizard action enum ────────────────────────────────────────────────────

#[test]
fn wizard_action_download_whisper_model_variant() {
    let action = WizardAction::DownloadWhisperModel;
    assert_eq!(action, WizardAction::DownloadWhisperModel);
    assert_ne!(action, WizardAction::None);
}

// ─── TTS local voice selection ───────────────────────────────────────────────

#[test]
fn tts_local_voice_select_backtab_goes_to_tts_mode() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsLocalVoiceSelect;

    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::BackTab));
    assert_eq!(wizard.voice_field, VoiceField::TtsModeSelect);
}

#[test]
fn tts_local_voice_select_tab_advances_step() {
    // Enter on Continue saves the voice step, so this runs in a temp home
    // (#1399: it used to rewrite the live config with Off defaults).
    in_temp_home(|| {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;
        wizard.voice_field = VoiceField::TtsLocalVoiceSelect;

        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Tab));
        assert_eq!(wizard.voice_field, VoiceField::Continue);
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.step, OnboardingStep::ImageSetup);
    });
}

#[test]
fn tts_local_voice_enter_when_downloaded_advances() {
    in_temp_home(|| {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;
        wizard.voice_field = VoiceField::TtsLocalVoiceSelect;
        wizard.tts_voice_downloaded = true;

        let action = crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(action, WizardAction::None);
        // Enter on downloaded voice goes to Continue
        assert_eq!(wizard.voice_field, VoiceField::Continue);
        // Enter on Continue advances to next step (a save, hence the temp home)
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(wizard.step, OnboardingStep::ImageSetup);
    });
}

#[test]
fn tts_local_voice_enter_when_not_downloaded_returns_download() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsLocalVoiceSelect;
    wizard.tts_voice_downloaded = false;
    wizard.tts_voice_download_progress = None;

    let action = crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
    assert_eq!(action, WizardAction::DownloadPiperVoice);
}

#[test]
fn tts_local_voice_enter_during_download_does_nothing() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsLocalVoiceSelect;
    wizard.tts_voice_downloaded = false;
    wizard.tts_voice_download_progress = Some(0.3);

    let action = crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
    assert_eq!(action, WizardAction::None);
    assert_eq!(wizard.voice_field, VoiceField::TtsLocalVoiceSelect);
}

#[cfg(feature = "local-tts")]
#[test]
fn tts_local_voice_up_down_cycles() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.voice_field = VoiceField::TtsLocalVoiceSelect;
    wizard.selected_tts_voice = 0;

    // Down should increment
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Down));
    assert_eq!(wizard.selected_tts_voice, 1);

    // Up should go back
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
    assert_eq!(wizard.selected_tts_voice, 0);

    // Up at 0 stays at 0
    crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Up));
    assert_eq!(wizard.selected_tts_voice, 0);
}

// ─── TTS config persistence ────────────────────────────────────────────────

/// A saved kokoro engine reloads as Kokoro, not Piper (#3283). The write
/// side saves `engine = "kokoro"` and the runtime loader reads it, so the
/// wizard is the one place the distinction was dropped.
#[test]
fn from_config_reads_the_local_tts_engine_field() {
    let mut config = Config::default();
    config.providers.tts = Some(crate::config::TtsProviders {
        local: Some(crate::config::LocalTtsConfig {
            enabled: true,
            voice: "am_echo".to_string(),
            engine: "kokoro".to_string(),
        }),
        ..Default::default()
    });
    let wizard = OnboardingWizard::from_config(&config);
    if crate::channels::voice::local_tts_available() {
        assert_eq!(
            wizard.tts_provider,
            TtsProvider::Kokoro,
            "engine = \"kokoro\" on disk must reopen the wizard on Kokoro, \
             not repaint Piper over it"
        );
    } else {
        // No python/venv on the machine: the availability reset owns the
        // answer, and it must cover Kokoro the same way it covers Piper.
        assert_eq!(wizard.tts_provider, TtsProvider::Off);
    }
}

/// An empty engine (the pre-Kokoro shape and the migration default) stays
/// Piper (#3283).
#[test]
fn from_config_keeps_piper_for_a_blank_engine() {
    let mut config = Config::default();
    config.providers.tts = Some(crate::config::TtsProviders {
        local: Some(crate::config::LocalTtsConfig {
            enabled: true,
            voice: "en_US-ryan-high".to_string(),
            engine: String::new(),
        }),
        ..Default::default()
    });
    let wizard = OnboardingWizard::from_config(&config);
    if crate::channels::voice::local_tts_available() {
        assert_eq!(wizard.tts_provider, TtsProvider::Local);
    } else {
        assert_eq!(wizard.tts_provider, TtsProvider::Off);
    }
}

#[test]
fn tts_mode_config_round_trip() {
    use crate::config::TtsMode;

    let json = serde_json::to_string(&TtsMode::Local).unwrap();
    assert_eq!(json, "\"local\"");

    let parsed: TtsMode = serde_json::from_str("\"api\"").unwrap();
    assert_eq!(parsed, TtsMode::Api);

    let parsed: TtsMode = serde_json::from_str("\"local\"").unwrap();
    assert_eq!(parsed, TtsMode::Local);
}

// ─── TuiEvent Piper variants ───────────────────────────────────────────────

#[test]
fn tui_event_piper_progress_variant_exists() {
    use crate::tui::events::TuiEvent;

    let event = TuiEvent::PiperDownloadProgress(0.75);
    match event {
        TuiEvent::PiperDownloadProgress(p) => assert!((p - 0.75).abs() < f64::EPSILON),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn tui_event_piper_complete_ok() {
    use crate::tui::events::TuiEvent;

    let event = TuiEvent::PiperDownloadComplete(Ok("ryan".to_string()));
    match event {
        TuiEvent::PiperDownloadComplete(Ok(id)) => assert_eq!(id, "ryan"),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn tui_event_piper_complete_err() {
    use crate::tui::events::TuiEvent;

    let event = TuiEvent::PiperDownloadComplete(Err("download failed".to_string()));
    match event {
        TuiEvent::PiperDownloadComplete(Err(msg)) => assert_eq!(msg, "download failed"),
        _ => panic!("wrong variant"),
    }
}

// ─── WizardAction enum ─────────────────────────────────────────────────────

#[test]
fn wizard_action_download_piper_voice_variant() {
    let action = WizardAction::DownloadPiperVoice;
    assert_eq!(action, WizardAction::DownloadPiperVoice);
    assert_ne!(action, WizardAction::None);
    assert_ne!(action, WizardAction::DownloadWhisperModel);
}

// ─── TTS render smoke tests ────────────────────────────────────────────────

#[test]
fn voice_render_tts_mode_shows_tts_section() {
    use ratatui::text::Line;

    let mut wizard = OnboardingWizard::new();
    wizard.voice_field = VoiceField::TtsModeSelect;
    wizard.tts_provider = TtsProvider::Off;
    let mut lines: Vec<Line<'static>> = Vec::new();
    crate::tui::onboarding::voice::render(&mut lines, &wizard);

    let text: String = lines
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("TTS") || text.contains("Text-to-Speech") || text.contains("tts"),
        "Should render TTS section"
    );
}

#[test]
fn voice_render_tts_local_voice_shows_voice_list() {
    use ratatui::text::Line;

    let mut wizard = OnboardingWizard::new();
    wizard.voice_field = VoiceField::TtsLocalVoiceSelect;
    wizard.tts_provider = TtsProvider::Local;
    let mut lines: Vec<Line<'static>> = Vec::new();
    crate::tui::onboarding::voice::render(&mut lines, &wizard);

    let text: String = lines
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("voice") || text.contains("Voice") || text.contains("local-tts"),
        "Should render voice selection or feature note"
    );
}

// ─── Rendering smoke test ───────────────────────────────────────────────────

#[test]
fn voice_render_produces_lines() {
    use ratatui::text::Line;

    let wizard = OnboardingWizard::new();
    let mut lines: Vec<Line<'static>> = Vec::new();
    crate::tui::onboarding::voice::render(&mut lines, &wizard);
    assert!(!lines.is_empty(), "voice render should produce lines");
}

#[test]
fn voice_render_api_mode_shows_groq_field() {
    use ratatui::text::Line;

    let mut wizard = OnboardingWizard::new();
    wizard.stt_provider = SttProvider::Groq; // API
    wizard.voice_field = VoiceField::GroqApiKey;
    let mut lines: Vec<Line<'static>> = Vec::new();
    crate::tui::onboarding::voice::render(&mut lines, &wizard);

    let text: String = lines
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("Groq Key"),
        "API mode should show Groq Key field"
    );
}

#[test]
fn voice_render_local_mode_shows_model_select() {
    use ratatui::text::Line;

    let mut wizard = OnboardingWizard::new();
    wizard.stt_provider = SttProvider::Local; // Local
    wizard.voice_field = VoiceField::LocalModelSelect;
    let mut lines: Vec<Line<'static>> = Vec::new();
    crate::tui::onboarding::voice::render(&mut lines, &wizard);

    let text: String = lines
        .iter()
        .map(|l| l.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("Select model size") || text.contains("local-stt"),
        "Local mode should show model selector or feature note"
    );
}

// ─── #1399: the chain is written with the flags ─────────────────────────────

fn chain(doc: &toml::Value, kind: &str) -> Vec<String> {
    doc.get("providers")
        .and_then(|p| p.get(kind))
        .and_then(|t| t.get("fallback_chain"))
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The reported bug: Local TTS was picked once, so the chain said
/// `["local"]` forever; switching to OpenAI enabled openai and disabled
/// local while the chain still led with local, and TTS died on next boot.
#[test]
fn switching_tts_from_local_to_openai_rewrites_the_chain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let opencrabs = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&opencrabs).expect("create .opencrabs");
    let config_path = opencrabs.join("config.toml");
    std::fs::write(
        &config_path,
        "[providers.tts]\nfallback_chain = [\"local\"]\n\n[providers.tts.local]\nenabled = true\n",
    )
    .expect("seed config");
    with_home_override(opencrabs, || {
        let mut wizard = OnboardingWizard::new();
        wizard.step = OnboardingStep::VoiceSetup;
        wizard.voice_field = VoiceField::Continue;
        wizard.tts_provider = TtsProvider::OpenAi;
        wizard.tts_api_voice = "echo".to_string();
        wizard.tts_api_key_input = "sk-typed-test-key".to_string();
        crate::tui::onboarding::voice::handle_key(&mut wizard, key(KeyCode::Enter));
        assert_eq!(
            wizard.step,
            OnboardingStep::ImageSetup,
            "{:?}",
            wizard.error_message
        );
    });
    let written = std::fs::read_to_string(&config_path).expect("config.toml");
    let doc: toml::Value = toml::from_str(&written).expect("valid toml");
    let tts = chain(&doc, "tts");
    assert_eq!(
        tts.first().map(String::as_str),
        Some("openai"),
        "chain must lead with the selection:\n{written}"
    );
    assert_eq!(
        doc["providers"]["tts"]["local"]["enabled"].as_bool(),
        Some(false),
        "local was switched off by the same write:\n{written}"
    );
    assert!(
        chain(&doc, "stt").is_empty(),
        "STT is Off, so its chain is empty:\n{written}"
    );
}
