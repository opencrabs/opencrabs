//! The gate that decides which tool calls run under the probe window, and
//! what a detached one is called (#3390).

use crate::brain::agent::service::tool_loop::{may_detach, tool_call_labels, tool_detach_receipt};
use serde_json::json;

#[test]
fn only_the_two_enrolled_tools_can_detach() {
    assert!(may_detach("analyze_image", &json!({})));
    assert!(may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.pdf" })
    ));
    for name in [
        "grep",
        "bash",
        "read_file",
        "web_search",
        "analyze_images",
        "",
    ] {
        let input = json!({ "path": "/docs/spec.pdf", "image": "/tmp/photo.png" });
        assert!(!may_detach(name, &input), "{name} must stay inline");
    }
}

#[test]
fn parse_document_detaches_for_the_pdf_branch_that_reads_pages() {
    // No mode is the tool's default, and that may read pages.
    assert!(may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.pdf" })
    ));
    assert!(may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.pdf", "mode": "vision" })
    ));
    assert!(may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.pdf", "mode": "hybrid" })
    ));
    // A mode the tool does not know reads as its default too.
    assert!(may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.pdf", "mode": "quick" })
    ));
    // The extension is matched without regard to case, like the tool's own.
    assert!(may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.PDF" })
    ));
}

#[test]
fn parse_document_stays_inline_for_the_text_layer_and_other_formats() {
    assert!(!may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.pdf", "mode": "text" })
    ));
    // The tool reads the mode without regard to case or padding.
    assert!(!may_detach(
        "parse_document",
        &json!({ "path": "/docs/spec.pdf", "mode": " TEXT " })
    ));
    for path in [
        "/docs/spec.docx",
        "/docs/spec.txt",
        "/docs/spec.pdf.txt",
        "spec",
    ] {
        let input = json!({ "path": path, "mode": "vision" });
        assert!(!may_detach("parse_document", &input), "{path}");
    }
    assert!(!may_detach("parse_document", &json!({})));
}

#[test]
fn labels_name_the_tool_and_what_it_was_pointed_at() {
    let (label, detail) = tool_call_labels("analyze_image", &json!({ "image": "/tmp/photo.png" }));
    assert_eq!(label, "analyze_image /tmp/photo.png");
    assert_eq!(detail, "analyze_image /tmp/photo.png");

    let (label, detail) = tool_call_labels("parse_document", &json!({ "path": "/docs/spec.pdf" }));
    assert_eq!(label, "parse_document /docs/spec.pdf");
    assert_eq!(detail, "parse_document /docs/spec.pdf");
}

#[test]
fn label_is_cut_to_fit_a_row_and_the_detail_keeps_the_whole_path() {
    let path = format!("/tmp/{}.pdf", "x".repeat(200));
    let (label, detail) = tool_call_labels("parse_document", &json!({ "path": path }));
    assert_eq!(label.chars().count(), 61);
    assert!(label.ends_with('…'));
    assert!(label.starts_with("parse_document /tmp/xxxx"));
    assert_eq!(detail, format!("parse_document {path}"));
}

#[test]
fn a_label_with_no_subject_is_just_the_tool() {
    let (label, detail) = tool_call_labels("analyze_image", &json!({ "question": "what" }));
    assert_eq!(label, "analyze_image");
    assert_eq!(detail, "analyze_image");
}

#[test]
fn receipt_tells_the_turn_the_result_is_still_coming() {
    let receipt = tool_detach_receipt("analyze_image /tmp/photo.png");
    assert!(receipt.starts_with("Started in the background: analyze_image /tmp/photo.png\n"));
    assert!(receipt.contains("the result is delivered to this session when the call ends"));
    assert!(receipt.contains("No need to poll or wait"));
    // A tool call writes no log, so the receipt must not promise the status
    // file a detached command's receipt points at.
    assert!(!receipt.contains("tasks_list"));
    assert!(!receipt.contains("exit code"));
}

/// A detached call answers with a receipt, not with the tool's content. The
/// model meets that receipt unannounced unless the tool's own description
/// says it can happen, so every tool that can detach warns about it. Both
/// tools registered under `analyze_image` are checked: either one can be
/// the active tool, by configuration.
#[test]
fn every_tool_that_can_detach_says_so_in_its_description() {
    use crate::brain::tools::Tool;
    use crate::brain::tools::analyze_image::AnalyzeImageTool;
    use crate::brain::tools::doc_parser::DocParserTool;
    use crate::brain::tools::provider_vision::ProviderVisionTool;

    let gemini_tool = AnalyzeImageTool::new(String::new(), "gemini-test".to_string());
    let provider_tool = ProviderVisionTool::new();
    let descriptions = [
        ("analyze_image (Gemini)", gemini_tool.description()),
        ("analyze_image (provider)", provider_tool.description()),
        ("parse_document", DocParserTool.description()),
    ];
    for (tool, description) in descriptions {
        assert!(
            description.contains("detach"),
            "{tool}: must say the call can detach"
        );
        assert!(
            description.contains("receipt"),
            "{tool}: must name the receipt"
        );
        assert!(
            description.contains("delivered to this session"),
            "{tool}: must say where the result goes"
        );
    }
}
