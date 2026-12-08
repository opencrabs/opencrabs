//! The models list follows the keyboard (#3341).
//!
//! Two fixes from two different issues collided in one list. #2918 sized the
//! picker's window to eight catalogue rows so the painted list fit its 440px
//! card, and #3184 added the fold rows and #3180 added the typed-id row
//! without re-budgeting those eight. Provider headers were never budgeted at
//! all, so the painted list grew past the viewport, the bottom clipped, and
//! the end-clamped highlight stood permanently below the clip line: the
//! arrows moved the selection while nothing moved the scroll. The list now
//! owns the scroll box itself, gpui tracks its children, and every selection
//! move asks the handle for the child the highlight stands on. The window
//! has no headless harness, so the route is held in the source, the same
//! shape as the layout pins (#2918, #3035, #3305).

const MODELS: &str = include_str!("../gui/models.rs");
const PICKER: &str = include_str!("../gui/model_picker.rs");
const STATE: &str = include_str!("../gui/dashboard_state.rs");
const KEYS: &str = include_str!("../gui/dashboard_models.rs");
const MODAL: &str = include_str!("../gui/models_modal.rs");
const ONBOARD: &str = include_str!("../gui/onboard_modal.rs");
const APP: &str = include_str!("../gui/app.rs");

/// Method chains survive rustfmt line breaks: all whitespace folds away,
/// so a pin matches the token sequence no matter how the chain is wrapped.
fn squeezed(src: &str) -> String {
    src.split_whitespace().collect::<String>()
}

#[test]
fn the_window_budget_lives_in_one_constant() {
    assert!(
        MODELS.contains("pub const MAX_MODELS: usize = 8;"),
        "the window budget must be one constant, or the two pickers drift \
         apart again the way #2918 vs #3184 did"
    );
    for (name, src) in [("models_modal.rs", MODAL), ("onboard_modal.rs", ONBOARD)] {
        assert!(
            src.contains("max_models: models::MAX_MODELS,"),
            "{name} must take the shared window constant (#3341)"
        );
        assert!(
            !src.contains("max_models: 8,"),
            "{name} must not carry a private copy of the budget (#3341)"
        );
    }
}

#[test]
fn the_panel_reports_where_the_highlight_paints() {
    assert!(
        MODELS.contains("pub selected_child: Option<usize>,"),
        "the panel must report the painted child the highlight stands on \
         (#3341)"
    );
    let (_, panel) = MODELS
        .split_once("pub fn panel(")
        .expect("the panel builder exists");
    let (sig, body) = panel
        .split_once(") -> Panel {")
        .expect("the panel signature ends");
    assert!(
        sig.contains("custom_row: bool"),
        "the panel must know when the typed-id row paints, or the child \
         arithmetic cannot point at it (#3180, #3341)"
    );
    assert!(
        body.contains("Some(fold_up + painted.len())"),
        "the typed-id row's child position must count the fold rows above \
         it (#3341)"
    );
    assert!(
        body.contains(".map(|at| at + fold_up)"),
        "a catalogue row's child position must count the fold rows above it \
         (#3341)"
    );
}

#[test]
fn the_row_list_is_the_tracked_scroll_box() {
    let flat = squeezed(PICKER);
    let (before, _) = flat
        .split_once("letlist=list")
        .expect("the row list becomes the scroll box");
    let declared = before
        .find("letcustom_offered")
        .expect("custom_offered is decided in the render");
    let cut = before
        .find("models::panel(")
        .expect("the panel is cut in the render");
    assert!(
        declared < cut,
        "custom_offered must be decided before the panel call, or \
         selected_child cannot see the typed-id row (#3341)"
    );
    assert!(
        flat.contains("letlist=list.id(\"models-rows\").h_full().overflow_y_scroll().track_scroll(view.models_scroll);"),
        "the row list must own the tracked scroll, or scroll_to_item only \
         ever sees the one wrapper child (#3341)"
    );
    assert!(
        PICKER.contains("pub models_scroll: &'a ScrollHandle,"),
        "the renderer must receive the live handle, not build its own (#3341)"
    );
}

#[test]
fn every_selection_move_asks_the_scroll_box() {
    for anchor in [
        "saturating_sub(window);",
        "(this.models_index + window).min(walk_last);",
    ] {
        let (_, fold) = PICKER
            .split_once(anchor)
            .expect("the fold rows move the selection");
        assert!(
            fold.contains("this.scroll_models_to_selection();"),
            "a fold-row click must scroll the row it lands on (#3341): {anchor}"
        );
    }
    let (_, click) = PICKER
        .split_once("this.models_index = index;")
        .expect("the row click sets the selection");
    assert!(
        click.contains("this.scroll_models_to_selection();"),
        "a row click must scroll the row it selected (#3341)"
    );
    let (_, up) = KEYS.split_once("\"up\" => {").expect("the up arm exists");
    let (up, _) = up
        .split_once("\"down\" => {")
        .expect("the down arm follows the up arm");
    assert!(
        up.contains("self.scroll_models_to_selection();"),
        "the up arrow must scroll the selection back inside (#3341)"
    );
}

#[test]
fn the_helper_reads_what_the_renderer_paints() {
    let (_, helper) = KEYS
        .split_once("pub(crate) fn scroll_models_to_selection(&mut self)")
        .expect("the scroll helper exists");
    let (body, _) = helper
        .split_once("\n    /// ")
        .or_else(|| helper.split_once("\n    pub(crate) fn "))
        .expect("the helper body ends at the next item");
    assert!(
        body.contains("if self.screen != Screen::Models {"),
        "the helper must no-op off the models screen, or wizard frames \
         scroll a box that is not painting (#3341)"
    );
    assert!(
        body.contains("self.visible_model_rows()"),
        "the helper must read the same rows the standalone renderer is fed \
         (#3341)"
    );
    assert!(
        body.contains("models::MAX_MODELS"),
        "the helper must cut the panel with the shared window constant \
         (#3341)"
    );
    assert!(
        body.contains("self.models_scroll.scroll_to_item(child);"),
        "the helper must ask the tracked handle for the selected child \
         (#3341)"
    );
}

#[test]
fn the_handle_is_state_and_the_modals_feed_it() {
    assert!(
        STATE.contains("pub(crate) models_scroll: ScrollHandle,"),
        "the scroll box must live on the dashboard state (#3341)"
    );
    assert!(
        APP.contains("models_scroll: ScrollHandle::new(),"),
        "the handle must be built with the dashboard (#3341)"
    );
    for (name, src) in [("models_modal.rs", MODAL), ("onboard_modal.rs", ONBOARD)] {
        assert!(
            src.contains("models_scroll: &self.models_scroll,"),
            "{name} must hand the renderer the live handle (#3341)"
        );
    }
}
