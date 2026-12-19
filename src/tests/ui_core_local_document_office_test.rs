//! Office routing in the bounded document loader (#3487).
//!
//! Office archives are binary, so the loader extracts their text through the
//! shared brain core (office_text_sync) instead of reading bytes as UTF-8,
//! then applies the same character cap and truncated flag. A corrupt archive
//! is an Extraction error, not InvalidUtf8. Fixtures are minimal OOXML zips
//! built here, so nothing depends on a host python stack.

use crate::ui_core::local_document::{DocumentKind, DocumentLoadError, load, load_with_limits};
use std::io::Write;

fn write_zip(path: &std::path::Path, entries: &[(&str, &str)]) {
    let file = std::fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    for (name, body) in entries {
        writer.start_file(*name, options).expect("start zip entry");
        writer.write_all(body.as_bytes()).expect("write zip entry");
    }
    writer.finish().expect("finish zip");
}

fn slide_xml(paragraphs: &[&str]) -> String {
    let paras: String = paragraphs
        .iter()
        .map(|t| format!("<a:p><a:r><a:t>{t}</a:t></a:r></a:p>"))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody>{paras}</p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    )
}

fn docx_xml(paragraphs: &[&str]) -> String {
    let paras: String = paragraphs
        .iter()
        .map(|t| format!("<w:p><w:r><w:t>{t}</w:t></w:r></w:p>"))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{paras}</w:body></w:document>"#
    )
}

/// The loader extracts DOCX text and paragraph breaks, not raw archive bytes.
#[test]
fn loader_extracts_docx_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("doc.docx");
    write_zip(
        &path,
        &[(
            "word/document.xml",
            &docx_xml(&["Extracted DOCX", "second para"]),
        )],
    );
    let loaded = load(&path).expect("docx extracts");
    assert_eq!(loaded.text, "Extracted DOCX\nsecond para");
    assert!(!loaded.truncated);
}

/// The loader extracts PPTX slides in numeric order under headers (#3487).
#[test]
fn loader_extracts_pptx_slides_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("deck.pptx");
    // Entry order scrambled (2 before 1) to prove the numeric sort.
    write_zip(
        &path,
        &[
            ("ppt/slides/slide2.xml", &slide_xml(&["Beta"])),
            ("ppt/slides/slide1.xml", &slide_xml(&["Alpha"])),
        ],
    );
    let loaded = load(&path).expect("pptx extracts");
    assert!(loaded.text.contains("=== Slide 1 ==="), "{}", loaded.text);
    assert!(loaded.text.contains("=== Slide 2 ==="), "{}", loaded.text);
    assert!(
        loaded.text.find("Alpha").unwrap() < loaded.text.find("Beta").unwrap(),
        "{}",
        loaded.text
    );
    assert!(!loaded.truncated);
}

/// A corrupt archive is an Extraction error, not InvalidUtf8 (#3487).
#[test]
fn loader_reports_a_corrupt_archive_as_extraction_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("broken.pptx");
    std::fs::write(&path, b"this is not a zip").expect("write");
    match load(&path) {
        Err(DocumentLoadError::Extraction(message)) => assert!(!message.is_empty()),
        other => panic!("corrupt archive must be an Extraction error, got {other:?}"),
    }
}

/// The character cap applies to extracted Office text and keeps whole
/// codepoints, marking the document truncated (#3487).
#[test]
fn office_char_cap_marks_truncated_and_keeps_whole_codepoints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("doc.docx");
    write_zip(&path, &[("word/document.xml", &docx_xml(&["aé🦀b"]))]);
    let loaded = load_with_limits(&path, 100, 3).expect("docx extracts");
    assert_eq!(loaded.text, "aé🦀");
    assert!(loaded.truncated);
}

/// A non-Office binary stays out of the reader; Office routing did not widen
/// the text list (#3487, #3462).
#[test]
fn office_routing_does_not_make_pdf_or_png_documents() {
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new("sheet.pdf")),
        None
    );
    assert_eq!(
        DocumentKind::of_path(std::path::Path::new("photo.png")),
        None
    );
}
