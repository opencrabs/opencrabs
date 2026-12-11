//! The reading half of the hybrid PDF read behind `parse_document` (#3384).
//!
//! Takes the page routes `doc_parser_pdf` worked out and acts on them. A page
//! routed to vision is rendered on its own. Nothing fails the call: a page
//! that will not render keeps its text, and one that is rendered but not read
//! comes back with its image path.

use super::doc_parser_pdf::{
    MAX_VISION_PAGES, NO_VISION, PageOutcome, PdfMode, VisionRead, assemble, route_pages,
};
use super::error::{Result, ToolError};
use crate::utils::pdf_graphics::load_document;
use crate::utils::pdf_text_layer::{NoTextLayer, read_text_layer};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the text layer may take to read before `hybrid` stops waiting for
/// it and sends every page to vision. A scanned book keeps the text reader
/// busy for minutes on pages that are going to vision anyway.
const LAYER_TIMEOUT: Duration = Duration::from_secs(60);

/// Read a PDF with `mode` and lay the pages out. Returns the answer and the
/// document's page count.
///
/// `Ok(None)` comes back when the document does not open, so that no page can
/// be measured. That is the caller's cue to read it the way it did before
/// this existed.
pub(crate) async fn read_hybrid(
    path: &Path,
    requested: &[usize],
    mode: PdfMode,
) -> Result<Option<(String, usize)>> {
    let path_owned = path.to_path_buf();
    let requested = requested.to_vec();
    let opened = tokio::task::spawn_blocking(move || open_document(&path_owned))
        .await
        .map_err(|e| ToolError::Execution(format!("PDF routing task failed: {e}")))??;
    let Some(opened) = opened else {
        return Ok(None);
    };
    let Opened {
        bytes,
        document,
        page_count,
    } = opened;

    // The reader cannot be stopped. On timeout this stops waiting and the
    // thread runs out on its own.
    let layer = match tokio::time::timeout(
        LAYER_TIMEOUT,
        tokio::task::spawn_blocking(move || read_text_layer(&bytes, page_count)),
    )
    .await
    {
        Ok(Ok(layer)) => Ok(layer),
        Ok(Err(error)) => {
            tracing::warn!("[PDF Read] the text reader task died: {error}");
            Err(NoTextLayer::Unreadable)
        }
        Err(_) => {
            tracing::warn!(
                "[PDF Read] text layer not read within {} s, every requested page goes to \
                 vision",
                LAYER_TIMEOUT.as_secs()
            );
            Err(NoTextLayer::TimedOut)
        }
    };

    let plan = tokio::task::spawn_blocking(move || route_pages(&document, &requested, mode, layer))
        .await
        .map_err(|e| ToolError::Execution(format!("PDF routing task failed: {e}")))?;

    let render_dir = render_dir(path);
    let mut outcomes: Vec<PageOutcome> = Vec::with_capacity(plan.pages.len());
    let mut sent = 0usize;

    for page in &plan.pages {
        let Some(reason) = page.vision.as_deref() else {
            outcomes.push(PageOutcome::Text {
                page: page.page,
                text: page.text.clone(),
            });
            continue;
        };
        if sent == MAX_VISION_PAGES {
            outcomes.push(PageOutcome::Deferred {
                page: page.page,
                text: page.text.clone(),
            });
            continue;
        }
        sent += 1;
        tracing::info!("[PDF Read] page {} goes to vision, {reason}", page.page);
        let read = render_page(path, page.page, &render_dir).await;
        outcomes.push(PageOutcome::Vision {
            page: page.page,
            text: page.text.clone(),
            read,
        });
    }

    let answer = assemble(path, mode, &plan, &outcomes);
    Ok(Some((answer, plan.page_count)))
}

/// A document that opened: its bytes, its pages and how many there are.
struct Opened {
    bytes: Vec<u8>,
    document: lopdf::Document,
    page_count: usize,
}

/// Open the document for routing. `Ok(None)` when it does not open, in which
/// case no page can be measured.
fn open_document(path: &Path) -> Result<Option<Opened>> {
    let bytes = std::fs::read(path).map_err(ToolError::Io)?;
    let document = match load_document(&bytes) {
        Ok(document) => document,
        Err(error) => {
            tracing::warn!(
                "[PDF Read] {} would not open for routing ({error}); reading its text layer \
                 alone",
                path.display()
            );
            return Ok(None);
        }
    };
    let page_count = document.get_pages().len();
    Ok(Some(Opened {
        bytes,
        document,
        page_count,
    }))
}

/// Render one page, and say what became of it.
async fn render_page(path: &Path, page: usize, render_dir: &Path) -> VisionRead {
    // A directory of its own for every page. A failed render cleans its
    // directory out, and a shared one would take the pages read before it.
    let page_dir = render_dir
        .join(format!("page_{page:04}"))
        .to_string_lossy()
        .to_string();
    let path_owned = path.to_path_buf();
    let rendered = tokio::task::spawn_blocking(move || {
        crate::utils::pdf_vision::render_pdf_page(
            path_owned.to_str().unwrap_or_default(),
            page,
            &page_dir,
        )
    })
    .await
    .unwrap_or_else(|error| Err(format!("the render task failed: {error}")));

    match rendered {
        Ok(rendered) => VisionRead::Unread {
            error: NO_VISION.to_string(),
            rendered: Some(rendered),
        },
        Err(error) => {
            tracing::warn!(
                "[PDF Read] page {page} of {} could not be rendered: {error}",
                path.display()
            );
            VisionRead::Unread {
                error: format!("{NO_VISION}, and the page could not be rendered either ({error})"),
                rendered: None,
            }
        }
    }
}

/// Directory the page renders of one call go under. Fresh for every call, so
/// nothing removes a render another call is still pointing at.
fn render_dir(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("document");
    crate::config::opencrabs_home()
        .join("tmp")
        .join("pdf_pages")
        .join(format!("{}_{}", stem, uuid::Uuid::new_v4().simple()))
}
