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

/// The wizard wears the window's modal card: the shared radius, ring and glass
/// fill, centred in a readable measure, with the step scrolling between a fixed
/// header and footer (#3262). Painted edge to edge, every step ran the whole
/// width of the pane with its labels against the left edge, and the bare pane
/// matched none of the chrome the `/models` card has.
#[test]
fn the_wizard_wears_the_modal_card_and_the_voice_sections_stay_close() {
    const RENDER: &str = include_str!("../dashboard_render.rs");
    let card = RENDER
        .split(".id(\"onboard-card\")")
        .nth(1)
        .and_then(|rest| rest.split(".child(rail)").next())
        .expect("the wizard paints a card");
    assert!(
        card.contains(".rounded(px(CARD_RADIUS))")
            && card.contains(".border_color(modal_shell::ring())")
            && card.contains(".bg(glass_fill(shown.panel))"),
        "the card wears the same chrome as the window's modals: {card}"
    );
    assert!(
        card.contains(".max_w(px(") && card.contains(".mx_auto()"),
        "the card is centred inside a readable measure, not stretched: {card}"
    );
    assert!(
        card.contains(".id(\"onboard-scroll\")") && card.contains(".overflow_y_scroll()"),
        "the step scrolls inside the card, under its own header: {card}"
    );
    assert!(
        RENDER.contains("Screen::Onboard => right.child(middle),"),
        "the card already carries the footer, so the shell must not stack another"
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

/// Enabled is a persistent brand-cyan pick, while the keyboard caret follows
/// the live theme accent (#3389). Every provider, model and voice row keeps
/// that distinction in its border, wash and selection dot, including when the
/// caret is somewhere else.
#[test]
fn enabled_voice_choices_are_cyan_and_focus_follows_the_accent() {
    const RENDER: &str = include_str!("../dashboard_render.rs");
    let voice = RENDER
        .split("if ob.step() == onboard::OnboardingStep::VoiceSetup")
        .nth(1)
        .and_then(|rest| rest.split("for note in ob.voice_notes()").next())
        .expect("the voice step paints provider and voice rows");

    for (id, picked) in [
        ("onboard-stt-{label}", "here"),
        ("onboard-stt-model-{}", "picked"),
        ("onboard-tts-{label}", "here"),
        ("onboard-voice-{index}", "vhere"),
    ] {
        let row = voice
            .split(id)
            .nth(1)
            .and_then(|rest| rest.split(".on_click").next())
            .expect("the voice choice row paints its own style");
        assert!(
            row.contains(&format!(".border_color(rgb(if {picked} {{"))
                && row.contains("shown.teal"),
            "the enabled pick keeps its cyan border even under focus on {id}: {row}"
        );
        let focus = if picked == "vhere" {
            "vfocused"
        } else {
            "focused"
        };
        assert!(
            row.contains(&format!("}} else if {focus} {{")) && row.contains("shown.accent"),
            "the keyboard caret follows the live theme accent on {id}: {row}"
        );
        assert!(
            row.matches("shown.teal").count() >= 2
                && row.contains("rgba((shown.teal << 8) | 0x24)"),
            "the enabled border or dot and its wash are cyan on {id}: {row}"
        );
    }
}

/// The two section summaries are cards, not floating lines. Their active
/// border, marker and title follow the same live accent as the row caret, and
/// the active wash uses the accent-derived selection color (#3389).
#[test]
fn voice_sections_are_structured_cards_with_accent_selection() {
    const RENDER: &str = include_str!("../dashboard_render.rs");
    let sections = RENDER
        .split("onboard-voice-section-{index}")
        .nth(1)
        .and_then(|rest| rest.split(".on_click").next())
        .expect("the voice section card paints its own style");

    for structure in [".w_full()", ".px_3()", ".py_2()", ".border_1()"] {
        assert!(
            sections.contains(structure),
            "the section card keeps its {structure} structure: {sections}"
        );
    }
    assert!(
        sections.contains(".border_color(rgb(if here {")
            && sections.contains("shown.accent")
            && sections.contains("shown.track"),
        "the active section wears the live accent and the inactive one stays quiet: {sections}"
    );
    assert!(
        sections.contains(".bg(rgb(if here { shown.selection } else { shown.panel }))")
            && sections.matches("shown.accent").count() >= 3,
        "the selected border, marker and title share the accent and its wash: {sections}"
    );
}

/// The section rail holds text, so its width is rem-derived like the labels
/// inside it (#3546). A fixed 190px rail stayed put while the zoom grew the
/// card titles and the provider summary, wrapping them into a sliver beside
/// option rows that had room to spare.
#[test]
fn the_voice_section_rail_scales_with_zoom() {
    const RENDER: &str = include_str!("../dashboard_render.rs");
    let sections = RENDER
        .split("let mut sections = div()")
        .nth(1)
        .and_then(|rest| rest.split("for (index, title) in").next())
        .expect("the voice step lays out its section rail");
    assert!(
        sections.contains("picker_layout.onboarding_section_rail_width"),
        "the rail takes its width from the zoom-aware layout: {sections}"
    );
    assert!(
        !sections.contains("w(px(190.0))"),
        "a fixed pixel rail wraps its own labels at high zoom: {sections}"
    );
    assert!(
        sections.contains(".w_full()"),
        "a narrow window still stacks the sections at full width: {sections}"
    );
}
