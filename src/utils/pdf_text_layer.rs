//! The text layer of a PDF, and whether it can stand in for a vision call.
//!
//! `pdf-extract` hands back one string per page. A caller that takes those
//! strings without checking them against the document meets three failures,
//! and none of them reports itself:
//!
//! * **A short read.** `extract_text_from_mem_by_pages` stops at the first
//!   page it cannot read and returns what came before it. A document whose
//!   page 40 fails yields 39 strings, and a caller that trusts the count pairs
//!   every page number after it with the wrong text.
//! * **A blank layer.** A scanned document has a text layer in which no page
//!   holds a character. The layer exists, and delivered as text it is an
//!   empty document.
//! * **A garbage layer.** A font with no usable character map decodes to code
//!   points that are not text. The page passes every length check and
//!   delivers noise.
//!
//! The first two are checked once for the document, the third page by page.

/// Share of junk characters at or above which a page's text layer is read as
/// garbage.
///
/// A healthy layer holds almost none of these: a ligature that lost its
/// character map costs one code point in a few hundred. One broken font on a
/// page costs about half of them. The floor sits far above the first and far
/// below the second.
pub const GARBAGE_JUNK_SHARE_MIN: f64 = 0.1;

/// The text of every page of a document, in page order.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLayer {
    /// One entry per page. A page that holds no text is an empty string.
    pub pages: Vec<String>,
}

/// Why a document has no text layer that can stand in for a vision call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoTextLayer {
    /// The text reader could not read the file.
    Unreadable,
    /// The text reader returned `text_pages` pages for a document that has
    /// `pdf_pages`.
    PageCountMismatch { text_pages: usize, pdf_pages: usize },
    /// Not one page holds a character.
    Blank,
    /// The reader was still running when the caller stopped waiting for it.
    /// The reader cannot be interrupted, so the caller decides how long a
    /// document may take and reports the limit, not the document, as the
    /// reason (#3384).
    TimedOut,
}

/// Read the text layer of every page, refusing it when it cannot be paired
/// with the document's pages.
///
/// `pdf_pages` is the page count the document itself declares, which the
/// caller reads from the file and not from the text. The text is trusted only
/// when the reader returned exactly one string per page. The strings carry no
/// page numbers of their own, so anything else cannot be paired with a page.
pub fn read_text_layer(pdf_bytes: &[u8], pdf_pages: usize) -> Result<TextLayer, NoTextLayer> {
    let pages = pdf_extract::extract_text_from_mem_by_pages(pdf_bytes)
        .map_err(|_| NoTextLayer::Unreadable)?;
    if pages.len() != pdf_pages {
        return Err(NoTextLayer::PageCountMismatch {
            text_pages: pages.len(),
            pdf_pages,
        });
    }
    if pages.iter().all(|page| page.trim().is_empty()) {
        return Err(NoTextLayer::Blank);
    }
    Ok(TextLayer { pages })
}

/// Is this page's text layer garbage, so that reading it as text would deliver
/// noise?
///
/// This answers only the case a broken character map produces. A layer that
/// decodes into ordinary letters which happen to be the wrong ones looks like
/// text to every measurement here, and is not caught.
pub fn is_garbage(page_text: &str) -> bool {
    junk_share(page_text) >= GARBAGE_JUNK_SHARE_MIN
}

/// Fraction of a page's characters that are junk, 0.0 to 1.0. A page with no
/// characters reports 0.0: empty is the blank rule's answer, not this one's.
pub fn junk_share(page_text: &str) -> f64 {
    let mut characters = 0usize;
    let mut junk = 0usize;
    for character in page_text.chars() {
        characters += 1;
        junk += usize::from(is_junk(character));
    }
    if characters == 0 {
        return 0.0;
    }
    junk as f64 / characters as f64
}

/// Is this character something a broken character map emits and a text layer
/// does not: the replacement character, a private-use code point, or a control
/// character that is not a line or tab break?
fn is_junk(character: char) -> bool {
    if matches!(character, '\t' | '\n' | '\r' | '\u{0C}') {
        return false;
    }
    character == '\u{FFFD}'
        || character.is_control()
        || matches!(
            character,
            '\u{E000}'..='\u{F8FF}'
                | '\u{F0000}'..='\u{FFFFD}'
                | '\u{100000}'..='\u{10FFFD}'
        )
}
