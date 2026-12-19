//! The reader's `edit`, read as text (#3506).
//!
//! A file clicked in the transcript opened the document reader, which could
//! show a markdown file and nothing more. The built-in editor (#3163) did the
//! whole job, rich document, edit face, `cmd-s`, but only `!vi` could reach
//! it. The rules here pin the door between the two.

use crate::dashboard_source::DASHBOARD;

/// The reader's own module, which is not in the dashboard concat.
const PREVIEW: &str = include_str!("../preview.rs");

#[test]
fn the_actions_row_offers_edit_before_open_and_reveal() {
    let row = PREVIEW
        .find("pub fn actions_row(")
        .expect("the actions row left the reader");
    let body = &PREVIEW[row..];
    let edit = body
        .find("action_button(\"preview-edit\", \"edit\", edit)")
        .expect("the row no longer draws an edit button");
    let open = body
        .find("action_button(\"preview-open\"")
        .expect("the row lost its open button");
    assert!(edit < open, "edit must come first in the row");
}

#[test]
fn the_edit_click_reaches_the_readers_own_method() {
    let render = DASHBOARD
        .find("pub(crate) fn preview_body(")
        .expect("the reader's body left the dashboard");
    let body = &DASHBOARD[render..];
    let call = body
        .find("this.edit_previewed_file(path.clone(), cx)")
        .expect("the edit button no longer calls the reader's edit");
    let slot = body
        .find("can_edit.then_some(edit_file)")
        .expect("the gate no longer decides the row's edit slot");
    assert!(
        call < slot,
        "the click must be wired before the row is built"
    );
}

#[test]
fn the_reader_comes_down_before_the_editor_opens() {
    let method = DASHBOARD
        .find("fn edit_previewed_file(")
        .expect("the reader lost its way into the editor");
    let body = &DASHBOARD[method..];
    let close = body
        .find("self.close_preview();")
        .expect("the reader stays up under the editor");
    let open = body
        .find("self.open_editor(None, preview::edit_command(&path), cx)")
        .expect("the edit no longer opens the built-in editor on the shown file");
    assert!(
        close < open,
        "the reader must close before the editor opens"
    );
}

#[test]
fn a_fetched_copy_a_missing_file_and_no_conversation_get_no_edit() {
    let gate = DASHBOARD
        .find("let can_edit = open.can_edit()")
        .expect("the edit is no longer gated on what is on screen");
    let body = &DASHBOARD[gate..];
    let end = body
        .find("can_edit.then_some(edit_file)")
        .expect("the gate no longer feeds the row's edit slot");
    let gate = &body[..end];
    for clause in [
        "open.path.exists()",
        "self.chat_state.session().is_some()",
        "!preview::is_fetched_copy(&open.path, &opencrabs::config::opencrabs_home())",
    ] {
        assert!(gate.contains(clause), "the edit gate lost `{clause}`");
    }
}
