//! The Models card must contain its own list (#2918).
//!
//! GPUI's default `display` is Block, so a child asking for `flex_1` under a
//! block parent sizes against its content instead of the row it sits in. The
//! body row is measured from the viewport and rem, and a 500-model catalogue
//! is far taller than that,
//! so the list painted past the card's bottom edge and across its footer. The
//! window has no headless harness, so containment is checked in the render
//! source, the same way the overlay layer is (#2331).

const MODAL: &str = include_str!("../gui/models_modal.rs");
const PICKER: &str = include_str!("../gui/model_picker.rs");

/// Method chains survive rustfmt line breaks: all whitespace folds away,
/// so a pin matches the token sequence no matter how the chain is wrapped.
fn squeezed(src: &str) -> String {
    src.split_whitespace().collect::<String>()
}

/// Only the body builder, so a guard cannot be satisfied by a `overflow_hidden`
/// somewhere else in the file.
fn body_row() -> &'static str {
    let (_, from_body) = MODAL
        .split_once("let body = div()")
        .expect("the body row is built in models_modal.rs");
    let (row, _) = from_body
        .split_once("let footer")
        .expect("the footer follows the body row");
    row
}

#[test]
fn the_body_row_clips_what_it_holds() {
    assert!(
        body_row().contains(".overflow_hidden()"),
        "the fixed-height body row must clip, or a long catalogue paints \
         outside the card (#2918)"
    );
}

#[test]
fn the_picker_body_sits_in_a_column_flex_parent() {
    let row = body_row();
    let (before, _) = row
        .split_once(".child(picker.body)")
        .expect("the body row attaches the picker");
    let (_, wrapper) = before
        .rsplit_once(".child(")
        .expect("the picker is a child of some element");
    assert!(
        wrapper.contains(".flex()") && wrapper.contains(".flex_col()"),
        "the picker's parent must be a column flex container, or `flex_1` \
         resolves against the content instead of the row (#2918): {wrapper}"
    );
    assert!(
        wrapper.contains(".min_h_0()"),
        "a flex column that must scroll needs min_h_0 to shrink below its \
         content: {wrapper}"
    );
}

#[test]
fn the_row_list_is_the_tracked_scroll_box() {
    // The wrapper kept only the sizing after #3341: the row list itself owns
    // the scroll and the tracked handle, because `scroll_to_item` measures
    // the direct children of the tracked div and a wrapper has exactly one.
    let flat = squeezed(PICKER);
    assert!(
        flat.contains("letlist=list.id(\"models-rows\").h_full().overflow_y_scroll().track_scroll(view.models_scroll);"),
        "the model list must own the tracked scroll, not the card (#3341)"
    );
    assert!(
        flat.contains("results=results.flex_1().min_h_0();"),
        "the wrapper must still size the box, without a second scroll of \
         its own (#3341)"
    );
    assert!(
        !flat.contains("results.flex_1().min_h_0().overflow_y_scroll()"),
        "the wrapper must not keep the old scroll: two nested boxes fight \
         over the wheel and the handle sees one child (#3341)"
    );
}

#[test]
fn the_window_is_sized_for_the_budgeted_body() {
    // 24 rows is roughly 960px of content inside the budgeted body. The list
    // then scrolls, but the selection keeps walking past the visible area
    // because nothing scrolls it back, so the marked row ends up off screen
    // (#2918). The window has to match what the body shows so
    // `visible_window` can slide it instead. The budget is one shared
    // constant since #3341.
    assert!(
        MODAL.contains("max_models: models::MAX_MODELS,"),
        "the picker window must fit the budgeted body, or the selection \
         leaves the visible area (#2918)"
    );
}

#[test]
fn the_two_panels_and_rows_share_the_concentric_radius_family() {
    assert_eq!(
        body_row()
            .matches(".rounded(px(concentric_radius(6.0)))")
            .count(),
        2,
        "the provider and result panels must have the same 18px radius (#2921)"
    );
    assert!(
        PICKER.contains(".rounded(px(concentric_radius(12.0)))"),
        "search and model rows use the nested 12px radius (#2921)"
    );
}
