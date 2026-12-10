//! The chat receipt names the engines the dispatcher will run (#3359).

use std::sync::Arc;

use crate::brain::agent::service::AgentService;
use crate::brain::provider::Provider;
use crate::config::{Config, profile::with_home_override};
use crate::db::Database;
use crate::services::ServiceContext;
use crate::tui::app::App;
use crate::tui::onboarding::voice_summary::active_voice_summary;

fn summary(toml: &str) -> String {
    let config: Config = toml::from_str(toml).expect("voice config parses");
    active_voice_summary(&config)
}

async fn app_with_session() -> App {
    let db = Database::connect_in_memory()
        .await
        .expect("in-memory database");
    db.run_migrations().await.expect("database migrations");
    let context = ServiceContext::new(db.pool().clone());
    let provider: Arc<dyn Provider> = Arc::new(crate::tests::agent_service_mocks::MockProvider);
    let service = Arc::new(AgentService::new_for_test(provider, context.clone()).await);
    #[cfg(feature = "whatsapp")]
    let app = App::new(
        service,
        context,
        Arc::new(crate::channels::whatsapp::WhatsAppState::new()),
    );
    #[cfg(not(feature = "whatsapp"))]
    let app = App::new(service, context);
    let mut app = app;
    app.pane_manager = crate::tui::pane::PaneManager::new();
    let session = app
        .session_service
        .create_session(Some("voice confirmation".into()))
        .await
        .expect("test session");
    app.current_session = Some(session);
    app
}

fn voice_home() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().expect("temporary home");
    let home = temp.path().join(".opencrabs");
    std::fs::create_dir_all(&home).expect("config home");
    (temp, home)
}

#[tokio::test]
async fn tui_confirmation_reads_saved_selections_and_survives_welcome() {
    let mut app = app_with_session().await;
    let (_temp, home) = voice_home();
    std::fs::write(
        home.join("config.toml"),
        r#"
[providers.stt.local]
enabled = true
model = "local-base"
[providers.tts.local]
enabled = true
voice = "ryan"
"#,
    )
    .expect("saved voice config");

    with_home_override(home, || {
        app.push_voice_setup_confirmation();
        let receipt = app.messages.last().expect("voice receipt").clone();
        assert_eq!(
            receipt.content,
            "Voice active: STT: Whisper (local-base) | TTS: Piper TTS (voice ryan)"
        );
    });

    app.send_onboarding_welcome(true, crate::tui::onboarding::WizardMode::QuickStart)
        .await;
    assert!(
        app.messages.iter().any(|message| message.content
            == "Voice active: STT: Whisper (local-base) | TTS: Piper TTS (voice ryan)"),
        "the welcome turn must not erase the voice receipt"
    );
}

#[tokio::test]
async fn tui_unreadable_saved_config_reports_an_actionable_error() {
    let mut app = app_with_session().await;
    let (_temp, home) = voice_home();
    std::fs::create_dir(home.join("config.toml")).expect("unreadable config path");

    with_home_override(home, || {
        app.push_voice_setup_confirmation();
        let receipt = &app.messages.last().expect("voice error").content;
        assert!(receipt.contains("could not be confirmed"), "{receipt}");
        assert!(receipt.contains("Reopen /voice"), "{receipt}");
        assert!(
            !receipt.contains("Voice active:"),
            "no guessed route: {receipt}"
        );
    });
}

#[test]
fn local_whisper_and_piper_name_their_model_and_voice() {
    let line = summary(
        r#"
[providers.stt.local]
enabled = true
model = "local-base"
[providers.tts.local]
enabled = true
voice = "ryan"
"#,
    );
    assert_eq!(
        line,
        "Voice active: STT: Whisper (local-base) | TTS: Piper TTS (voice ryan)"
    );
}

#[test]
fn kokoro_selection_names_kokoro_not_piper() {
    let line = summary(
        r#"
[providers.tts.local]
enabled = true
engine = "kokoro"
voice = "echo"
"#,
    );
    assert_eq!(
        line,
        "Voice active: STT: Off | TTS: Kokoro TTS (voice echo)"
    );
}

#[test]
fn remote_selections_name_engine_model_and_voice() {
    let line = summary(
        r#"
[providers.stt.openai_compatible]
enabled = true
base_url = "http://localhost:1234"
model = "whisper-test"
api_key = "stt-test-key"
[providers.tts.openai]
enabled = true
model = "gpt-4o-mini-tts"
voice = "echo"
api_key = "tts-test-key"
"#,
    );
    assert_eq!(
        line,
        "Voice active: STT: OpenAI-compatible STT (whisper-test) | TTS: OpenAI TTS (gpt-4o-mini-tts, voice echo)"
    );
    assert!(
        !line.contains("test-key"),
        "the receipt never exposes a key"
    );
}

#[test]
fn compatible_tts_names_its_model_and_voice() {
    let line = summary(
        r#"
[providers.tts.openai_compatible]
enabled = true
base_url = "http://localhost:1234"
model = "speech-test"
voice = "echo"
api_key = "tts-test-key"
"#,
    );
    assert_eq!(
        line,
        "Voice active: STT: Off | TTS: OpenAI-compatible TTS (speech-test, voice echo)"
    );
}

#[test]
fn voicebox_names_its_engine_and_profile() {
    let line = summary(
        r#"
[providers.stt.voicebox]
enabled = true
[providers.tts.voicebox]
enabled = true
profile_id = "profile-1"
engine = "qwen"
"#,
    );
    assert_eq!(
        line,
        "Voice active: STT: Voicebox | TTS: Voicebox TTS (engine qwen, profile profile-1)"
    );
}

#[test]
fn an_explicit_chain_names_the_engine_that_runs_first() {
    let line = summary(
        r#"
[providers.stt]
fallback_chain = ["groq"]
[providers.stt.voicebox]
enabled = true
[providers.stt.groq]
enabled = true
api_key = "groq-test-key"
[providers.tts]
fallback_chain = ["openai"]
[providers.tts.voicebox]
enabled = true
profile_id = "profile-1"
engine = "qwen"
[providers.tts.openai]
enabled = true
model = "gpt-4o-mini-tts"
voice = "echo"
api_key = "openai-test-key"
"#,
    );
    assert_eq!(
        line,
        "Voice active: STT: Groq Whisper (whisper-large-v3-turbo) | TTS: OpenAI TTS (gpt-4o-mini-tts, voice echo)"
    );
}

#[test]
fn disabled_voice_is_explicitly_off() {
    let line = summary(
        r#"
[providers.stt.local]
enabled = false
[providers.tts.local]
enabled = false
voice = "ryan"
"#,
    );
    assert_eq!(line, "Voice active: STT: Off | TTS: Off");
}
