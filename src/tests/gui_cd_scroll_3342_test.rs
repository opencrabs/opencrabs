//! The /cd picker follows the keyboard (#3342).
//!
//! The picker's row list scrolled only under the mouse wheel: the arrows
//! moved `cd_selected` while nothing moved the scroll, so the highlight
//! walked below the clip line and vanished. The models picker landed the
//! fix for #3341, and this is the same shape applied to the directory
//! picker: the row list owns the scroll box, the handle tracks its direct
//! children, and every selection move asks the handle for the row the
//! highlight stands on. A re-list resets the scroll to the top too, or a
//! stale offset from the previous directory bleeds into the next one. The
//! window has no headless harness, so the route is held in the source, the
//! same shape as the layout pins (#2918, #3035, #3305, #3341).

const STATE: &str = include_str!("../gui/dashboard_state.rs");
const KEYS: &str = include_str!("../gui/dashboard_keys.rs");
const SCREENS: &str = include_str!("../gui/dashboard_screens.rs");
const MODAL: &str = include_str!("../gui/directory_modal.rs");
const APP: &str = include_str!("../gui/app.rs");

/// Method chains survive rustfmt line breaks: all whitespace folds away,
/// so a pin matches the token sequence no matter how the chain is wrapped.
fn squeezed(src: &str) -> String {
    src.split_whitespace().collect::<String>()
}

#[test]
fn the_row_list_is_the_tracked_scroll_box() {
    let flat = squeezed(MODAL);
    let anchor = flat
        .find("letlist=list.id(\"cd-rows\")")
        .expect("the row list becomes the scroll box");
    let cloned = flat
        .find("letcd_scroll=self.cd_scroll.clone();")
        .expect("the live handle is cloned into the render");
    let cut = flat.find(".track_scroll(&cd_scroll);");
    assert!(
        cut.is_some(),
        "the row list must own the tracked scroll, or scroll_to_item only \
         ever sees the one wrapper child (#3342)"
    );
    assert!(
        cloned < anchor && Some(anchor) < cut,
        "the chain must run clone, then id, then track_scroll in order, or \
         the borrow fight lands on a future edit (#3342)"
    );
    assert!(
        !MODAL.contains("\"cd-body\""),
        "the old wrapper scroll box must stay gone, or two boxes scroll one \
         list (#3342)"
    );
}

#[test]
fn every_selection_move_asks_the_scroll_box() {
    let flat_keys = squeezed(KEYS);
    assert!(
        flat_keys.contains("\"up\"=>{self.cd_selected=self.cd_selected.saturating_sub(1);self.cd_follow_selection();}"),
        "the up arm must mutate then follow, as one token sequence (#3342)"
    );
    assert!(
        flat_keys.contains("\"down\"=>{self.cd_selected=(self.cd_selected+1).min(last);self.cd_follow_selection();}"),
        "the down arm must mutate then follow, as one token sequence (#3342)"
    );
    for anchor in [
        "pub(crate) fn cd_descend(",
        "pub(crate) fn cd_toggle_hidden(",
    ] {
        let (_, body) = SCREENS
            .split_once(anchor)
            .expect("the re-listing method exists");
        let (body, _) = body
            .split_once("\n    /// ")
            .or_else(|| body.split_once("\n    pub(crate) fn "))
            .expect("the method body ends at the next item");
        assert!(
            body.contains("self.cd_follow_selection();"),
            "a re-list must reset the scroll to the top, or the stale offset \
             from the previous directory bleeds into the next one (#3342): {anchor}"
        );
    }
    // The open path lists through `cd_refresh` (#3312): the rows come from
    // the crab that owns the session, so this machine's `cd_entries_for` is
    // no longer the line that fills the list. What #3342 pins is unchanged:
    // the open resets the toggle and the selection, asks for the rows, and
    // puts the highlight's row in view.
    let (_, open) = SCREENS
        .split_once("pub(crate) fn open_cd_picker(")
        .expect("the open path exists");
    let (open, _) = open
        .split_once("\n    /// ")
        .or_else(|| open.split_once("\n    pub(crate) fn "))
        .expect("the open path ends at the next item");
    assert!(
        open.contains("self.cd_show_hidden = false;")
            && open.contains("self.cd_selected = 0;")
            && open.contains("self.cd_refresh(cx);")
            && open.contains("self.cd_follow_selection();"),
        "opening the picker must start at the top row (#3342)"
    );
}

#[test]
fn the_helper_clamps_what_the_painter_clamps() {
    let (_, helper) = SCREENS
        .split_once("pub(crate) fn cd_follow_selection(&mut self)")
        .expect("the scroll helper exists");
    let (body, _) = helper
        .split_once("\n    /// ")
        .or_else(|| helper.split_once("\n    pub(crate) fn "))
        .expect("the helper body ends at the next item");
    assert!(
        body.contains("self.cd_entries.len().saturating_sub(1);"),
        "the helper must clamp with the same last row the key handler uses \
         (#3342)"
    );
    assert!(
        body.contains("self.cd_selected.min(last);"),
        "the helper must ask for the row the footer position shows, not the \
         raw index (#3342)"
    );
    assert!(
        body.contains("self.cd_scroll.scroll_to_item(current);"),
        "the helper must ask the tracked handle for the selected row (#3342)"
    );
}

#[test]
fn the_handle_is_state_and_the_window_builds_it() {
    assert!(
        STATE.contains("pub(crate) cd_scroll: gpui::ScrollHandle,"),
        "the scroll box must live on the dashboard state (#3342)"
    );
    assert!(
        APP.contains("cd_scroll: ScrollHandle::new(),"),
        "the handle must be built with the dashboard (#3342)"
    );
}
