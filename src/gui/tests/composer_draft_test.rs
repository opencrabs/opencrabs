//! Composer attachments follow the conversation they were attached to (#3233).
//!
//! The GUI test binary does not enable GPUI's test-support feature. These
//! tests therefore exercise the pure draft state and pin the real Editor
//! methods that move that state across a conversation switch.

use crate::editor::Attachment;
use opencrabs::ui_core::composer::ComposerDraft;
use std::path::PathBuf;

const EDITOR: &str = include_str!("../editor.rs");

fn draft(text: &str, paths: &[&str]) -> ComposerDraft {
    ComposerDraft {
        text: text.to_string(),
        cursor: text.len(),
        history_index: None,
        history_stash: String::new(),
        attachments: paths.iter().map(PathBuf::from).collect(),
    }
}

fn method<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(&format!("pub fn {name}"))
        .unwrap_or_else(|| panic!("missing Editor method {name}"));
    let rest = &source[start..];
    rest.find("\n    pub fn ")
        .map(|end| &rest[..end])
        .unwrap_or(rest)
}

#[test]
fn attachment_only_draft_survives_switching_away_and_back() {
    let stored = draft("", &["a.png"]);
    assert!(!stored.is_empty(), "an attachment alone is a real draft");
    assert_eq!(stored.attachments, vec![PathBuf::from("a.png")]);

    let capture = method(EDITOR, "draft");
    assert!(
        capture.contains("attachments: self.attachments.iter().map(|a| a.path.clone()).collect()")
    );
    let restore = method(EDITOR, "restore_state");
    assert!(restore.contains(".filter_map(Attachment::from_path)"));
}

#[test]
fn pane_draft_capture_and_restore_use_the_same_attachment_state() {
    let take = method(EDITOR, "take_draft");
    assert!(take.contains("let draft = self.draft();"));
    assert!(take.contains("self.attachments.clear();"));

    let restore = method(EDITOR, "restore_state");
    assert!(restore.contains("self.attachments = draft"));
    assert!(restore.contains(".attachments"));
}

#[test]
fn a_missing_attachment_is_not_restored_as_a_dead_chip() {
    let temp = tempfile::tempdir().expect("temporary attachment directory");
    let missing = temp.path().join("missing.png");
    assert!(Attachment::from_path(missing).is_none());

    let restore = method(EDITOR, "restore_state");
    assert!(restore.contains(".filter_map(Attachment::from_path)"));
}

#[test]
fn switching_still_drops_reply_and_voice_state() {
    let begin = method(EDITOR, "begin_conversation");
    for needle in [
        "self.attachments.clear();",
        "self.voice_draft = None;",
        "self.reply = None;",
        "self.voice_send_on_land = false;",
        "self.voice_cancel_on_land = false;",
    ] {
        assert!(begin.contains(needle), "begin_conversation drops {needle}");
    }
}
