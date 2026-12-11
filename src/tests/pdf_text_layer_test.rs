//! Tests for `utils::pdf_text_layer`: when a PDF's text layer is trusted to
//! stand in for a vision call, and when a single page of it is read as garbage.
//!
//! The PDFs are built here with `lopdf` and read by the real text reader, so
//! the count and blank rules are exercised against what `pdf-extract` returns
//! for a page and not against a mock of it.

use super::pdf_page_graphics_test::{PageSpec, pdf_with_pages};
use crate::utils::pdf_text_layer::{
    GARBAGE_JUNK_SHARE_MIN, NoTextLayer, is_garbage, junk_share, read_text_layer,
};

/// A page that prints `text` in the standard Latin font.
fn text_page(text: &str) -> PageSpec {
    PageSpec {
        content: format!("BT /F1 12 Tf 10 50 Td ({text}) Tj ET"),
        xobjects: Vec::new(),
        media_box: None,
    }
}

/// A page with no content stream at all.
fn empty_page() -> PageSpec {
    PageSpec {
        content: String::new(),
        xobjects: Vec::new(),
        media_box: None,
    }
}

/// `count` private-use code points, which is what a font with no usable
/// character map decodes to.
fn private_use(count: usize) -> String {
    (0..count)
        .map(|offset| char::from_u32(0xE000 + offset as u32).expect("a private-use code point"))
        .collect()
}

#[test]
fn a_layer_with_one_string_per_page_is_read_in_page_order() {
    let pdf = pdf_with_pages(&[text_page("first page"), text_page("second page")]);
    let layer = read_text_layer(&pdf, 2).expect("the layer is read");
    assert_eq!(layer.pages.len(), 2);
    assert!(layer.pages[0].contains("first page"), "{:?}", layer.pages);
    assert!(layer.pages[1].contains("second page"), "{:?}", layer.pages);
}

#[test]
fn a_blank_page_between_text_pages_does_not_void_the_layer() {
    let pdf = pdf_with_pages(&[
        text_page("first page"),
        empty_page(),
        text_page("third page"),
    ]);
    let layer = read_text_layer(&pdf, 3).expect("the layer is read");
    assert!(layer.pages[1].trim().is_empty(), "{:?}", layer.pages);
    assert!(layer.pages[2].contains("third page"), "{:?}", layer.pages);
}

/// The reader stops at the first page it cannot read. A layer that came back
/// short cannot be paired with the document's pages.
#[test]
fn a_layer_shorter_than_the_document_is_refused() {
    let pdf = pdf_with_pages(&[text_page("first page")]);
    assert_eq!(
        read_text_layer(&pdf, 70),
        Err(NoTextLayer::PageCountMismatch {
            text_pages: 1,
            pdf_pages: 70,
        })
    );
}

#[test]
fn a_layer_longer_than_the_document_is_refused() {
    let pdf = pdf_with_pages(&[text_page("first page"), text_page("second page")]);
    assert_eq!(
        read_text_layer(&pdf, 1),
        Err(NoTextLayer::PageCountMismatch {
            text_pages: 2,
            pdf_pages: 1,
        })
    );
}

#[test]
fn a_layer_in_which_no_page_holds_a_character_is_refused() {
    let pdf = pdf_with_pages(&[empty_page(), text_page("   ")]);
    assert_eq!(read_text_layer(&pdf, 2), Err(NoTextLayer::Blank));
}

#[test]
fn a_file_the_reader_cannot_open_is_unreadable() {
    assert_eq!(
        read_text_layer(b"not a pdf", 1),
        Err(NoTextLayer::Unreadable)
    );
}

// --- garbage ----------------------------------------------------------------

#[test]
fn a_layer_of_private_use_code_points_is_garbage() {
    assert!(is_garbage(&private_use(400)));
}

#[test]
fn a_layer_of_replacement_characters_is_garbage() {
    assert!(is_garbage(&"\u{FFFD}".repeat(400)));
}

#[test]
fn a_few_broken_ligatures_do_not_make_a_page_garbage() {
    // One junk code point in a hundred, ten times under the floor.
    let page = format!("{}{}", "word ".repeat(400), private_use(20));
    assert!(
        (junk_share(&page) - 0.01).abs() < 1e-3,
        "{}",
        junk_share(&page)
    );
    assert!(!is_garbage(&page));
}

#[test]
fn the_garbage_floor_is_inclusive() {
    let at = format!("{}aaaaaaaaa", private_use(1));
    assert_eq!(junk_share(&at), GARBAGE_JUNK_SHARE_MIN);
    assert!(is_garbage(&at));

    let below = format!("{}aaaaaaaaaa", private_use(1));
    assert!(junk_share(&below) < GARBAGE_JUNK_SHARE_MIN);
    assert!(!is_garbage(&below));
}

#[test]
fn line_and_tab_breaks_are_not_junk() {
    assert_eq!(junk_share("first line\n\tsecond line\r\n\u{0C}"), 0.0);
}

#[test]
fn a_page_with_no_characters_has_no_junk() {
    assert_eq!(junk_share(""), 0.0);
    assert!(!is_garbage(""));
}
