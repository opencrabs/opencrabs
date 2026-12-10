//! Regression coverage for voice selections in the onboarding health step.

use crate::config::profile::with_home_override;
use crate::tui::onboarding::{HealthStatus, OnboardingWizard, SttProvider, TtsProvider};

fn in_temp_home(f: impl FnOnce()) {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&home).expect("create temporary home");
    with_home_override(home, f);
}

fn clean_wizard() -> OnboardingWizard {
    let mut wizard = OnboardingWizard::new();
    wizard.ps.selected_provider = 0;
    wizard.ps.api_key_input = "test-chat-key".into();
    wizard.ps.base_url.clear();
    for (_, enabled) in &mut wizard.channel_toggles {
        *enabled = false;
    }
    wizard.image_vision_enabled = false;
    wizard.image_generation_enabled = false;
    wizard.stt_provider = SttProvider::Off;
    wizard.tts_provider = TtsProvider::Off;
    wizard.tts_enabled = false;
    wizard
}

fn voice_status<'a>(wizard: &'a OnboardingWizard, label: &str) -> &'a HealthStatus {
    &wizard
        .health_results
        .iter()
        .find(|(name, _)| name == label)
        .unwrap_or_else(|| panic!("missing health row {label}"))
        .1
}

fn wait_for_health(wizard: &mut OnboardingWizard) {
    wizard.start_health_check();
    for _ in 0..500 {
        wizard.tick_health_check();
        if wizard.health_complete {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("voice health checks did not finish");
}

#[test]
fn disabled_voice_adds_no_voice_rows_and_can_pass() {
    in_temp_home(|| {
        let mut wizard = clean_wizard();
        wait_for_health(&mut wizard);
        assert!(wizard.health_complete);
        assert!(wizard.all_health_passed(), "{:?}", wizard.health_results);
        assert!(
            wizard
                .health_results
                .iter()
                .all(|(name, _)| !name.starts_with("STT:") && !name.starts_with("TTS:"))
        );
    });
}

#[test]
fn valid_enabled_groq_and_openai_voice_selections_pass() {
    in_temp_home(|| {
        let mut wizard = clean_wizard();
        wizard.stt_provider = SttProvider::Groq;
        wizard.groq_api_key_input = "test-groq-key".into();
        wizard.tts_provider = TtsProvider::OpenAi;
        wizard.tts_enabled = true;
        wizard.tts_api_voice = "alloy".into();
        wizard.tts_api_key_input = "test-openai-key".into();

        wait_for_health(&mut wizard);

        assert_eq!(
            voice_status(&wizard, "STT: Groq Whisper"),
            &HealthStatus::Pass
        );
        assert_eq!(voice_status(&wizard, "TTS: OpenAI"), &HealthStatus::Pass);
        assert!(wizard.all_health_passed(), "{:?}", wizard.health_results);
    });
}

#[test]
fn invalid_enabled_local_whisper_selection_cannot_pass() {
    in_temp_home(|| {
        let mut wizard = clean_wizard();
        wizard.stt_provider = SttProvider::Local;
        // A stale true flag must not decide readiness. An invalid index is
        // deterministic on machines that do and do not have a model cached.
        wizard.selected_local_stt_model = usize::MAX;
        wizard.stt_model_downloaded = true;

        wait_for_health(&mut wizard);

        let status = voice_status(&wizard, "STT: local Whisper");
        assert!(matches!(status, HealthStatus::Fail(_)), "{status:?}");
        assert!(!wizard.all_health_passed());
    });
}

#[test]
fn invalid_enabled_local_tts_selection_cannot_pass() {
    in_temp_home(|| {
        let mut wizard = clean_wizard();
        wizard.tts_provider = TtsProvider::Local;
        wizard.tts_enabled = true;
        wizard.selected_tts_voice = usize::MAX;
        wizard.tts_voice_downloaded = true;

        wait_for_health(&mut wizard);

        assert!(matches!(
            voice_status(&wizard, "TTS: Piper"),
            HealthStatus::Fail(_)
        ));
        assert!(!wizard.all_health_passed());

        #[cfg(feature = "local-tts")]
        {
            wizard.tts_provider = TtsProvider::Kokoro;
            wizard.selected_tts_voice = 0;
            wait_for_health(&mut wizard);
            assert!(matches!(
                voice_status(&wizard, "TTS: Kokoro"),
                HealthStatus::Fail(error) if error.contains("invalid")
            ));
            assert!(!wizard.all_health_passed());
        }
    });
}

#[test]
fn missing_voicebox_settings_fail_before_network_access() {
    in_temp_home(|| {
        let mut wizard = clean_wizard();
        wizard.stt_provider = SttProvider::Voicebox;
        wizard.stt_voicebox_base_url = "not a URL".into();
        wizard.tts_provider = TtsProvider::Voicebox;
        wizard.tts_enabled = true;
        wizard.tts_voicebox_base_url = "http://127.0.0.1:1".into();
        wizard.tts_voicebox_profile_id.clear();
        wizard.tts_voicebox_engine.clear();

        wait_for_health(&mut wizard);

        assert!(matches!(
            voice_status(&wizard, "STT: Voicebox"),
            HealthStatus::Fail(error) if error.contains("invalid")
        ));
        assert!(matches!(
            voice_status(&wizard, "TTS: Voicebox"),
            HealthStatus::Fail(error) if error.contains("profile id")
        ));
        assert!(!wizard.all_health_passed());
    });
}

#[test]
fn openai_compatible_voice_checks_require_fields_but_allow_keyless_urls() {
    in_temp_home(|| {
        let mut wizard = clean_wizard();
        wizard.stt_provider = SttProvider::OpenAiCompatible;
        wizard.stt_openai_compat_base_url = "http://localhost:11434".into();
        wizard.stt_openai_compat_model = "whisper-1".into();
        wizard.stt_openai_compat_key_input.clear();
        wizard.tts_provider = TtsProvider::OpenAiCompatible;
        wizard.tts_enabled = true;
        wizard.tts_openai_compat_base_url = "http://localhost:11434".into();
        wizard.tts_openai_compat_model = "tts-1".into();
        wizard.tts_openai_compat_voice = "alloy".into();
        wizard.tts_openai_compat_key_input.clear();

        wait_for_health(&mut wizard);

        assert_eq!(
            voice_status(&wizard, "STT: OpenAI-compatible"),
            &HealthStatus::Pass
        );
        assert_eq!(
            voice_status(&wizard, "TTS: OpenAI-compatible"),
            &HealthStatus::Pass
        );
        assert!(wizard.all_health_passed(), "{:?}", wizard.health_results);

        wizard.stt_openai_compat_model.clear();
        wizard.tts_openai_compat_voice.clear();
        wait_for_health(&mut wizard);
        assert!(matches!(
            voice_status(&wizard, "STT: OpenAI-compatible"),
            HealthStatus::Fail(error) if error.contains("model")
        ));
        assert!(matches!(
            voice_status(&wizard, "TTS: OpenAI-compatible"),
            HealthStatus::Fail(error) if error.contains("voice")
        ));
        assert!(!wizard.all_health_passed());
    });
}

#[test]
fn voicebox_health_runs_real_stt_and_tts_probes_without_playback() {
    in_temp_home(|| {
        let mut server = mockito::Server::new();
        let _root = server.mock("GET", "/").with_status(200).create();
        let transcribe = server
            .mock("POST", "/transcribe")
            .match_body(mockito::Matcher::Regex(
                r#"(?is)filename="voice\.wav".*audio/wav.*RIFF"#.into(),
            ))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(r#"{"text":""}"#)
            .create();
        let generate = server
            .mock("POST", "/generate")
            .match_body(mockito::Matcher::Json(serde_json::json!({
                "profile_id": "voice-1",
                "text": "Voicebox readiness check.",
                "engine": "qwen"
            })))
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(
                serde_json::json!({
                    "id": "health-1",
                    "status": "completed",
                    "audio_path": "/audio/health-1.wav",
                    "duration": 0.1
                })
                .to_string(),
            )
            .create();
        let audio = server
            .mock("GET", "/audio/health-1.wav")
            .with_status(200)
            .with_body(b"RIFF-health-audio".to_vec())
            .create();

        let mut wizard = clean_wizard();
        wizard.stt_provider = SttProvider::Voicebox;
        wizard.stt_voicebox_base_url = server.url();
        wizard.tts_provider = TtsProvider::Voicebox;
        wizard.tts_enabled = true;
        wizard.tts_voicebox_base_url = server.url();
        wizard.tts_voicebox_profile_id = "voice-1".into();
        wizard.tts_voicebox_engine = "qwen".into();

        wizard.start_health_check();
        wizard.tick_health_check();
        assert!(!wizard.health_complete);
        assert_eq!(
            voice_status(&wizard, "STT: Voicebox"),
            &HealthStatus::Running
        );
        assert_eq!(
            voice_status(&wizard, "TTS: Voicebox"),
            &HealthStatus::Running
        );
        for _ in 0..500 {
            wizard.tick_health_check();
            if wizard.health_complete {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(wizard.health_complete, "{:?}", wizard.health_results);
        assert_eq!(voice_status(&wizard, "STT: Voicebox"), &HealthStatus::Pass);
        assert_eq!(voice_status(&wizard, "TTS: Voicebox"), &HealthStatus::Pass);
        assert!(wizard.all_health_passed(), "{:?}", wizard.health_results);
        transcribe.assert();
        generate.assert();
        audio.assert();
    });
}

#[test]
fn voicebox_model_errors_are_health_failures_not_all_passed() {
    in_temp_home(|| {
        let mut server = mockito::Server::new();
        let _root = server.mock("GET", "/").with_status(200).create();
        let _transcribe = server
            .mock("POST", "/transcribe")
            .with_status(500)
            .with_body(r#"{"error":"STT model not loaded"}"#)
            .create();
        let _generate = server
            .mock("POST", "/generate")
            .with_status(500)
            .with_body("TTS profile unavailable")
            .create();

        let mut wizard = clean_wizard();
        wizard.stt_provider = SttProvider::Voicebox;
        wizard.stt_voicebox_base_url = server.url();
        wizard.tts_provider = TtsProvider::Voicebox;
        wizard.tts_enabled = true;
        wizard.tts_voicebox_base_url = server.url();
        wizard.tts_voicebox_profile_id = "missing".into();
        wizard.tts_voicebox_engine = "qwen".into();

        wait_for_health(&mut wizard);

        assert!(matches!(
            voice_status(&wizard, "STT: Voicebox"),
            HealthStatus::Fail(error) if error.contains("STT model not loaded")
        ));
        assert!(matches!(
            voice_status(&wizard, "TTS: Voicebox"),
            HealthStatus::Fail(error) if error.contains("TTS profile unavailable")
        ));
        assert!(!wizard.all_health_passed());
    });
}
