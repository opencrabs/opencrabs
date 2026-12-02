//! The channel step and the wizard pane, laid out the way the window lays
//! them out (#3262, #3263).
//!
//! The channel step used to stack every enabled channel's fields under rows
//! all called "bot token". The wizard body used to paint at the pane's full
//! width, putting its labels against the left edge with an empty half window
//! beside them.

use crate::onboard::Onboard;
use opencrabs::config::profile::with_home_override;
use opencrabs::tui::onboarding::OnboardingStep;

/// A throwaway home: the wizard reads the live config on construction, and a
/// test must never see or touch it.
fn home() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp home")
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

/// The wizard's body is centred inside a readable measure with padding of its
/// own, and the voice step's sections stand no further apart than any other
/// step's rows (#3262). Painted edge to edge, every step ran the whole width
/// of the pane with its labels against the left edge.
#[test]
fn the_wizard_body_is_centred_and_the_voice_sections_sit_within_it() {
    const RENDER: &str = include_str!("../dashboard_render.rs");
    let body = RENDER
        .split(".id(\"onboard-body\")")
        .nth(1)
        .and_then(|rest| rest.split("footer.into_any_element()").next())
        .expect("the wizard paints a body");
    assert!(
        body.contains(".max_w(px(") && body.contains(".mx_auto()"),
        "the body is centred inside a readable measure, not stretched: {body}"
    );
    assert!(
        body.contains(".px_4()") && body.contains(".py_3()"),
        "the body keeps its own padding inside the measure: {body}"
    );

    let voice = RENDER
        .split("OnboardingStep::VoiceSetup")
        .nth(1)
        .and_then(|rest| rest.split("OnboardingStep::ImageSetup").next())
        .expect("the voice step paints its own block");
    for wider in ["gap_4", "gap_5", "gap_6", "gap_8"] {
        assert!(
            !voice.contains(wider),
            "the voice step must not stand its sections `{wider}` apart; \
             the rest of the wizard keeps to gap_3 or less"
        );
    }
}
