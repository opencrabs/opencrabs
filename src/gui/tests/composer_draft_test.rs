//! Composer attachments follow the conversation they were attached to (#3233).
//!
//! These are real `Editor` methods, not source pins: a switch files the
//! outgoing state, opens the other conversation empty, then restores its own
//! attachments on return. Reply chips and recorded voice takes stay per-turn.

use crate::editor::{Attachment, Editor};
use opencrabs::ui_core::composer::ComposerDraft;
use std::path::PathBuf;

fn draft(text: &str, paths: &[&str]) -> ComposerDraft {
    ComposerDraft {
        text: text.to_string(),
        cursor: text.len(),
        history_index: None,
        history_stash: String::new(),
        attachments: paths.iter().map(PathBuf::from).collect(),
    }
}

#[gpui::test]
fn attachment_only_draft_survives_switching_away_and_back(cx: &mut gpui::TestAppContext) {
    let temp = tempfile::tempdir().expect("temporary attachments");
    let a = temp.path().join("a.png");
    let b = temp.path().join("b.png");
    std::fs::write(&a, b"a").expect("write A attachment");
    std::fs::write(&b, b"b").expect("write B attachment");
    let a_string = a.to_string_lossy().into_owned();
    let b_string = b.to_string_lossy().into_owned();

    let editor = cx.new(|cx| Editor::new(cx));
    editor.update(cx, |editor, cx| {
        editor.restore_state(draft("", &[&a_string]), cx);
        assert_eq!(
            editor.attachments,
            vec![Attachment::from_path(a.clone()).unwrap()]
        );

        let outgoing = editor.take_draft(cx);
        assert!(editor.content.is_empty());
        assert!(editor.attachments.is_empty(), "leaving clears the field");
        assert_eq!(outgoing.text, "");
        assert_eq!(outgoing.attachments, vec![a.clone()]);

        // B is another conversation: it has neither A's text nor A's file.
        editor.begin_conversation(cx);
        assert!(editor.is_empty());
        editor.restore_state(draft("B text", &[&b_string]), cx);
        assert_eq!(editor.attachments[0].path, b);

        editor.take_draft(cx);
        editor.begin_conversation(cx);
        editor.restore_state(outgoing, cx);
        assert_eq!(editor.content, "");
        assert_eq!(editor.attachments[0].path, a);
        assert_eq!(editor.attachments.len(), 1);
    });
}

#[gpui::test]
fn pane_draft_capture_and_restore_use_the_same_attachment_state(cx: &mut gpui::TestAppContext) {
    // Pane parking calls take_draft and open_pane_state calls restore_state.
    // Exercise that exact pair on a fresh editor, as a split pane would.
    let temp = tempfile::tempdir().expect("temporary attachment");
    let path = temp.path().join("pane.png");
    std::fs::write(&path, b"pane").expect("write attachment");
    let path_string = path.to_string_lossy().into_owned();

    let editor = cx.new(|cx| Editor::new(cx));
    let stored = editor.update(cx, |editor, cx| {
        editor.restore_state(draft("pane text", &[&path_string]), cx);
        editor.take_draft(cx)
    });
    assert_eq!(stored.attachments, vec![path.clone()]);

    let parked = cx.new(|cx| Editor::new(cx));
    parked.update(cx, |editor, cx| {
        editor.restore_state(stored, cx);
        assert_eq!(editor.content, "pane text");
        assert_eq!(editor.attachments[0].path, path);
    });
}

#[gpui::test]
fn a_missing_attachment_is_not_restored_as_a_dead_chip(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| Editor::new(cx));
    editor.update(cx, |editor, cx| {
        editor.restore_state(draft("text", &["/a/file/that/does/not/exist.png"]), cx);
        assert_eq!(editor.content, "text");
        assert!(
            editor.attachments.is_empty(),
            "the attachment picker never accepted missing files; restore cannot either"
        );
    });
}

#[gpui::test]
fn switching_still_drops_reply_and_voice_state(cx: &mut gpui::TestAppContext) {
    let editor = cx.new(|cx| Editor::new(cx));
    editor.update(cx, |editor, cx| {
        editor.voice_draft = Some(crate::editor::VoiceDraft {
            text: "draft take".to_string(),
            clip: PathBuf::from("take.ogg"),
            seconds: 1.0,
            levels: vec![0.5],
        });
        editor.voice_send_on_land = true;
        editor.voice_cancel_on_land = true;
        // A reply is a window-selected message. Its identity is per
        // conversation, so begin_conversation remains its clearing point.
        let reply_source = include_str!("../editor.rs");
        let begin = reply_source
            .split("pub fn begin_conversation")
            .nth(1)
            .expect("begin_conversation exists");
        assert!(begin.contains("self.reply = None;"));
        editor.begin_conversation(cx);
        assert!(editor.voice_draft.is_none());
        assert!(!editor.voice_send_on_land);
        assert!(!editor.voice_cancel_on_land);
        assert!(editor.attachments.is_empty());
    });
}
