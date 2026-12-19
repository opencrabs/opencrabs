use std::fs;

use crate::ui_core::local_document::{
    DocumentKind, DocumentLoadError, TEXT_EXTENSIONS, load, load_with_limits,
};
use crate::ui_core::scroll::{ScrollThumb, vertical_scroll_thumb};

#[test]
fn document_kind_keeps_markdown_and_reads_the_extension_case() {
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new("notes.MD")),
        Some(DocumentKind::Markdown)
    );
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new("notes.markdown")),
        Some(DocumentKind::Markdown)
    );
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new("notes.txt")),
        Some(DocumentKind::PlainText)
    );
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new("sheet.pdf")),
        None
    );
    assert_eq!(DocumentKind::of_path(std::path::Path::new("README")), None);
}

/// Every extension the terminal inlines on a paste previews in the window
/// (#3462). The list lived in the terminal alone, so `.json` was text there
/// and an empty card here.
#[test]
fn every_extension_in_the_shared_list_previews() {
    assert!(!TEXT_EXTENSIONS.is_empty());
    for &extension in TEXT_EXTENSIONS {
        let path = format!("report{extension}");
        let want = if extension == ".md" {
            DocumentKind::Markdown
        } else {
            DocumentKind::PlainText
        };
        assert_eq!(
            DocumentKind::of_path(std::path::Path::new(&path)),
            Some(want),
            "{extension} inlines in the terminal, so the window must preview it"
        );
    }
}

/// `.env` and `.gitignore` have no extension in a path's eyes: the whole name
/// is one, and both sit on the list the terminal inlines (#3462).
#[test]
fn a_dotfile_on_the_list_previews_by_its_whole_name() {
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new(".env")),
        Some(DocumentKind::PlainText)
    );
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new("configs/.gitignore")),
        Some(DocumentKind::PlainText)
    );
}

/// Office archives open in the reader as Office, case-insensitively (#3487).
#[test]
fn office_archives_preview_as_office() {
    for name in [
        "deck.pptx",
        "doc.docx",
        "legacy.doc",
        "sheet.xlsx",
        "macro.xlsm",
        "binary.xlsb",
        "old.xls",
        "calc.ods",
        "DECK.PPTX",
    ] {
        assert_eq!(
            DocumentKind::of_path(std::path::Path::new(name)),
            Some(DocumentKind::Office),
            "{name} must open in the document reader"
        );
    }
}

/// A wider list must not let a binary in as TEXT (#3462): pictures, a pdf and
/// a name without an extension stay out. Office archives are binary too, but
/// the reader extracts them, so they preview as Office rather than None (#3487).
#[test]
fn binary_and_unlisted_files_stay_out_of_the_preview() {
    for name in ["photo.png", "sheet.pdf", "README"] {
        assert_eq!(
            DocumentKind::of_path(std::path::Path::new(name)),
            None,
            "{name} must not preview as text"
        );
    }
}

/// The list is defined once, next to the kind that reads it, and the terminal
/// imports that one (#3462). Two lists drifted before: text there, no preview
/// here.
#[test]
fn the_terminal_reads_the_one_shared_list() {
    let kind = include_str!("../ui_core/local_document.rs");
    let state = include_str!("../tui/app/state.rs");
    let messaging = include_str!("../tui/app/messaging.rs");
    assert!(kind.contains("pub const TEXT_EXTENSIONS: &[&str]"));
    assert!(
        !state.contains("const TEXT_EXTENSIONS"),
        "the terminal must not keep a copy of the list"
    );
    assert!(
        messaging.contains("ui_core::local_document::TEXT_EXTENSIONS"),
        "the terminal's paste detection must read the shared list"
    );
}

#[test]
fn loader_reads_text_without_marking_it_truncated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("note.md");
    let source = "# Heading\n\nA **small** document.\n";
    fs::write(&path, source).expect("write document");

    let loaded = load(&path).expect("valid document loads");
    assert_eq!(loaded.text, source);
    assert!(!loaded.truncated);
}

#[test]
fn loader_reports_missing_paths_and_directories() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("missing.md");
    assert!(matches!(load(&missing), Err(DocumentLoadError::Io(_))));
    assert_eq!(load(dir.path()), Err(DocumentLoadError::NotAFile));
}

#[test]
fn loader_rejects_malformed_utf8() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("bad.txt");
    fs::write(&path, [b'a', 0xff, b'b']).expect("write invalid UTF-8");

    assert_eq!(load(&path), Err(DocumentLoadError::InvalidUtf8));
}

#[test]
fn byte_limit_drops_only_an_incomplete_trailing_codepoint() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("unicode.txt");
    fs::write(&path, "ééé").expect("write Unicode document");

    let loaded = load_with_limits(&path, 5, 100).expect("valid prefix loads");
    assert_eq!(loaded.text, "éé");
    assert!(loaded.truncated);
}

#[test]
fn character_limit_preserves_whole_codepoints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("unicode.txt");
    fs::write(&path, "aé🦀b").expect("write Unicode document");

    let loaded = load_with_limits(&path, 100, 3).expect("character cap applies");
    assert_eq!(loaded.text, "aé🦀");
    assert!(loaded.truncated);
}

#[test]
fn document_preview_gui_keeps_io_parsing_scrolling_and_lifetime_wired() {
    let dashboard = include_str!("../gui/dashboard_sessions.rs");
    assert!(dashboard.contains(".background_executor()"));
    assert!(dashboard.contains("preview_document::parse(&load_path, kind)"));
    assert!(dashboard.contains("document.matches(&path, generation)"));
    assert!(dashboard.contains("if visible && current"));
    assert!(dashboard.contains("self.preview_document = None;"));

    let document = include_str!("../gui/preview_document.rs");
    assert!(document.contains("scroll: ScrollHandle::new()"));
    assert!(document.contains(".overflow_y_scroll()"));
    assert!(document.contains(".track_scroll(&state.scroll)"));
    assert!(document.contains("DocumentStatus::Error"));
    assert!(document.contains("Preview truncated."));
    assert!(document.contains("markdown::blocks_flow"));
    assert!(document.contains(".h(px(height))"));
    assert!(document.contains(".on_mouse_down(MouseButton::Middle"));
    assert!(document.contains("preview-document-scrollbar"));
    assert!(document.contains("vertical_scroll_thumb("));

    let transcript = include_str!("../gui/transcript.rs");
    assert!(transcript.contains("md_parsed_blocks(parsed.as_slice(), look, selection, false)"));
    assert!(transcript.contains("pub(super) fn document_blocks"));
    assert!(
        transcript.contains("md_parsed_blocks(blocks, MdLook::body(USER_TEXT_SIZE), None, true)")
    );

    let preview = include_str!("../gui/preview.rs");
    // The body is a sequence, not a chain: content first, then the button row
    // when the caller minted one (#3053). Pinning the order keeps the actions
    // from sliding above the document they act on.
    let content_at = preview.find("shell = shell.child(content);");
    let actions_at = preview.find("shell = shell.child(actions);");
    assert!(
        content_at.is_some() && actions_at.is_some() && content_at < actions_at,
        "the preview shell no longer holds the content and then the actions"
    );
    assert!(preview.contains("modal_shell::render("));
    assert!(preview.contains("width_cap = if document_open { 1040.0 }"));
    assert!(preview.contains("PgUp PgDn"));
    assert!(preview.contains("Home End"));

    let keys = include_str!("../gui/dashboard_keys.rs");
    let main = concat!(
        include_str!("../gui/main.rs"),
        include_str!("../gui/app.rs"),
        include_str!("../gui/dashboard_render.rs"),
        include_str!("../gui/dashboard_state.rs"),
    );
    let middle = include_str!("../gui/middle_scroll.rs");
    let sessions = include_str!("../gui/dashboard_sessions.rs");
    assert!(keys.contains("self.preview_key(ev, window, cx);"));
    assert!(keys.contains("\"pageup\" | \"pagedown\""));
    assert!(keys.contains("\"home\" => Some(0.0)"));
    assert!(keys.contains("\"end\" => Some(-max)"));
    assert!(keys.contains("self.close_preview();"));
    assert!(main.contains("let document_height = (viewport.1 - 300.0).clamp(120.0, 620.0);"));
    assert!(main.contains("this.close_preview();"));
    assert!(sessions.contains("middle_scroll::MiddleScrollTarget::Preview"));
    assert!(middle.contains("MiddleScrollTarget::Preview"));
    assert!(middle.contains("move_scroll(&document.scroll, delta)"));
}

#[test]
fn document_scrollbar_tracks_the_reading_position() {
    assert_eq!(
        vertical_scroll_thumb(400.0, 1600.0, 0.0),
        Some(ScrollThumb {
            top: 0.0,
            height: 80.0
        })
    );
    assert_eq!(
        vertical_scroll_thumb(400.0, 1600.0, -800.0),
        Some(ScrollThumb {
            top: 160.0,
            height: 80.0
        })
    );
    assert_eq!(
        vertical_scroll_thumb(400.0, 1600.0, -1600.0),
        Some(ScrollThumb {
            top: 320.0,
            height: 80.0
        })
    );
}

#[test]
fn document_scrollbar_keeps_a_visible_thumb_and_hides_when_content_fits() {
    assert_eq!(
        vertical_scroll_thumb(400.0, 19_600.0, -19_600.0),
        Some(ScrollThumb {
            top: 376.0,
            height: 24.0
        })
    );
    assert_eq!(vertical_scroll_thumb(400.0, 0.0, 0.0), None);
    assert_eq!(vertical_scroll_thumb(0.0, 100.0, 0.0), None);
    assert_eq!(vertical_scroll_thumb(f32::NAN, 100.0, 0.0), None);
}
