//! The restart shuffle (#3305). Three defects stacked into one symptom: the
//! layout snapshot was written with a plain write, so a killed desktop could
//! tear it; the next boot then discarded the torn file and opened plain on
//! whatever surface spoke last; and the footer named the window's own leaf
//! while `/cd` wrote the caret's conversation, so the two surfaces kept
//! disagreeing about where the window works. The write now lands atomically,
//! every restore bail-out says why it bailed, and the footer follows the
//! caret. A fourth defect sat underneath all three: the `/cd` row was
//! written but read only at the top of the tool loop, so every boot showed
//! the launch directory until each conversation's first turn. The boot now
//! reads the rows back before any of that can be seen. The window has no
//! headless harness, so the route is held in the source, the same shape as
//! the layout pins (#2918, #3035).

const LAYOUT_STORE: &str = include_str!("../gui/layout_store.rs");
const PANES: &str = include_str!("../gui/dashboard_panes.rs");
const BRIDGE: &str = include_str!("../gui/agent_bridge.rs");
const TURNS: &str = include_str!("../gui/dashboard_turns.rs");
const BOOT: &str = include_str!("../gui/app.rs");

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

#[test]
fn boot_reapplies_the_persisted_cd_rows_before_the_first_turn() {
    let (_, after) = BRIDGE
        .split_once("pub fn spawn_restore_boot_cwd(")
        .expect("the boot cwd restore worker exists");
    let (body, _) = after
        .split_once("\n/// ")
        .expect("the worker body ends at the next doc comment");
    assert!(
        body.contains("restore_persisted_working_directory"),
        "the rows an operator wrote with /cd are the thing being read back"
    );
    assert!(
        body.contains("TurnEvent::CwdRestored"),
        "the window must hear the rows landed or a stale footer outlives the fix"
    );
}

#[test]
fn the_pane_restore_hands_its_leaves_to_the_cwd_restore() {
    let (_, after) = PANES
        .split_once("pub(crate) fn restore_layout(")
        .expect("the layout restore exists");
    let (body, _) = after
        .split_once("\n    /// ")
        .expect("the restore body ends at the next doc comment");
    assert!(
        body.contains("spawn_restore_boot_cwd("),
        "every surviving pane carries a /cd row the boot must read back"
    );
    assert!(
        body.contains("leaves.clone()"),
        "the chat leaf is a pane too: its row restores with the others"
    );
}

#[test]
fn the_boot_open_and_the_drain_close_the_loop() {
    let (_, boot) = BOOT
        .split_once("if let Some(id) = initial_session {")
        .expect("the boot open exists");
    let (boot_body, _) = boot
        .split_once("\n                }")
        .expect("the boot open ends at its closing brace");
    assert!(
        boot_body.contains("spawn_restore_boot_cwd("),
        "a plain boot with no layout file must restore the chat's row too"
    );
    let (_, turns) = TURNS
        .split_once("agent_bridge::TurnEvent::CwdRestored =>")
        .expect("the drain answers the restore event");
    let (arm, _) = turns
        .split_once("\n                }")
        .expect("the arm ends at its closing brace");
    assert!(
        arm.contains("cx.notify()"),
        "the footer re-reads the handle on the repaint, not before"
    );
}
