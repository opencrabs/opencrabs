//! Tests for onboarding types — step numbering, titles, subtitles, provider info, channels.

use crate::tui::onboarding::{
    BrainField, CHANNEL_NAMES, HealthStatus, ImageField, OnboardingStep, PROVIDERS, VoiceField,
    WizardAction,
};

// ── OnboardingStep ──────────────────────────────────────────────

#[test]
fn step_numbers_are_sequential() {
    let steps = [
        OnboardingStep::ModeSelect,
        OnboardingStep::Workspace,
        OnboardingStep::ProviderAuth,
        OnboardingStep::Channels,
        OnboardingStep::VoiceSetup,
        OnboardingStep::ImageSetup,
        OnboardingStep::Daemon,
        OnboardingStep::HealthCheck,
        OnboardingStep::BrainSetup,
        OnboardingStep::Complete,
    ];
    for (i, step) in steps.iter().enumerate() {
        assert_eq!(step.number(), i + 1, "step {:?} has wrong number", step);
    }
}

#[test]
fn channel_sub_steps_share_number_4() {
    assert_eq!(OnboardingStep::TelegramSetup.number(), 4);
    assert_eq!(OnboardingStep::DiscordSetup.number(), 4);
    assert_eq!(OnboardingStep::WhatsAppSetup.number(), 4);
    assert_eq!(OnboardingStep::SlackSetup.number(), 4);
    assert_eq!(OnboardingStep::TrelloSetup.number(), 4);
}

#[test]
fn total_steps_is_9() {
    assert_eq!(OnboardingStep::total(), 9);
}

#[test]
fn all_steps_have_titles() {
    let steps = [
        OnboardingStep::ModeSelect,
        OnboardingStep::Workspace,
        OnboardingStep::ProviderAuth,
        OnboardingStep::Channels,
        OnboardingStep::TelegramSetup,
        OnboardingStep::DiscordSetup,
        OnboardingStep::WhatsAppSetup,
        OnboardingStep::SlackSetup,
        OnboardingStep::TrelloSetup,
        OnboardingStep::VoiceSetup,
        OnboardingStep::ImageSetup,
        OnboardingStep::Daemon,
        OnboardingStep::HealthCheck,
        OnboardingStep::BrainSetup,
        OnboardingStep::Complete,
    ];
    for step in &steps {
        assert!(!step.title().is_empty(), "{:?} has empty title", step);
        assert!(!step.subtitle().is_empty(), "{:?} has empty subtitle", step);
    }
}

// ── PROVIDERS ───────────────────────────────────────────────────

#[test]
fn provider_count_matches_expected() {
    assert_eq!(PROVIDERS.len(), 19);
}

#[test]
fn anthropic_is_first_provider() {
    assert_eq!(PROVIDERS[0].name, "Anthropic");
}

#[test]
fn custom_provider_is_last() {
    let last = PROVIDERS.last().expect("PROVIDERS must not be empty");
    assert_eq!(last.name, "Custom");
}

#[test]
fn all_providers_have_key_label_and_help() {
    // No-key providers route auth through their CLI binary or local server;
    // skip the key_label assertion for them. Filter by id, not by index, so
    // reordering PROVIDERS doesn't require bumping numeric literals.
    const NO_KEY_IDS: &[&str] = &[
        "claude-cli",
        "opencode-cli",
        "codex-cli",
        "command-code-cli",
        "opencode",
        "ollama",
        // Built-in: the install token is issued by the proxy, never typed.
        "opencrabs",
    ];

    for p in PROVIDERS.iter() {
        // The dynamic Custom entry has an empty id but does take a key.
        if !NO_KEY_IDS.contains(&p.id) {
            assert!(
                !p.key_label.is_empty(),
                "provider {} missing key_label",
                p.id
            );
        }
        assert!(
            !p.help_lines.is_empty(),
            "provider {} missing help_lines",
            p.id
        );
    }
}

// ── CHANNEL_NAMES ───────────────────────────────────────────────

#[test]
fn channel_count() {
    assert_eq!(CHANNEL_NAMES.len(), 5);
}

#[test]
fn first_three_channels() {
    assert_eq!(CHANNEL_NAMES[0].0, "Telegram");
    assert_eq!(CHANNEL_NAMES[1].0, "Discord");
    assert_eq!(CHANNEL_NAMES[2].0, "WhatsApp");
}

#[test]
fn all_channels_have_descriptions() {
    for (name, desc) in CHANNEL_NAMES {
        assert!(!desc.is_empty(), "Channel {} must have a description", name);
    }
}

// TEMPLATE_FILES and EXISTING_KEY_SENTINEL are pub(super) — tested in onboarding::tests

// ── WizardAction enum ───────────────────────────────────────────

#[test]
fn wizard_action_eq() {
    assert_eq!(WizardAction::None, WizardAction::None);
    assert_ne!(WizardAction::None, WizardAction::Complete);
    assert_eq!(WizardAction::GenerateBrain, WizardAction::GenerateBrain);
}

// ── HealthStatus enum ───────────────────────────────────────────

#[test]
fn health_status_eq() {
    assert_eq!(HealthStatus::Pending, HealthStatus::Pending);
    assert_eq!(HealthStatus::Pass, HealthStatus::Pass);
    assert_ne!(HealthStatus::Pending, HealthStatus::Pass);
    assert_eq!(
        HealthStatus::Fail("err".to_string()),
        HealthStatus::Fail("err".to_string())
    );
}

// ── Enum field variants ─────────────────────────────────────────

#[test]
fn voice_field_variants() {
    let fields = [
        VoiceField::SttModeSelect,
        VoiceField::GroqApiKey,
        VoiceField::LocalModelSelect,
        VoiceField::TtsModeSelect,
        VoiceField::TtsLocalVoiceSelect,
    ];
    // Just ensure they're all distinct
    for (i, a) in fields.iter().enumerate() {
        for (j, b) in fields.iter().enumerate() {
            if i != j {
                assert_ne!(a, b);
            }
        }
    }
}

#[test]
fn image_field_variants() {
    assert_ne!(ImageField::VisionToggle, ImageField::GenerationToggle);
    assert_ne!(ImageField::GenerationToggle, ImageField::GenerationModel);
    assert_ne!(ImageField::GenerationModel, ImageField::ApiKey);
}

#[test]
fn brain_field_variants() {
    assert_ne!(BrainField::AboutMe, BrainField::AboutAgent);
}

#[test]
fn quick_flow_numbering_is_consecutive_six_steps() {
    // QuickStart skips Channels/Voice/Image, so its progress dots use their own
    // 6-step sequence (no 3→7 jump like the full numbering).
    assert_eq!(OnboardingStep::quick_total(), 6);
    assert_eq!(OnboardingStep::ModeSelect.quick_number(), 1);
    assert_eq!(OnboardingStep::Workspace.quick_number(), 2);
    assert_eq!(OnboardingStep::ProviderAuth.quick_number(), 3);
    assert_eq!(OnboardingStep::Daemon.quick_number(), 4);
    assert_eq!(OnboardingStep::HealthCheck.quick_number(), 5);
    assert_eq!(OnboardingStep::BrainSetup.quick_number(), 6);
    // Full (Advanced) numbering is unchanged: 9 steps, Daemon is 7.
    assert_eq!(OnboardingStep::total(), 9);
    assert_eq!(OnboardingStep::Daemon.number(), 7);
}
