//! The restart shuffle (#3305). Three defects stacked into one symptom: the
//! layout snapshot was written with a plain write, so a killed desktop could
//! tear it; the next boot then discarded the torn file and opened plain on
//! whatever surface spoke last; and the footer named the window's own leaf
//! while `/cd` wrote the caret's conversation, so the two surfaces kept
//! disagreeing about where the window works. The write now lands atomically,
//! every restore bail-out says why it bailed, and the footer follows the
//! caret. The window has no headless harness, so the route is held in the
//! source, the same shape as the layout pins (#2918, #3035).

const LAYOUT_STORE: &str = include_str!("../gui/layout_store.rs");
const PANES: &str = include_str!("../gui/dashboard_panes.rs");

#[test]
fn the_layout_write_survives_a_kill_mid_write() {
    let (_, after) = LAYOUT_STORE
        .split_once("pub fn save(")
        .expect("the layout save exists");
    let (body, _) = after
        .split_once("\n/// ")
        .expect("the save body ends at the next doc comment");
    assert!(
        body.contains("config::atomic_write(path"),
        "the snapshot must land through the rename-based writer"
    );
    assert!(
        !body.contains("std::fs::write"),
        "a plain write is a torn snapshot away from erasing the pane tree"
    );
}

#[test]
fn the_restore_bail_outs_say_why_they_bailed() {
    let (_, after) = PANES
        .split_once("pub(crate) fn restore_layout(")
        .expect("the layout restore exists");
    let (body, _) = after
        .split_once("\n    /// ")
        .expect("the restore body ends at the next doc comment");
    assert!(
        body.contains("nothing saved to restore"),
        "a missing file must not pass in silence"
    );
    assert!(
        body.contains("restore ran before a conversation was open"),
        "a restore ahead of the boot open must not pass in silence"
    );
    assert!(
        body.contains("no split to restore"),
        "a tree-less file must not pass in silence"
    );
}

#[test]
fn the_footer_names_the_caret_conversation_not_the_chat_leaf() {
    let (_, after) = PANES
        .split_once("fn footer_place(")
        .expect("the footer place exists");
    let (body, _) = after
        .split_once("\n    /// ")
        .expect("the footer body ends at the next doc comment");
    assert!(
        body.contains("let session = self.focused_pane();"),
        "the footer must answer to the same conversation a /cd writes to"
    );
    assert!(
        !body.contains("let session = self.chat_session;"),
        "the window's own leaf alone disagreed with /cd in a split"
    );
}
