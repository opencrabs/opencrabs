//! A Finder drop puts a folder's path in the composer as text (#3491).
//!
//! Files keep the attachment-chip door; a folder is not a file the agent can
//! read, so its local path goes in as plain text the user can reference. The
//! GUI test binary does not enable GPUI's test-support feature, so these tests
//! exercise the pure partition and text builder, and pin the real drop wiring
//! as source text.

use crate::editor::{folder_reference_text, split_drop_paths};
use std::path::PathBuf;

const EDITOR: &str = include_str!("../editor.rs");
const RENDER: &str = include_str!("../dashboard_render.rs");
const SCREENS: &str = include_str!("../dashboard_screens.rs");
const TURNS: &str = include_str!("../dashboard_turns.rs");

#[test]
fn a_drop_sorts_files_from_folders() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let file = temp.path().join("note.txt");
    std::fs::write(&file, "x").expect("write the file");
    let folder = temp.path().join("project");
    std::fs::create_dir(&folder).expect("make the folder");

    let (files, dirs) = split_drop_paths(vec![file.clone(), folder.clone()]);
    assert_eq!(files, vec![file], "a real file stays a chip");
    assert_eq!(dirs, vec![folder], "a folder becomes text");
}

#[test]
fn a_folder_becomes_its_plain_local_path() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let folder = temp.path().join("project");
    std::fs::create_dir(&folder).expect("make the folder");
    assert_eq!(
        folder_reference_text(std::slice::from_ref(&folder)),
        folder.display().to_string(),
        "the text is the path itself, no marker and no quotes"
    );
}

#[test]
fn multiple_folders_are_space_separated() {
    let a = PathBuf::from("/tmp/a");
    let b = PathBuf::from("/tmp/b");
    assert_eq!(
        folder_reference_text(&[a, b]),
        "/tmp/a /tmp/b",
        "each folder stays a distinct reference"
    );
}

#[test]
fn no_folders_means_no_text() {
    assert_eq!(folder_reference_text(&[]), "");
}

#[test]
fn a_path_that_is_neither_file_nor_folder_is_ignored() {
    let temp = tempfile::tempdir().expect("temporary directory");
    let missing = temp.path().join("gone");
    let (files, dirs) = split_drop_paths(vec![missing]);
    assert!(files.is_empty(), "a path to nowhere is not a chip");
    assert!(dirs.is_empty(), "a path to nowhere is not a reference");
}

#[test]
fn the_drop_handler_inserts_folder_text_on_the_focused_composer() {
    let drop = RENDER
        .split(".on_drop::<ExternalPaths>")
        .nth(1)
        .and_then(|rest| rest.split(".on_mouse_up(").next())
        .expect("the ExternalPaths drop handler");
    assert!(
        drop.contains("this.composer_entity(cx)"),
        "the drop targets the focused pane, not a remote override"
    );
    assert!(
        drop.contains("attach_dropped_paths"),
        "the drop routes folders to text, not only files to chips"
    );
}

#[test]
fn the_drop_overlay_stays_up_while_the_drag_is_live() {
    // The drag-move listener arms the overlay and the drop clears it. That
    // listener sees every move of the drag, folder or file alike, so the
    // tint cannot depend on what the drag carries.
    let arm = RENDER
        .split(".on_drag_move::<ExternalPaths>(")
        .nth(1)
        .and_then(|rest| rest.split(".on_drop::<ExternalPaths>(").next())
        .expect("the ExternalPaths drag-move listener");
    assert!(
        arm.contains("this.drag_seen = true;"),
        "a drag move arms the overlay"
    );
    // macOS sends no move while the pointer pauses, so a freshness timer
    // dropped the tint under a hand that stopped over the window. The live
    // drag decides instead.
    let active = SCREENS
        .split("pub(crate) fn file_drag_active(&self, cx: &App) -> bool {")
        .nth(1)
        .and_then(|rest| rest.split('\n    }').next())
        .expect("file_drag_active");
    assert!(
        active.contains("self.drag_seen && cx.has_active_drag()"),
        "the overlay follows the live drag, not a timer"
    );
    assert!(
        !active.contains("from_millis("),
        "no freshness window may time a paused drag out"
    );
    // The overlay is painted while that says yes, and the poll tick clears
    // the flag once gpui lets the drag go.
    assert!(
        RENDER.contains("if self.file_drag_active(cx) {"),
        "the overlay paints on the live-drag answer"
    );
    let retire = TURNS
        .split("if self.drag_seen && !cx.has_active_drag() {")
        .nth(1)
        .and_then(|rest| rest.split('\n').nth(1))
        .expect("the poll tick retires the flag");
    assert_eq!(
        retire.trim(),
        "self.drag_seen = false;",
        "a drag that left the window never tints it again"
    );
}

#[test]
fn the_drop_method_attaches_files_and_inserts_folder_text() {
    let method = EDITOR
        .split("pub fn attach_dropped_paths(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("attach_dropped_paths is one method");
    assert!(
        method.contains("split_drop_paths(paths)"),
        "files and folders are partitioned"
    );
    assert!(
        method.contains("self.attach_paths(files)"),
        "files keep the chip door"
    );
    assert!(
        method.contains("folder_reference_text(&dirs)"),
        "folders become their path text"
    );
    assert!(
        method.contains("self.replace_text_in_range(None, &text, window, cx)"),
        "the text goes in through the same door paste uses"
    );
}
