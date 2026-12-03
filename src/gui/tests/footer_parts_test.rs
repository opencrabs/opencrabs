//! The footer identity row's runs, and what each one opens.
//!
//! The row is split so the provider/model pair and the directory can open
//! `/models` and `/cd`, the same two fields the terminal's footer answers a
//! click on (#3276). The split lives in `status.rs` as pure data, so these
//! tests need no window: the parts are what the row paints, in the order the
//! row paints them, and the two doors ride the right runs.

use crate::status::{FooterPart, FooterPartKind, footer_parts};

fn kinds(parts: &[FooterPart]) -> Vec<FooterPartKind> {
    parts.iter().map(|p| p.kind).collect()
}

fn texts(parts: &[FooterPart]) -> Vec<&str> {
    parts.iter().map(|p| p.text.as_str()).collect()
}

/// Four runs in the order the row paints them: session, provider/model,
/// directory, branch.
#[test]
fn the_row_is_four_runs_in_paint_order() {
    let parts = footer_parts("chat", "zai", "glm-5.4", "~/srv/rs/opencrabs", "main");
    assert_eq!(
        texts(&parts),
        vec!["chat", "zai · glm-5.4", "~/srv/rs/opencrabs", "main"],
        "session, pair, directory, branch — the fields the terminal carries"
    );
    assert_eq!(
        kinds(&parts),
        vec![
            FooterPartKind::Plain,
            FooterPartKind::Models,
            FooterPartKind::Directory,
            FooterPartKind::Plain,
        ],
        "the pair opens /models and the directory opens /cd; session and \
         branch are live state with no screen behind them"
    );
}

/// The provider/model pair travels as ONE run. Two separate runs would leave
/// a click target between the two halves of a single choice, and the ` · `
/// inside the run is the paint of one decision, not a boundary.
#[test]
fn the_provider_model_pair_is_one_run() {
    let parts = footer_parts("chat", "zai", "glm-5.4", "~/srv/rs/opencrabs", "main");
    let pair = &parts[1];
    assert_eq!(pair.text, "zai · glm-5.4");
    assert_eq!(pair.kind, FooterPartKind::Models);
    let split = footer_parts("chat", "zai", "glm-5.4", "~", "main");
    assert_eq!(
        texts(&split)[1..3],
        ["zai · glm-5.4", "~"],
        "the directory never merges into the pair run"
    );
}

/// A field with no value prints a dash instead of a guess. The runs carry
/// whatever the caller resolved; an empty branch would silently shrink the
/// row rather than leave a hole, so the dash rule stays the caller's (#2817
/// follow-up: `footer_place` prints `-` before it ever reaches here).
#[test]
fn a_missing_branch_is_a_dash_not_a_hole() {
    let parts = footer_parts("chat", "zai", "glm-5.4", "~", "-");
    assert_eq!(texts(&parts)[3], "-");
    assert_eq!(parts[3].kind, FooterPartKind::Plain);
}
