//! The footer identity row's chips, and what each one opens.
//!
//! The row is split so the session can open the rail, the model `/models` and
//! the place `/cd` (#3276, #3290). The split lives in `status.rs` as pure
//! data, so these tests need no window: the parts are what the row paints, in
//! the order the row paints them, and the doors ride the right runs.

use crate::status::{DOWN_ARROW, FooterPart, FooterPartKind, footer_parts, place_chip};

fn kinds(parts: &[FooterPart]) -> Vec<FooterPartKind> {
    parts.iter().map(|p| p.kind).collect()
}

fn texts(parts: &[FooterPart]) -> Vec<&str> {
    parts.iter().map(|p| p.text.as_str()).collect()
}

/// Three chips in the order the row paints them: session, model, place.
#[test]
fn the_row_is_three_chips_in_paint_order() {
    let parts = footer_parts("chat", "zai/glm-5.4", "~/srv/rs/opencrabs", "main");
    assert_eq!(
        texts(&parts),
        vec!["chat ▾", "glm-5.4 ▾", "📁 opencrabs (main) ▾"],
        "session, model, place — each one a chip with its arrow"
    );
    assert_eq!(
        kinds(&parts),
        vec![
            FooterPartKind::Sessions,
            FooterPartKind::Models,
            FooterPartKind::Directory,
        ],
        "the session opens the rail, the model opens /models and the place \
         opens /cd; nothing on the row is inert any more (#3290)"
    );
    // Every door says it is a door: the arrow rides each clickable run.
    for part in &parts {
        assert!(
            part.text.ends_with(DOWN_ARROW),
            "chip {:?} carries no dropdown arrow (#3290)",
            part.text
        );
    }
}

/// The chip names the model, not the pair. The provider stays in /models
/// where the full pair lives, and the model is the thing a click changes
/// (#3290). A namespaced model collapses to its leaf name.
#[test]
fn the_model_chip_names_only_the_model() {
    let parts = footer_parts("chat", "zai/glm-5.4", "~/srv/rs/opencrabs", "main");
    assert_eq!(texts(&parts)[1], "glm-5.4 ▾");
    assert_eq!(parts[1].kind, FooterPartKind::Models);
    // An already-short name passes through untouched.
    let short = footer_parts("chat", "glm-5.4", "~", "main");
    assert_eq!(texts(&short)[1], "glm-5.4 ▾");
}

/// The place chip names the project and its branch, one run, so `/cd` has a
/// target and the bar says which checkout the branch belongs to (#3290).
#[test]
fn the_place_chip_is_the_project_and_its_branch() {
    assert_eq!(
        place_chip("~/srv/rs/opencrabs", "main"),
        "📁 opencrabs (main)"
    );
    // No repo, no parens: a dash is the caller's no-branch answer (#2817
    // follow-up: footer_place prints `-` before it ever reaches here).
    assert_eq!(place_chip("~", "-"), "📁 ~");
    // A path with nothing nameable at its end keeps the whole address rather
    // than an empty chip.
    assert_eq!(place_chip("/", "main"), "📁 / (main)");
}

/// The three chips are wired in the paint (#3290). Read as source text:
/// the paint is a GUI-binary surface a unit test cannot build a window for.
#[test]
fn the_window_footer_chips_are_wired_to_their_doors() {
    // The row is built by the composer chrome since #3365, so a paired crab's
    // panel draws the same doors.
    let render = include_str!("../composer_chrome.rs");
    assert!(
        render.contains("FooterPartKind::Sessions => div()"),
        "the session chip has a paint arm of its own"
    );
    assert!(
        render.contains("this.set_rail_open(true, cx)"),
        "the session chip opens the rail (#3290)"
    );
    assert!(
        render.contains("crate::status::DOWN_ARROW"),
        "the Seeker pill carries the same dropdown arrow"
    );
}

/// The pane's own name is the rail's door too (#3290): in a split the window
/// footer stands down and the session lives in the header, so the header
/// carries the same open the window footer's session chip does. Read as
/// source text, same reason as the window footer test above.
#[test]
fn the_pane_header_name_opens_the_rail() {
    let chrome = include_str!("../pane_chrome.rs");
    assert!(
        chrome.contains("pane-title-"),
        "the title child is stateful, so it can carry an on_click"
    );
    assert!(
        chrome.contains(".on_click(open_sessions)"),
        "the name opens the rail, not nothing"
    );
    let view = include_str!("../pane_view.rs");
    assert!(
        view.contains("this.set_rail_open(true, cx)"),
        "the header door is the same set_rail_open the footer chip uses"
    );
}

/// The split pane's status row carries the same chips as the window footer
/// (#3290): model, place and Seeker are doors scoped to the pane's own
/// session, and a click hands the pane the keyboard before its door opens.
/// Read as source text, same reason as the tests above.
#[test]
fn the_pane_footer_chips_are_wired_to_their_doors() {
    let chrome = include_str!("../pane_chrome.rs");
    assert!(chrome.contains("enum PaneFooterPartKind"));
    assert!(
        chrome.contains("this.focus_pane(session, cx)"),
        "a chip click means THAT pane, not the old keyboard owner"
    );
    assert!(chrome.contains("this.open_models(None, Some(session), cx)"));
    assert!(chrome.contains("this.open_cd_picker(cx)"));
    assert!(chrome.contains("this.open_finder(cx)"));

    let panes = include_str!("../dashboard_panes.rs");
    assert!(panes.contains("pub(crate) fn pane_footer_parts("));
    assert!(panes.contains("pub(crate) fn focus_pane("));
    assert!(
        panes.contains("pane_branches"),
        "the per-pane branch comes from a cache, not a per-frame git call"
    );
}
