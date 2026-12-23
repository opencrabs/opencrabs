//! The window's own tests: the panel and the popup are the two places the
//! GUI has behaviour of its own that no headless test can reach through a
//! real window.

use crate::Config;
use crate::composer_view::popup_window;
use crate::dashboard_source::{DASHBOARD, production_half};

/// Eight names is the most a popup may cover: beyond that it would
/// hide the conversation it belongs to.
#[test]
fn the_list_paints_at_most_eight_rows() {
    let window = popup_window(33, 0, 8);
    assert_eq!(window, 0..8);
}

/// The window stays put while the selection walks its rows: the eye
/// keeps a stable block of names instead of a list that scrolls on
/// every arrow.
#[test]
fn the_window_slides_only_past_its_last_row() {
    assert_eq!(popup_window(33, 7, 8), 0..8, "last row, no slide yet");
    assert_eq!(popup_window(33, 8, 8), 1..9, "one step past: slide by one");
}

/// A short list does not scroll at all.
#[test]
fn a_short_list_never_scrolls() {
    assert_eq!(popup_window(3, 0, 8), 0..3);
    assert_eq!(popup_window(3, 2, 8), 0..3);
}

/// The selection is clamped rather than trusted: the list shrinks as
/// the draft grows, and a stale index must never slice past the end.
#[test]
fn a_stale_selection_is_clamped() {
    assert_eq!(popup_window(4, 99, 8), 0..4);
    assert_eq!(popup_window(1, 99, 8), 0..1);
}

/// A one-row budget still yields one row instead of an empty range,
/// which would paint nothing and panic on an empty slice elsewhere.
#[test]
fn a_zero_budget_still_shows_one_row() {
    assert_eq!(popup_window(5, 2, 0), 2..3);
}

/// A line starting with a slash is read before the agent gates, or
/// `/stop` and `/help` would be dead in exactly the states that need
/// them. Source scan, because `send_message` needs a live window.
#[test]
fn a_command_is_read_before_the_agent_gates() {
    let src = DASHBOARD;
    let parse = src
        .find("commands::parse_command(&text)")
        .expect("send_message parses the line");
    let offline = src
        .find("agent offline: {}")
        .expect("the offline gate exists");
    assert!(
        parse < offline,
        "the command parse must precede the agent gates"
    );
}

/// A blank home reaches all four capabilities the built-in provider
/// serves, with no wizard and no key. This is what `boot_config` has
/// to leave behind, and it is testable without a window or a network
/// call: the shipped example carries the vision, generation and
/// transcription models, and seeding is what puts that section on
/// disk. Under a temp home, never the live `~/.opencrabs`.
#[test]
fn provisioning_a_fresh_home_reaches_all_four_capabilities() {
    let home = tempfile::tempdir().expect("a temp home");
    opencrabs::config::profile::with_home_override(home.path().to_path_buf(), || {
        assert!(
            opencrabs::config::seed::ensure_config_seeded(),
            "a blank home gets the shipped example"
        );
        let config = Config::load().expect("the shipped example parses");
        let section = config
            .providers
            .opencrabs
            .as_ref()
            .expect("the built-in section survives seeding");
        assert_eq!(section.default_model.as_deref(), Some("combo"), "text");
        assert!(
            section
                .vision_model
                .as_deref()
                .is_some_and(|m| !m.is_empty()),
            "vision"
        );
        assert!(
            section
                .generation_model
                .as_deref()
                .is_some_and(|m| !m.is_empty()),
            "image generation"
        );
        assert!(
            section.stt_model.as_deref().is_some_and(|m| !m.is_empty()),
            "transcription"
        );
        // And the one call the window makes here is warranted: no
        // token on disk and no other usable provider.
        assert!(
            opencrabs::brain::provider::opencrabs_acquire::needs_builtin_provision(&config),
            "a blank home must ask the proxy for its token"
        );
    });
}

/// Provisioning is a one-time act: it writes the token and enables the
/// section, and the same check that said "yes, provision this" must
/// then say no. Without that, every start would ask the proxy again.
///
/// The two writes are the ones `provision_builtin_provider` makes
/// before it goes to the network, so this covers its effect on the
/// config without a token request.
#[test]
fn provisioning_stops_asking_once_the_token_is_written() {
    let home = tempfile::tempdir().expect("a temp home");
    opencrabs::config::profile::with_home_override(home.path().to_path_buf(), || {
        assert!(opencrabs::config::seed::ensure_config_seeded());
        assert!(opencrabs::config::seed::ensure_keys_seeded());
        let before = Config::load().expect("the seeded config parses");
        assert!(
            opencrabs::brain::provider::opencrabs_acquire::needs_builtin_provision(&before),
            "a blank home is the case the fix exists for"
        );

        Config::write_key("providers.opencrabs", "enabled", "true")
            .expect("the section is enabled");
        Config::write_key("providers.opencrabs", "api_key", "test-token")
            .expect("the token is written");

        let after = Config::load().expect("the provisioned config parses");
        assert!(
            !opencrabs::brain::provider::opencrabs_acquire::needs_builtin_provision(&after),
            "a provisioned home must not be touched again"
        );
    });
}

/// And the provisioned config is one the provider factory walks to the
/// built-in provider: the same registry answer `create_provider`
/// consumes, checked without a reactor or a request.
#[test]
fn a_provisioned_home_resolves_the_builtin_provider() {
    let home = tempfile::tempdir().expect("a temp home");
    opencrabs::config::profile::with_home_override(home.path().to_path_buf(), || {
        assert!(opencrabs::config::seed::ensure_config_seeded());
        assert!(opencrabs::config::seed::ensure_keys_seeded());
        Config::write_key("providers.opencrabs", "enabled", "true")
            .expect("the section is enabled");
        Config::write_key("providers.opencrabs", "api_key", "test-token")
            .expect("the token is written");

        let config = Config::load().expect("the provisioned config parses");
        let (provider, model) = config.providers.active_provider_and_model();
        assert_eq!(provider, "opencrabs", "the built-in provider is the one");
        assert_eq!(
            model, "combo",
            "with the model the shipped section declares"
        );
    });
}

/// The preview gate asks about the work, not only about the rail's
/// pane-less set: an open turn, a parked turn holding a question or a
/// tool, or a background pane-less session each mean the newest row
/// can still change. All three empty means nothing to read.
#[test]
fn a_preview_refresh_follows_any_live_work() {
    use crate::dashboard_rail::previews_can_move;
    assert!(previews_can_move(true, false, 0), "the open turn streams");
    assert!(
        previews_can_move(false, true, 0),
        "a parked turn is working"
    );
    assert!(
        previews_can_move(false, false, 1),
        "a pane-less session runs"
    );
    assert!(
        !previews_can_move(false, false, 0),
        "with no work at all the last row cannot have moved"
    );
}

/// The single-session composer and its key hints are ONE surface, not a
/// pill parked above a separate footer row.
///
/// The scan reads the rendered order, not the presence of a style: a
/// `rounded(px(..))` on the composer is invisible to a test that only
/// greps for the dock's id, which is how the floating pill shipped in
/// the first place. Three things are pinned together: the shell owns
/// the fill, the edge and the one curve, the footer is its child, and the
/// composer paints its own surface only while nothing docks it (#2987).
/// Since #3114 the card is the messages' size again, so the shape it
/// shares with them is their radius.
#[test]
fn composer_dock_holds_the_input_and_the_key_hints() {
    let dock_at = DASHBOARD
        .find(".id(\"composer-dock\")")
        .expect("the single-session composer dock must exist");
    let window = DASHBOARD
        .get(dock_at..)
        .expect("the dock offset lands on a char boundary");
    let end = window.find("col\n").expect("the chat column ends the dock");
    let dock = window
        .get(..end)
        .expect("the chat column ends on a char boundary");
    for rule in [
        ".child(composer)",
        "shell.child(dock.child(footer))",
        ".border_1()",
        ".rounded(px(transcript::MESSAGE_RADIUS))",
        ".bg(glass_fill(palette::current().panel))",
        ".gap_0()",
    ] {
        assert!(dock.contains(rule), "the dock lost {rule}");
    }
    // The hairline is the only separator inside the card: a second
    // gap would reopen the space the owner called "flying".
    assert!(
        dock.contains(".h(px(1.))"),
        "the hairline between the input and the key hints is gone"
    );

    // The composer paints its own surface ONLY when nothing docks it. A
    // focused split pane renders the bare editor (`pane_view.rs`), so
    // deleting the chrome outright would leave that pane boxless while
    // its keyboard-less siblings keep theirs. The dock suppresses it
    // through the flag, and the flag is recomputed per frame because
    // the window's composer becomes the focused pane's editor on split.
    let editor = include_str!("../editor.rs");
    assert!(
        editor.contains(".when(!self.docked, |d| {"),
        "the composer chrome is no longer conditional on the dock"
    );
    // Flat (#3112): the pane's footer carries no shadow and no radius of its
    // own. Both used to be here, and both made the composer read as a card
    // floating inside the pane instead of the pane's own bottom edge.
    let at = editor
        .find(".when(!self.docked, |d| {")
        .expect("the dock gate");
    let gate = editor
        .get(at..)
        .expect("the dock gate offset lands on a char boundary");
    let gate = gate
        .get(..gate.find(".py_3()").expect("the field's vertical padding"))
        .expect("the field padding ends on a char boundary");
    for gone in [".shadow_sm()", ".rounded("] {
        assert!(
            !gate.contains(gone),
            "the undocked composer still paints {gone}"
        );
    }
    assert!(
        gate.contains(".border_t(px(1.))"),
        "the undocked composer lost the hairline that is its only seam"
    );
    assert!(
        DASHBOARD
            .contains("editor.docked = self.screen == Screen::Chat && !self.window_is_split();"),
        "the dock flag must be recomputed per frame, not latched"
    );

    // The dim composer a keyboard-less pane draws is the same 44px box, so it
    // follows the same flat shape or the pane reshapes on focus loss (#2987,
    // #3112).
    let chrome = include_str!("../pane_chrome.rs");
    assert!(
        !chrome.contains(".rounded("),
        "the dim pane composer still rounds a corner the dock no longer has"
    );
    assert!(
        chrome.contains(".border_t(px(1.))"),
        "the dim pane composer lost the hairline that is its only seam"
    );
}

/// The composer input must scale with the window's zoom (#3533). Zoom moves
/// the rem size, so a fixed px text size sat still while the interface grew.
/// Both composer states, the focused field and the dim split-pane draft, take
/// the same rem text size and line box: they scale together and keep the
/// #2987 same-box invariant when the keyboard leaves a pane.
#[test]
fn composer_input_text_scales_with_zoom() {
    let editor = include_str!("../editor.rs");
    let chrome = include_str!("../pane_chrome.rs");
    for src in [editor, chrome] {
        assert!(
            src.contains(".text_size(gpui::rems(0.875))"),
            "the composer input lost its rem text size and stopped scaling with zoom (#3533)"
        );
        assert!(
            src.contains(".line_height(gpui::rems(1.375))"),
            "the composer input lost its rem line box (#3533)"
        );
        assert!(
            !src.contains(".text_size(px(14.))"),
            "the composer input pinned a fixed px text size again (#3533)"
        );
    }
}

/// The composer chrome must scale with the window's zoom too (#3534), the
/// sibling of the input fix (#3533). The reply banner, the notice row and the
/// voice timer/label all took fixed px sizes, so they sat still while the input
/// and the interface grew. They now take rem: 0.75 text on a 1.0 line box for
/// the banner and notice (12/16px at base rem 16), 0.6875 for the sent-take
/// label (11px at base), and 0.875 for the recording timer (14px at base, up
/// from 0.6875 so it holds its own against the stop mark at every zoom). All
/// of them scale with the zoom above 1.0. The voice caption and discard cross
/// use text_xs(), which gpui resolves to rems(0.75), so they already scale
/// and are left untouched.
#[test]
fn composer_chrome_scales_with_zoom() {
    let editor = include_str!("../editor.rs");
    for rem in [
        ".text_size(gpui::rems(0.75))",
        ".line_height(gpui::rems(1.0))",
    ] {
        assert!(
            editor.contains(rem),
            "the composer chrome lost its rem sizing (#3534): {}",
            rem
        );
    }
    for px in [
        ".text_size(px(12.0))",
        ".text_size(px(12.))",
        ".line_height(px(16.0))",
        ".line_height(px(16.))",
        ".text_size(px(11.0))",
    ] {
        assert!(
            !editor.contains(px),
            "the composer chrome pinned a fixed px size again (#3534): {}",
            px
        );
    }
    // The recording timer's own body, so the composer input's 0.875 cannot
    // satisfy this by accident.
    let start = editor
        .find("fn voice_block(")
        .expect("the recording block exists");
    let body = editor
        .get(start..)
        .expect("the recording block start is a char boundary");
    let end = body.find("\nfn ").unwrap_or(body.len());
    let body = body.get(..end).unwrap_or(body);
    assert!(
        body.contains(".text_size(gpui::rems(0.875))"),
        "the recording timer lost its zoom-relative size (#3534)"
    );
}

/// The voice preview card must scale with zoom too (#3536). The play button,
/// waveform strip, timer and pause bars all took fixed px, so the whole card
/// stayed small while the chat grew. The button and strip now take rem (2.0
/// and 1.75, i.e. 32/28px at base rem 16), the timer 0.6875 (11px), and the
/// waveform's fixed bar-width clamp and insets scale by the zoom factor so the
/// bars stay proportional inside the grown strip.
#[test]
fn voice_preview_card_scales_with_zoom() {
    let src = include_str!("../voice_preview.rs");
    for want in [
        "const WAVE_HEIGHT: f32 = 1.75;",
        "const BUTTON_SIZE: f32 = 2.0;",
        ".size(rems(BUTTON_SIZE))",
        ".h(rems(WAVE_HEIGHT))",
        ".text_size(rems(0.6875))",
        ".clamp(1.0 * zoom, 3.0 * zoom)",
    ] {
        assert!(
            src.contains(want),
            "the voice preview card lost a zoom-scaling size (#3536): {}",
            want
        );
    }
    for gone in [
        ".size(px(BUTTON_SIZE))",
        ".h(px(WAVE_HEIGHT))",
        ".text_size(px(11.0))",
    ] {
        assert!(
            !src.contains(gone),
            "the voice preview card pinned a fixed px size again (#3536): {}",
            gone
        );
    }
}

/// The recording orb and the sent-clip player must scale with zoom (#3536).
/// The block geometry (PLAYER_POINTS, BLOCK_HEIGHT) and the pending/sent
/// captions took fixed px, so the liquid block and its timer stayed small while
/// the chat grew. The layout now divides the base-px geometry by BASE_REM and
/// hands it to rems(), so the box grows with zoom while the cached raster keeps
/// its resolution; the captions take rems(0.6875). The recording block's height
/// lives in editor.rs and the sent-clip caption in transcript.rs, so both move
/// with the orb.
#[test]
fn orb_and_player_scale_with_zoom() {
    let orb = include_str!("../composer_orb.rs");
    for want in [
        ".w(rems(width / crate::theme::BASE_REM))",
        ".h(rems(PLAYER_POINTS.1 / crate::theme::BASE_REM))",
        ".text_size(rems(0.6875))",
    ] {
        assert!(
            orb.contains(want),
            "the orb/player lost a zoom-scaling size (#3536): {}",
            want
        );
    }
    for gone in [".text_size(px(", ".w(px(width))", ".h(px(PLAYER_POINTS.1))"] {
        assert!(
            !orb.contains(gone),
            "the orb/player pinned a fixed px size again (#3536): {}",
            gone
        );
    }
    let editor = include_str!("../editor.rs");
    assert!(
        editor.contains("crate::composer_orb::BLOCK_HEIGHT / crate::theme::BASE_REM"),
        "the recording block height stopped scaling with zoom (#3536)"
    );
    assert!(
        editor.contains("crate::composer_orb::measure_size(size)")
            && editor.contains("crate::composer_orb::measured_size()"),
        "the recording raster stopped matching the zoomed block bounds"
    );
    assert!(
        orb.contains("let points = measured_size();")
            && orb.contains("static BLOCK_SIZE: Cell<(f32, f32)>")
            && orb.contains("pub(crate) fn measured_size() -> (f32, f32)"),
        "the live raster stopped using both measured dimensions"
    );
    let transcript = include_str!("../transcript.rs");
    assert!(
        transcript.contains(".text_size(rems(0.6875))")
            && !transcript.contains(".text_size(px(11.0))"),
        "the sent-clip caption stopped scaling with zoom (#3536)"
    );
}

/// The suggest-options buttons and the transcript toggle must scale with zoom
/// (#3536). The option label took px(PLAIN_TEXT_SIZE) and its corner
/// px(MESSAGE_RADIUS - 4), and the "Transcript" toggle took px(12), so the
/// offers and the dropdown sat still while the chat grew. The option text and
/// corner now divide the base-px constants by BASE_REM and hand them to rems();
/// the toggle takes rems(0.75). The sent-clip caption (px(11)) moved with the
/// player in the orb fix, so no px(11)/px(12) text may return to transcript.rs.
#[test]
fn suggest_and_transcript_toggle_scale_with_zoom() {
    let view = include_str!("../composer_view.rs");
    for want in [
        ".text_size(rems(transcript::PLAIN_TEXT_SIZE / BASE_REM))",
        ".rounded(rems((transcript::MESSAGE_RADIUS - 4.0) / BASE_REM))",
    ] {
        assert!(
            view.contains(want),
            "the suggest options lost a zoom-scaling size (#3536): {}",
            want
        );
    }
    assert!(
        !view.contains(".text_size(px("),
        "the suggest options pinned a fixed px text size again (#3536)"
    );
    let transcript = include_str!("../transcript.rs");
    assert!(
        !transcript.contains(".text_size(px(12.0))")
            && !transcript.contains(".text_size(px(11.0))"),
        "the transcript toggle/caption pinned a fixed px text size again (#3536)"
    );
}

/// The raw editor view (!vi / !nano) must scale with zoom without breaking the
/// click hit-test (#3163, #3536). Rendering and hit testing used to share fixed
/// px constants; now the rows paint at rems() and the hit grid carries the
/// zoom-scaled row height, padding and gutter measured at paint, so a click
/// still divides out to the character the user aimed at at any zoom.
#[test]
fn editor_dialog_scales_with_zoom() {
    let src = include_str!("../editor_dialog.rs");
    for want in [
        ".text_size(rems(RAW_TEXT_SIZE / BASE_REM))",
        ".line_height(rems(RAW_LINE_HEIGHT / BASE_REM))",
        ".w(rems(RAW_GUTTER_WIDTH / BASE_REM))",
        ".py(rems(RAW_PADDING / BASE_REM))",
        ".advance(font_id, px(RAW_TEXT_SIZE * zoom), 'M')",
        "line_height: RAW_LINE_HEIGHT * zoom",
        "padding: RAW_PADDING * zoom",
        "gutter_width: RAW_GUTTER_WIDTH * zoom",
        "let row = (rel_y / grid.line_height).floor() as usize;",
    ] {
        assert!(
            src.contains(want),
            "the raw editor lost a zoom-scaling size (#3536): {}",
            want
        );
    }
    for gone in [
        ".text_size(px(RAW_TEXT_SIZE))",
        ".line_height(px(RAW_LINE_HEIGHT))",
        ".w(px(RAW_GUTTER_WIDTH))",
        ".py(px(RAW_PADDING))",
        "let row = (rel_y / RAW_LINE_HEIGHT).floor() as usize;",
    ] {
        assert!(
            !src.contains(gone),
            "the raw editor pinned a fixed px size again (#3536): {}",
            gone
        );
    }
}

/// The hint tooltip, the middle-scroll marker, the plan strip chip and the
/// remote approval title must scale with zoom (#3536). Each took a fixed px
/// text size, so they sat still while the chat grew. They now divide the
/// base-px value by BASE_REM and hand it to rems(); the plan chip also measures
/// its width at the zoom-scaled size so the pill tracks the label.
#[test]
fn remaining_surfaces_scale_with_zoom() {
    let hint = include_str!("../hint.rs");
    assert!(
        hint.contains(".text_size(rems(11.0 / BASE_REM))")
            && !hint.contains(".text_size(px(11.0))"),
        "the hint tooltip stopped scaling with zoom (#3536)"
    );
    let middle = include_str!("../middle_scroll.rs");
    assert!(
        middle.contains(".text_size(rems(11.0 / BASE_REM))")
            && !middle.contains(".text_size(px(11.0))"),
        "the middle-scroll marker stopped scaling with zoom (#3536)"
    );
    let approval = include_str!("../remote_approval.rs");
    assert!(
        approval.contains(".text_size(rems(transcript::PLAIN_TEXT_SIZE / BASE_REM))")
            && !approval.contains(".text_size(px("),
        "the remote approval title stopped scaling with zoom (#3536)"
    );
    let strip = include_str!("../plan_strip.rs");
    for want in [
        ".text_size(rems(SMALL_TEXT_SIZE / BASE_REM))",
        "line_width(window, label, SMALL_TEXT_SIZE * zoom)",
    ] {
        assert!(
            strip.contains(want),
            "the plan strip chip lost a zoom-scaling size (#3536): {}",
            want
        );
    }
    assert!(
        !strip.contains(".text_size(px("),
        "the plan strip chip pinned a fixed px text size again (#3536)"
    );
}

/// The bottom topic row belongs ABOVE the composer dock, in
/// Telegram's forum arrangement. It used to be appended after the
/// composer and before the footer, which trapped it between two
/// surfaces it does not belong to.
#[test]
fn composer_dock_sits_below_the_bottom_topic_row() {
    // Anchor on the dock, not on `Screen::Chat => {`: the file has two
    // such match arms (the body builder and the render match), and a
    // `.nth(1)` silently reads the wrong one when a third appears.
    let dock = DASHBOARD
        .find(".id(\"composer-dock\")")
        .expect("the dock is still drawn");
    // The topic row is appended to the same chat column, before the
    // dock. Searching the text in front of the dock is what proves
    // the order; a whole-file `find` would match an unrelated arm.
    let before = DASHBOARD
        .get(..dock)
        .expect("the dock offset lands on a char boundary");
    let topic = before
        .rfind("if let Some(strip) = topic_bottom")
        .expect("the bottom topic row is still drawn");
    let chat_start = before
        .get(..topic)
        .expect("the topic row offset lands on a char boundary")
        .rfind("Screen::Chat => {")
        .expect("the topic row belongs to the chat render arm");
    assert!(
        chat_start < topic && topic < dock,
        "the bottom topic row moved below the composer again"
    );
    // And the footer is no longer a sibling row of the chat column:
    // that row is what made the composer and the footer read as two
    // unrelated modules.
    // Stop the region at the window's own test module. The footer pin
    // used to read to the end of the file, so it matched the needle in
    // this very assertion and reported the footer back as a sibling
    // row every time (#2999).
    let chat = production_half()
        .get(chat_start..)
        .expect("the chat arm offset lands on a char boundary");
    assert!(
        !chat.contains("col.child(central(footer"),
        "the footer escaped the dock and became its own row again"
    );
    assert!(
        chat.contains("shell.child(dock.child(footer))"),
        "the footer is the card's last row, inside the dock it shares (#3114)"
    );
}
