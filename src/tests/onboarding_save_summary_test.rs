//! Save-review summary tests (#3432).
//!
//! The final Enter used to run `apply_config` sight-unseen: the voice sweep
//! rewrites every engine's enabled flag from wizard state, so a wrong seed
//! became an unreviewed overwrite of a working voice config. The review
//! dialog and the terminal's Complete screen both render
//! `pending_save_summary` / `pending_voice_summary`, and those previews must
//! match what the write actually does: sections come from the same
//! `write_scope` flags `apply_config` uses, and the voice rows come from the
//! same fields the sweep reads. These tests pin that contract.

use crate::tui::onboarding::{OnboardingStep, OnboardingWizard, SttProvider, TtsProvider};

const SWEEP_NOTE: &str = "the sweep rewrites every engine's enabled flag from this selection";

fn voice_step_wizard() -> OnboardingWizard {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::VoiceSetup;
    wizard.quick_jump = true;
    wizard.voice_step_touched = true;
    wizard
}

/// A quick-jump voice save touches the voice section only, and its TTS row
/// must name the fields the write will leave on disk.
#[test]
fn a_quick_jump_voice_save_previews_only_the_voice_section() {
    let mut wizard = voice_step_wizard();
    wizard.tts_provider = TtsProvider::Voicebox;
    wizard.tts_voicebox_base_url = "http://127.0.0.1:8012".to_string();
    wizard.tts_voicebox_profile_id = "am_echo".to_string();
    wizard.tts_voicebox_engine = "kokoro".to_string();

    let lines = wizard.pending_save_summary();
    assert!(
        !lines.is_empty(),
        "a touched voice step always previews something"
    );
    assert!(
        lines.iter().any(|l| l.contains(SWEEP_NOTE)),
        "the flag rewrite is the part that ate a working config"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("TTS:")
            && l.contains("voicebox")
            && l.contains("http://127.0.0.1:8012")
            && l.contains("am_echo")
            && l.contains("kokoro")),
        "the TTS row names the endpoint, profile and engine the write saves: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("STT:")),
        "the STT row is previewed even when untouched: the sweep writes its flag too"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("provider:")),
        "a quick jump from the voice step must not claim a provider write"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("channels:")),
        "a quick jump from the voice step must not claim a channel write"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("image:")),
        "a quick jump from the voice step must not claim an image write"
    );
}

/// A full-flow finish that never touched voice preserves the on-disk voice
/// flags (#1233), so the preview must not invent a voice write.
#[test]
fn a_full_flow_finish_previews_every_section_it_writes() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::Complete;
    wizard.quick_jump = false;

    let lines = wizard.pending_save_summary();
    assert!(
        lines.iter().any(|l| l.starts_with("provider:")),
        "a full-flow finish writes the provider section"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("channels:")),
        "a full-flow finish writes the channel section"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("image:")),
        "a full-flow finish writes the image section"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("STT:")),
        "voice untouched: the preview must not claim a voice write"
    );
}

/// Groq with no key saves disabled: the write computes
/// `groq.enabled = selected && key_exists`, so the preview has to say so
/// instead of letting a keyless pick look like a working save.
#[test]
fn groq_selected_without_a_key_previews_a_disabled_save() {
    let mut wizard = voice_step_wizard();
    wizard.stt_provider = SttProvider::Groq;

    let lines = wizard.pending_voice_summary();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("STT:") && l.contains("no key") && l.contains("disabled")),
        "a keyless Groq pick must say it saves disabled: {lines:?}"
    );
}

/// Engines left Off say so plainly: the sweep still writes their flag.
#[test]
fn off_engines_are_previewed_as_off() {
    let mut wizard = voice_step_wizard();
    wizard.stt_provider = SttProvider::Off;
    wizard.tts_provider = TtsProvider::Off;

    let lines = wizard.pending_voice_summary();
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("STT:") && l.ends_with("off")),
        "STT off is a fact the dialog states: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("TTS:") && l.ends_with("off")),
        "TTS off is a fact the dialog states: {lines:?}"
    );
}

/// `will_write_voice` mirrors the write scope, and the terminal Complete
/// screen uses it to decide whether the sweep preview belongs there.
#[test]
fn will_write_voice_follows_the_write_scope_flags() {
    let mut wizard = OnboardingWizard::new();
    wizard.step = OnboardingStep::Complete;
    wizard.quick_jump = false;
    assert!(
        !wizard.will_write_voice(),
        "untouched voice: the Complete screen shows no sweep"
    );

    wizard.voice_step_touched = true;
    assert!(
        wizard.will_write_voice(),
        "a run that touched voice previews the sweep"
    );
}
