//! A reopened wizard carries the voice config it is about to overwrite.
//!
//! `apply_config` writes `providers.stt.*.enabled` and `providers.tts.*.enabled`
//! from wizard state on every full save, and those fields hold plain values,
//! not "untouched" markers: a wizard built by `new()` reports
//! `SttProvider::Off` because that is the struct default, not because the user
//! chose it. `resumed()` used to build on `new()`, so reopening the wizard and
//! leaving it wrote `enabled = false` over working STT and TTS config. The
//! symptom was voice notes that worked right after setup and were disabled
//! again the next time the wizard was opened.
//!
//! Which engine is ACTIVE is the runtime resolver's answer
//! (`channels::voice::service::active_primary_stt` / `active_primary_tts`),
//! not a private ladder (#3431): the step and the dispatcher must agree. A
//! resolver configured check needs the credentials the dispatcher would use,
//! so an enabled block with no key is not the active pick, and every block's
//! saved values still populate the step's fields.

use crate::config::types::VoiceboxTtsConfig;
use crate::config::{Config, ProviderConfig, SttProviders, TtsProviders};
use crate::tui::onboarding::{OnboardingWizard, SttProvider, TtsProvider};

fn provider(enabled: bool, with_key: bool) -> ProviderConfig {
    ProviderConfig {
        enabled,
        api_key: with_key.then(|| "test-key".to_string()),
        ..Default::default()
    }
}

fn config_with_voice(stt_groq: bool, tts_openai: bool) -> Config {
    let mut config = Config::default();
    config.providers.stt = Some(SttProviders {
        groq: Some(provider(stt_groq, stt_groq)),
        ..Default::default()
    });
    config.providers.tts = Some(TtsProviders {
        openai: Some(provider(tts_openai, tts_openai)),
        ..Default::default()
    });
    config
}

fn config_with_voicebox_tts(enabled: bool) -> Config {
    let mut config = Config::default();
    config.providers.tts = Some(TtsProviders {
        voicebox: Some(VoiceboxTtsConfig {
            enabled,
            base_url: "http://127.0.0.1:8012".to_string(),
            profile_id: "am_echo".to_string(),
            engine: "kokoro".to_string(),
        }),
        ..Default::default()
    });
    config
}

#[test]
fn a_fresh_wizard_reports_voice_as_off() {
    // Not a bug on its own — it is the correct default for a first run. It is
    // only destructive when a wizard in this state reaches a save, which is
    // what building `resumed()` on it used to do.
    let wizard = OnboardingWizard::new();
    assert_eq!(wizard.stt_provider, SttProvider::Off);
    assert_eq!(wizard.tts_provider, TtsProvider::Off);
}

#[test]
fn seeding_from_config_preserves_enabled_voice_providers() {
    let wizard = OnboardingWizard::from_config(&config_with_voice(true, true));
    assert_eq!(
        wizard.stt_provider,
        SttProvider::Groq,
        "an enabled STT provider must survive reopening the wizard"
    );
    assert_eq!(
        wizard.tts_provider,
        TtsProvider::OpenAi,
        "an enabled TTS provider must survive reopening the wizard"
    );
}

#[test]
fn seeding_from_config_keeps_disabled_voice_off() {
    // The other direction has to hold too, or reopening the wizard would
    // silently turn voice on for someone who never asked for it.
    let wizard = OnboardingWizard::from_config(&config_with_voice(false, false));
    assert_eq!(wizard.stt_provider, SttProvider::Off);
    assert_eq!(wizard.tts_provider, TtsProvider::Off);
}

#[test]
fn enabled_without_a_key_is_not_the_active_pick() {
    // The dispatcher never routes to a provider whose key is missing, so the
    // step must not present it as active either. The saved block still
    // populates the step's fields below.
    let mut config = Config::default();
    config.providers.stt = Some(SttProviders {
        groq: Some(provider(true, false)),
        ..Default::default()
    });
    config.providers.tts = Some(TtsProviders {
        openai: Some(provider(true, false)),
        ..Default::default()
    });
    let wizard = OnboardingWizard::from_config(&config);
    assert_eq!(wizard.stt_provider, SttProvider::Off);
    assert_eq!(wizard.tts_provider, TtsProvider::Off);
    assert!(!wizard.tts_enabled);
}

#[test]
fn saved_but_disabled_voicebox_tts_still_populates_fields() {
    // The block exists on disk with its endpoint, profile and engine, but the
    // engine is not active. Selecting Voicebox in the step used to show empty
    // rows because the old seed only ran inside the `enabled` arm (#3431).
    let wizard = OnboardingWizard::from_config(&config_with_voicebox_tts(false));
    assert_eq!(wizard.tts_voicebox_base_url, "http://127.0.0.1:8012");
    assert_eq!(wizard.tts_voicebox_profile_id, "am_echo");
    assert_eq!(wizard.tts_voicebox_engine, "kokoro");
    assert_eq!(wizard.tts_provider, TtsProvider::Off);
}

#[test]
fn enabled_voicebox_tts_is_the_active_pick() {
    let wizard = OnboardingWizard::from_config(&config_with_voicebox_tts(true));
    assert_eq!(wizard.tts_provider, TtsProvider::Voicebox);
    assert!(wizard.tts_enabled);
    assert_eq!(wizard.tts_voicebox_base_url, "http://127.0.0.1:8012");
}
