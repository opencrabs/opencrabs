//! The routing half of the hybrid PDF read behind `parse_document` (#3384).
//!
//! A PDF page is read one of two ways. A page that carries only text comes
//! back as text. A page that carries a figure, a drawing or a photograph is
//! rendered on its own and read by the configured vision model, because none
//! of what is drawn is in its text layer.
//!
//! Which page goes where is measured in [`crate::utils::pdf_graphics`] and
//! [`crate::utils::pdf_text_layer`]. This module routes the pages of one call
//! and lays the pages out in the answer, in the reading blocks ported from
//! insight_forge `handlers/pdf_reading_blocks.rs`. It is plain data in and
//! out, so it is checked without a renderer or a vision model. The reading
//! itself is `doc_parser_vision`.

use super::doc_parser::parse_page_range;
use super::provider_vision::VISION_SETUP_HINT;
use crate::utils::pdf_graphics::page_graphics;
use crate::utils::pdf_text_layer::{NoTextLayer, TextLayer, is_garbage, junk_share};
use lopdf::ObjectId;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Visual pages read in one call. Each is a render and a vision call, so a
/// document with more figures than this is read over several calls: the pages
/// past the limit are named in the answer for `page_range`.
pub(crate) const MAX_VISION_PAGES: usize = 20;

/// Why a visual page is not read until the vision call lands.
pub(crate) const NO_VISION: &str = "no vision model is configured";

/// Why `vision` mode sends a page to the vision model.
const VISION_MODE_REASON: &str = "every page is read by vision in this mode";

/// Label on a page measured to carry nothing a visual reading could add.
/// Ported from insight_forge `pdf_reading_blocks::text_only_reading_block`.
pub(crate) const TEXT_ONLY_LABEL: &str = "text layer, read directly out of the PDF and exact character for character. This page was measured to carry no drawing, diagram or photograph, so it was not also read visually";

/// Label on the text layer of a page that was also read visually. Ported from
/// insight_forge `pdf_reading_blocks::page_reading_block`.
pub(crate) const LAYER_AUTHORITY_LABEL: &str = "text layer, read directly out of the PDF and exact character for character. Where any visual reading of this page (the whole page, a section or a figure) disagrees with it about a number, a word or a reference, this one is correct";

/// Label on a page that has no text layer to stand on.
pub(crate) const NO_LAYER_LABEL: &str =
    "no usable text layer, so the visual reading of this page is the only source of its text";

/// How a PDF is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PdfMode {
    /// The text layer alone, which is what the tool returned before `mode`.
    Text,
    /// The default. Text pages as text, and every page that carries a figure
    /// read by the vision model.
    Hybrid,
    /// Every requested page read by the vision model.
    Vision,
}

impl PdfMode {
    /// The mode `value` names. `None` when it is empty or names none, which
    /// the caller reads as the default instead of failing the call.
    pub(crate) fn parse(value: Option<&str>) -> Option<Self> {
        match value?.trim().to_ascii_lowercase().as_str() {
            "hybrid" => Some(Self::Hybrid),
            "vision" => Some(Self::Vision),
            "text" => Some(Self::Text),
            _ => None,
        }
    }

    /// The name the answer's header states the mode under.
    fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Hybrid => "hybrid",
            Self::Vision => "vision",
        }
    }
}

/// The pages a call asks for: `pages` and `page_range` merged, sorted and
/// deduplicated. Empty means every page.
pub(crate) fn requested_pages(pages: &[usize], page_range: Option<&str>) -> Vec<usize> {
    let mut requested = pages.to_vec();
    if let Some(spec) = page_range {
        requested.extend(parse_page_range(spec));
    }
    requested.sort_unstable();
    requested.dedup();
    requested
}

/// What one page needs, decided before anything is read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PagePlan {
    /// Page number, 1-indexed, as the caller names it.
    pub page: usize,
    /// The page's own text layer. Empty when the document has none, or when
    /// the layer decoded to noise.
    pub text: String,
    /// Why the page must be read by vision, or `None` when its text is the
    /// whole page.
    pub vision: Option<String>,
}

/// Every page a call asked for, in page order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReadPlan {
    pub pages: Vec<PagePlan>,
    /// `Err` when the document's text layer could not be paired with its
    /// pages, which sends every page to vision.
    pub layer: Result<(), NoTextLayer>,
    /// Requested page numbers the document does not have.
    pub missing: Vec<usize>,
    /// Pages in the document, requested or not.
    pub page_count: usize,
}

/// Route every page a call asked for.
///
/// `requested` is the sorted, deduplicated page list the caller passed, and
/// empty means the whole document. `layer` is the document's text layer,
/// refused as a whole when it cannot be paired with the pages: a string that
/// cannot be tied to a page number is worse than no string.
pub(crate) fn route_pages(
    document: &lopdf::Document,
    requested: &[usize],
    mode: PdfMode,
    layer: Result<TextLayer, NoTextLayer>,
) -> ReadPlan {
    let page_ids = document.get_pages();
    let page_count = page_ids.len();
    let (targets, missing): (Vec<usize>, Vec<usize>) = if requested.is_empty() {
        ((1..=page_count).collect(), Vec::new())
    } else {
        requested
            .iter()
            .copied()
            .partition(|page| (1..=page_count).contains(page))
    };

    let pages = targets
        .into_iter()
        .map(|page| {
            let mut text = match &layer {
                Ok(layer) => layer.pages.get(page - 1).cloned().unwrap_or_default(),
                Err(_) => String::new(),
            };
            let vision = match (&layer, mode) {
                (Err(reason), _) => Some(no_text_layer_reason(reason)),
                (Ok(_), PdfMode::Vision) => Some(VISION_MODE_REASON.to_string()),
                (Ok(_), PdfMode::Text) => None,
                (Ok(_), PdfMode::Hybrid) => {
                    if is_garbage(&text) {
                        // Noise is no authority on digits and no fallback, so
                        // it is dropped here rather than carried.
                        let reason = format!(
                            "its text layer is garbage, {:.0}% junk characters",
                            junk_share(&text) * 100.0
                        );
                        text = String::new();
                        Some(reason)
                    } else {
                        hybrid_reason(document, &page_ids, page, &text)
                    }
                }
            };
            PagePlan { page, text, vision }
        })
        .collect();

    let layer_state = match &layer {
        Ok(_) => Ok(()),
        Err(reason) => Err(*reason),
    };
    ReadPlan {
        pages,
        layer: layer_state,
        missing,
        page_count,
    }
}

/// Why `hybrid` sends this page to vision, or `None` when its text is the
/// whole page.
fn hybrid_reason(
    document: &lopdf::Document,
    page_ids: &BTreeMap<u32, ObjectId>,
    page: usize,
    text: &str,
) -> Option<String> {
    let Some(page_id) = page_ids.get(&(page as u32)).copied() else {
        // Unreachable for a page number the document has. Kept as a vision
        // call anyway: a page that cannot be measured must not be the reason
        // a drawing is dropped.
        return Some("the page could not be measured".to_string());
    };
    page_graphics(document, page_id).vision_reason(text)
}

/// Why the document's text layer cannot stand in for a vision call, in the
/// words the answer's header uses.
fn no_text_layer_reason(reason: &NoTextLayer) -> String {
    match reason {
        NoTextLayer::Unreadable => "the text reader could not read the file".to_string(),
        NoTextLayer::PageCountMismatch {
            text_pages,
            pdf_pages,
        } => {
            format!("it holds {text_pages} pages for a document of {pdf_pages}")
        }
        NoTextLayer::Blank => "no page of it holds a character of text".to_string(),
        NoTextLayer::TimedOut => "the text reader did not finish in time".to_string(),
    }
}

/// What became of a page that needed vision.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum VisionRead {
    /// The page was not read. `rendered` is its page image when one was
    /// produced.
    Unread {
        error: String,
        rendered: Option<PathBuf>,
    },
}

/// One page as a call returns it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PageOutcome {
    /// A page whose text layer is the whole page.
    Text { page: usize, text: String },
    /// A page that needed vision and was sent there.
    Vision {
        page: usize,
        text: String,
        read: VisionRead,
    },
    /// A page that needed vision and was left for the next call.
    Deferred { page: usize, text: String },
}

/// The text layer block of a page sent to vision, or the line saying it has
/// none. Either way the page says which it is.
fn layer_block(page: usize, text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        format!("[Page {page} - {NO_LAYER_LABEL}.]\n")
    } else {
        format!("[Page {page} - {LAYER_AUTHORITY_LABEL}.]\n{text}\n\n")
    }
}

/// The pages of a list as `page_range` takes them: `1, 5, 7`.
fn page_list(pages: &[usize]) -> String {
    pages
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Lay the pages out as the answer: a header naming the path taken and the
/// page counts, then every page under its `--- Page N ---` marker with a block
/// saying how it was read.
pub(crate) fn assemble(
    path: &Path,
    mode: PdfMode,
    plan: &ReadPlan,
    outcomes: &[PageOutcome],
) -> String {
    let mut text_pages = 0usize;
    let mut read_pages = 0usize;
    let mut unread_pages: Vec<usize> = Vec::new();
    let mut deferred_pages: Vec<usize> = Vec::new();
    let mut body = String::new();

    for outcome in outcomes {
        match outcome {
            PageOutcome::Text { page, text } => {
                text_pages += 1;
                body.push_str(&format!(
                    "--- Page {page} ---\n[Page {page} - {TEXT_ONLY_LABEL}.]\n"
                ));
                body.push_str(text.trim());
                body.push_str("\n\n");
            }
            PageOutcome::Vision { page, text, read } => {
                body.push_str(&format!("--- Page {page} ---\n"));
                body.push_str(&layer_block(*page, text));
                // Until the vision call lands, every visual page comes back
                // unread.
                let VisionRead::Unread { error, rendered } = read;
                unread_pages.push(*page);
                body.push_str(&format!(
                    "[Page {page} - visual reading of the rendered page: not read, {error}."
                ));
                if let Some(rendered) = rendered {
                    let rendered = rendered.to_string_lossy();
                    body.push_str(&format!(
                        " The page is rendered at {rendered}; call \
                         analyze_image(image='{rendered}') to read it."
                    ));
                }
                body.push_str("]\n\n");
            }
            PageOutcome::Deferred { page, text } => {
                deferred_pages.push(*page);
                body.push_str(&format!("--- Page {page} ---\n"));
                body.push_str(&layer_block(*page, text));
                body.push_str(&format!(
                    "[Page {page} - visual reading of the rendered page: not read this call, \
                     the limit of {MAX_VISION_PAGES} visual pages per call was reached.]\n\n"
                ));
            }
        }
    }

    let path_taken = match (&plan.layer, mode) {
        (Err(reason), _) => format!(
            "no usable text layer, {}, so every page is read by vision",
            no_text_layer_reason(reason)
        ),
        (Ok(()), PdfMode::Vision) => "every requested page is read by vision".to_string(),
        (Ok(()), _) => {
            "text pages kept as text, a page that carries a drawing is read by vision".to_string()
        }
    };
    let mut out = format!(
        "[PDF read: {} mode, {path_taken}. {} page(s): {text_pages} as text, {read_pages} read \
         by vision, {} not read, {} left for a later call.]\n",
        mode.as_str(),
        outcomes.len(),
        unread_pages.len(),
        deferred_pages.len()
    );

    if !plan.missing.is_empty() {
        out.push_str(&format!(
            "[Requested pages not present in document ({} total): {:?}]\n",
            plan.page_count, plan.missing
        ));
    }
    if !deferred_pages.is_empty() {
        out.push_str(&format!(
            "[{} page(s) need vision and were not read this call, the limit being {}: {}. \
             Call parse_document(path='{}', page_range='{}') to read them.]\n",
            deferred_pages.len(),
            MAX_VISION_PAGES,
            page_list(&deferred_pages),
            path.display(),
            page_list(&deferred_pages)
        ));
    }
    if !unread_pages.is_empty() {
        out.push_str(&format!(
            "[{NO_VISION}, so {} page(s) were rendered and not read: {}. Call \
             parse_document(path='{}', page_range='{}', mode='vision') to try again. \
             {VISION_SETUP_HINT}]\n",
            unread_pages.len(),
            page_list(&unread_pages),
            path.display(),
            page_list(&unread_pages)
        ));
    }

    out.push_str(&body);
    out.trim_end().to_string()
}
