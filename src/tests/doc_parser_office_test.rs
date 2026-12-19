//! Office read-back for parse_document and the shared preview core (#3487).
//!
//! A generated .pptx must read back so a deck can be verified: slides in
//! numeric order under headers, paragraph breaks kept, core.xml metadata
//! recovered. The DOCX/Excel/legacy cores were lifted out of the async
//! parse_* wrappers into free functions so the GUI/TUI preview can share them
//! through office_text_sync; these tests pin both the new PPTX path and that
//! the lift did not change DOCX. Fixtures are minimal OOXML zips built here,
//! so nothing depends on a host python-pptx stack.

use crate::brain::tools::doc_parser::{DocParserTool, office_text_sync};
use crate::brain::tools::{Tool, ToolExecutionContext};
use serde_json::json;
use std::io::Write;
use uuid::Uuid;

/// Write a zip of (entry name, body) pairs, the house fixture pattern.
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

/// One slide's XML: each paragraph is an a:p with a single a:t run.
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

/// One DOCX document.xml: each paragraph is a w:p with a single w:t run.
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

fn core_xml(title: &str, author: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title><dc:creator>{author}</dc:creator></cp:coreProperties>"#
    )
}

/// Slides read back in numeric order (1, 2, 10), not ZIP entry order, with
/// headers, paragraph breaks and core.xml metadata (#3487).
#[tokio::test]
async fn pptx_reads_slides_back_in_numeric_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("deck.pptx");
    // Entry order scrambled (10, 1, 2) to prove the sort is numeric.
    write_zip(
        &path,
        &[
            ("ppt/slides/slide10.xml", &slide_xml(&["Gamma"])),
            (
                "ppt/slides/slide1.xml",
                &slide_xml(&["Alpha", "Alpha second line"]),
            ),
            ("ppt/slides/slide2.xml", &slide_xml(&["Beta"])),
            ("docProps/core.xml", &core_xml("Deck Title", "Deck Author")),
        ],
    );

    let tool = DocParserTool;
    let context = ToolExecutionContext::new(Uuid::new_v4());
    let input = json!({"path": path.to_str().unwrap(), "include_metadata": true});
    let result = tool.execute(input, &context).await.unwrap();
    assert!(result.success, "{:?}", result.error);
    let out = &result.output;

    let i1 = out.find("=== Slide 1 ===").expect("slide 1 header");
    let i2 = out.find("=== Slide 2 ===").expect("slide 2 header");
    let i10 = out.find("=== Slide 10 ===").expect("slide 10 header");
    assert!(i1 < i2 && i2 < i10, "slides out of numeric order: {out}");
    assert!(out.find("Alpha").unwrap() < out.find("Beta").unwrap());
    assert!(out.find("Beta").unwrap() < out.find("Gamma").unwrap());
    // a:p paragraph break inside slide 1.
    assert!(out.contains("Alpha\nAlpha second line"), "{out}");
    // core.xml metadata read back, slide count as page_count.
    assert!(out.contains("Deck Title"), "{out}");
    assert!(out.contains("Deck Author"), "{out}");
    assert!(out.contains("\"page_count\": 3"), "{out}");
}

/// A slide with no text runs emits no header (#3487).
#[tokio::test]
async fn pptx_skips_slides_with_no_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("deck.pptx");
    write_zip(
        &path,
        &[
            ("ppt/slides/slide1.xml", &slide_xml(&["Only text slide"])),
            ("ppt/slides/slide2.xml", &slide_xml(&[])),
        ],
    );
    let text = office_text_sync(&path).expect("pptx extracts");
    assert!(text.contains("=== Slide 1 ==="), "{text}");
    assert!(text.contains("Only text slide"), "{text}");
    assert!(
        !text.contains("=== Slide 2 ==="),
        "empty slide must not emit a header: {text}"
    );
}

/// The DOCX core lift preserved read-back: text, paragraph break, metadata.
#[tokio::test]
async fn docx_read_back_survives_the_core_lift() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("doc.docx");
    write_zip(
        &path,
        &[
            (
                "word/document.xml",
                &docx_xml(&["Hello DOCX", "Second paragraph"]),
            ),
            ("docProps/core.xml", &core_xml("Doc Title", "Doc Author")),
        ],
    );

    let tool = DocParserTool;
    let context = ToolExecutionContext::new(Uuid::new_v4());
    let input = json!({"path": path.to_str().unwrap(), "include_metadata": true});
    let result = tool.execute(input, &context).await.unwrap();
    assert!(result.success, "{:?}", result.error);
    assert!(
        result.output.contains("Hello DOCX\nSecond paragraph"),
        "{}",
        result.output
    );
    assert!(result.output.contains("Doc Title"), "{}", result.output);
    assert!(result.output.contains("Doc Author"), "{}", result.output);
}

/// office_text_sync returns PPTX text only, no metadata pane (#3487).
#[test]
fn office_text_sync_returns_pptx_text_without_metadata() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("deck.pptx");
    write_zip(
        &path,
        &[
            ("ppt/slides/slide1.xml", &slide_xml(&["Sync slide"])),
            ("docProps/core.xml", &core_xml("T", "A")),
        ],
    );
    let text = office_text_sync(&path).expect("pptx extracts");
    assert!(text.contains("=== Slide 1 ==="), "{text}");
    assert!(text.contains("Sync slide"), "{text}");
    assert!(
        !text.contains("=== Document Metadata ==="),
        "sync path returns text only: {text}"
    );
}

/// office_text_sync routes DOCX through the same lifted core (#3487).
#[test]
fn office_text_sync_returns_docx_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("doc.docx");
    write_zip(
        &path,
        &[("word/document.xml", &docx_xml(&["Sync docx body"]))],
    );
    let text = office_text_sync(&path).expect("docx extracts");
    assert!(text.contains("Sync docx body"), "{text}");
}

/// A non-Office extension is rejected, not silently read as text (#3487).
#[test]
fn office_text_sync_rejects_non_office_extension() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "plain").expect("write");
    let err = office_text_sync(&path).unwrap_err();
    assert!(
        err.to_string().contains("Unsupported Office format"),
        "{err}"
    );
}
