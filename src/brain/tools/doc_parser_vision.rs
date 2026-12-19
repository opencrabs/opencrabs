//! The reading half of the hybrid PDF read behind `parse_document` (#3384).
//!
//! Takes the page routes `doc_parser_pdf` worked out and acts on them. A page
//! routed to vision is rendered on its own and read through the same
//! `analyze_image` backend the agent's own image tool uses. Nothing fails the
//! call: a page that will not render keeps its text, and one that is rendered
//! but not read comes back with its image path.
//!
//! The visual pages are read several at a time (#3392) and put back in page
//! order, so the answer is laid out exactly as it was when they were read one
//! after another.

use super::doc_parser_pdf::{
    MAX_VISION_PAGES, NO_VISION, PageOutcome, PdfMode, ReadPlan, VisionRead, assemble, route_pages,
    vision_prompt,
};
use super::error::{Result, ToolError};
use super::provider_vision::ProviderVisionTool;
use super::r#trait::{Tool, ToolExecutionContext, ToolResult};
use crate::config::Config;
use crate::utils::file_extract::is_vision_available;
use crate::utils::pdf_graphics::load_document;
use crate::utils::pdf_text_layer::{NoTextLayer, read_text_layer};
use futures::StreamExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the text layer may take to read before `hybrid` stops waiting for
/// it and sends every page to vision. A scanned book keeps the text reader
/// busy for minutes on pages that are going to vision anyway.
const LAYER_TIMEOUT: Duration = Duration::from_secs(60);

/// How long one page's vision read may take before `read_page` stops waiting
/// and keeps the render (#3387). A detached or headless provider call can hang
/// forever; without this bound one stuck page wedges the whole document and
/// the agent sits in Running until it is killed.
const VISION_TIMEOUT: Duration = Duration::from_secs(120);

/// How long one page may take to render before `read_page` gives up on it.
/// The render is local CPU work; a minute is generous for a single page.
const RENDER_TIMEOUT: Duration = Duration::from_secs(60);

/// How many visual pages are read at once (#3392).
///
/// One page is one network round trip. Read one after another, 20 pages cost
/// 20 round trips end to end and the call is held for their sum. Four in
/// flight cuts that wait to about a quarter. The number stays small on
/// purpose: every provider has a rate limit, and twenty image requests at
/// once turn a slow read into a refused one.
const VISION_CONCURRENCY: usize = 4;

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
    context: &ToolExecutionContext,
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
        Ok(Ok(layer)) => layer,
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

    // One reader for the whole call. `ProviderVisionTool` resolves its
    // candidates per request, so a config edit made mid-call still shows up.
    let config = Config::current();
    let vision_configured = is_vision_available(&config);
    let vision_tool = vision_configured.then(|| vision_tool(&config));

    let render_dir = render_dir(path);

    // Two passes. The first decides every page's place, in page order and
    // before any read starts. The second reads the visual pages several at a
    // time and drops each read into the slot the first pass reserved for it.
    let (mut placed, jobs) = plan_outcomes(&plan, mode);
    let reads = read_vision_pages(path, &render_dir, vision_tool.as_ref(), context, &jobs).await;
    for (job, read) in jobs.iter().zip(reads) {
        placed[job.slot] = Some(PageOutcome::Vision {
            page: job.page,
            text: job.text.clone(),
            read,
        });
    }
    let outcomes = placed
        .into_iter()
        .map(|slot| slot.expect("every page was given its place in page order"))
        .collect::<Vec<PageOutcome>>();

    let answer = assemble(path, mode, &plan, &outcomes, vision_configured);
    Ok(Some((answer, plan.page_count)))
}

/// One visual page on its way to the vision model.
struct VisionJob {
    /// Index of the page in the plan, so its read lands back in page order.
    slot: usize,
    /// Page number, 1-indexed, as the caller names it.
    page: usize,
    /// The page's own text layer, kept for the outcome.
    text: String,
    /// What the vision model is asked about the page.
    prompt: String,
}

/// Give every page its place, in page order, and list the visual pages that
/// are read now.
///
/// Sequential and pure on purpose. The page cap counts pages in page order,
/// so which pages are left for the next call must not depend on which read
/// happened to finish first. A page that is read now gets an empty slot here
/// and its outcome when the read returns.
fn plan_outcomes(plan: &ReadPlan, mode: PdfMode) -> (Vec<Option<PageOutcome>>, Vec<VisionJob>) {
    let mut placed = vec![None; plan.pages.len()];
    let mut jobs = Vec::new();
    let mut sent = 0usize;
    for (slot, page) in plan.pages.iter().enumerate() {
        let Some(reason) = page.vision.as_deref() else {
            placed[slot] = Some(PageOutcome::Text {
                page: page.page,
                text: page.text.clone(),
            });
            continue;
        };
        if sent == MAX_VISION_PAGES {
            placed[slot] = Some(PageOutcome::Deferred {
                page: page.page,
                text: page.text.clone(),
            });
            continue;
        }
        sent += 1;
        tracing::info!("[PDF Read] page {} goes to vision, {reason}", page.page);
        jobs.push(VisionJob {
            slot,
            page: page.page,
            text: page.text.clone(),
            prompt: vision_prompt(mode, &page.text),
        });
    }
    (placed, jobs)
}

/// Read every visual page of one call, at most [`VISION_CONCURRENCY`] at a
/// time, and hand the reads back in job order (#3392).
async fn read_vision_pages(
    path: &Path,
    render_dir: &Path,
    vision_tool: Option<&ProviderVisionTool>,
    context: &ToolExecutionContext,
    jobs: &[VisionJob],
) -> Vec<VisionRead> {
    run_ordered(jobs.len(), VISION_CONCURRENCY, |index| {
        let job = &jobs[index];
        read_page(
            path,
            job.page,
            render_dir,
            vision_tool,
            context,
            &job.prompt,
        )
    })
    .await
}

/// Run `job` for every index in `0..count` with at most `limit` in flight,
/// and give the results back in index order however long each one took.
///
/// `buffered` is what keeps the order: it polls up to `limit` futures at once
/// and still yields the first one first.
async fn run_ordered<T, F, Fut>(count: usize, limit: usize, job: F) -> Vec<T>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = T>,
{
    futures::stream::iter(0..count)
        .map(job)
        .buffered(limit)
        .collect()
        .await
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

/// The vision reader one call uses, built the way the `analyze_image` tool is
/// registered: provider candidates resolved per request by the tool itself,
/// and the Gemini fallback attached when it is configured, so a page is read
/// by exactly what the agent's own image tool would read it with. Never a
/// weaker chain than that.
fn vision_tool(config: &Config) -> ProviderVisionTool {
    let mut tool = ProviderVisionTool::new();
    // Gemini stays the LAST resort, attached when configured so a page is
    // still read if every provider candidate fails.
    if config.image.vision.enabled
        && let Some(key) = config
            .image
            .vision
            .api_key
            .clone()
            .filter(|k| !k.is_empty())
    {
        tool = tool.with_gemini_fallback(key, config.image.vision.model.clone());
    }
    tool
}

/// Render one page and, when a vision reader is configured, read it. Nothing
/// fails the call: a page that will not render keeps the render error, and
/// one that is rendered but not read keeps its image path.
async fn read_page(
    path: &Path,
    page: usize,
    render_dir: &Path,
    vision_tool: Option<&ProviderVisionTool>,
    context: &ToolExecutionContext,
    prompt: &str,
) -> VisionRead {
    // A directory of its own for every page. A failed render cleans its
    // directory out, and a shared one would take the pages read before it.
    let page_dir = render_dir
        .join(format!("page_{page:04}"))
        .to_string_lossy()
        .to_string();
    let path_owned = path.to_path_buf();
    // The render is local CPU work, but a stuck pdfium call must not wedge the
    // document either (#3387). Stop waiting on timeout; the thread runs out on
    // its own, like the text layer above.
    let image = match tokio::time::timeout(
        RENDER_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            crate::utils::pdf_vision::render_pdf_page(
                path_owned.to_str().unwrap_or_default(),
                page,
                &page_dir,
            )
        }),
    )
    .await
    {
        Ok(joined) => {
            joined.unwrap_or_else(|error| Err(format!("the render task failed: {error}")))
        }
        Err(_) => {
            tracing::warn!(
                "[PDF Read] page {page} of {} not rendered within {} s",
                path.display(),
                RENDER_TIMEOUT.as_secs()
            );
            Err(format!(
                "the page render timed out after {} s",
                RENDER_TIMEOUT.as_secs()
            ))
        }
    };

    let image = match image {
        Ok(image) => image,
        Err(error) => {
            tracing::warn!(
                "[PDF Read] page {page} of {} could not be rendered: {error}",
                path.display()
            );
            return VisionRead::Unread {
                error: format!("the page could not be rendered ({error})"),
                rendered: None,
            };
        }
    };

    let Some(tool) = vision_tool else {
        return VisionRead::Unread {
            error: NO_VISION.to_string(),
            rendered: Some(image),
        };
    };
    let input = serde_json::json!({
        "image": image.to_string_lossy(),
        "question": prompt,
    });
    read_rendered_bounded(tool.execute(input, context), image, page, VISION_TIMEOUT).await
}

/// Read a rendered page through vision, bounded by `bound`. A detached or
/// headless provider call can hang forever; without a bound one stuck page
/// wedges the whole document (#3387). On timeout the render is kept and the
/// page comes back `Unread`. Generic over the execute future so the timeout
/// path is testable without a live provider.
async fn read_rendered_bounded<F>(
    execute: F,
    image: PathBuf,
    page: usize,
    bound: Duration,
) -> VisionRead
where
    F: std::future::Future<Output = Result<ToolResult>>,
{
    match tokio::time::timeout(bound, execute).await {
        Ok(Ok(result)) if result.success => VisionRead::Read(result.output),
        Ok(Ok(result)) => {
            let error = result
                .error
                .unwrap_or_else(|| "the vision call returned nothing".to_string());
            tracing::warn!("[PDF Read] page {page} was not read by vision: {error}");
            VisionRead::Unread {
                error,
                rendered: Some(image),
            }
        }
        Ok(Err(error)) => {
            tracing::warn!("[PDF Read] page {page} was not read by vision: {error}");
            VisionRead::Unread {
                error: format!("the vision call failed: {error}"),
                rendered: Some(image),
            }
        }
        Err(_) => {
            tracing::warn!(
                "[PDF Read] page {page} vision read not finished within {} s, keeping the render",
                bound.as_secs()
            );
            VisionRead::Unread {
                error: format!("the vision read timed out after {} s", bound.as_secs()),
                rendered: Some(image),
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

#[cfg(test)]
mod tests {
    use super::super::doc_parser_pdf::{
        MAX_VISION_PAGES, PageOutcome, PagePlan, PdfMode, ReadPlan,
    };
    use super::{
        ToolResult, VISION_CONCURRENCY, VisionRead, plan_outcomes, read_rendered_bounded,
        run_ordered,
    };
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// A read plan in page order. `true` sends that page to vision.
    fn plan_of(visual: &[bool]) -> ReadPlan {
        ReadPlan {
            pages: visual
                .iter()
                .enumerate()
                .map(|(slot, to_vision)| PagePlan {
                    page: slot + 1,
                    text: format!("text of page {}", slot + 1),
                    vision: to_vision.then(|| "the page is mostly graphics".to_string()),
                })
                .collect(),
            layer: Ok(()),
            missing: Vec::new(),
            page_count: visual.len(),
        }
    }

    fn is_deferred(slot: &Option<PageOutcome>) -> bool {
        matches!(slot, Some(PageOutcome::Deferred { .. }))
    }

    /// The first pages are given the longest waits, so the order is only kept
    /// when the results wait for their turn.
    #[tokio::test]
    async fn reads_come_back_in_page_order_however_long_each_took() {
        let reads = run_ordered(5, VISION_CONCURRENCY, |index| async move {
            let wait = 40 - (index as u64) * 8;
            tokio::time::sleep(Duration::from_millis(wait)).await;
            index
        })
        .await;

        assert_eq!(reads, vec![0, 1, 2, 3, 4]);
    }

    /// The limit is used: more than one page is in flight, never more than
    /// the limit.
    #[tokio::test]
    async fn no_more_than_the_limit_are_in_flight() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let busiest = Arc::new(AtomicUsize::new(0));

        let reads = run_ordered(9, VISION_CONCURRENCY, |index| {
            let in_flight = Arc::clone(&in_flight);
            let busiest = Arc::clone(&busiest);
            async move {
                let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                busiest.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                in_flight.fetch_sub(1, Ordering::SeqCst);
                index
            }
        })
        .await;

        assert_eq!(reads, (0..9).collect::<Vec<_>>());
        let peak = busiest.load(Ordering::SeqCst);
        assert!(
            peak <= VISION_CONCURRENCY,
            "{peak} pages were in flight at once"
        );
        assert!(
            peak > 1,
            "the pages were read one after another (peak {peak})"
        );
    }

    /// The page cap counts in page order: the pages past it are left for the
    /// next call, whichever of the reads came back first.
    #[test]
    fn the_page_cap_counts_in_page_order() {
        let visual = [true; MAX_VISION_PAGES + 2];
        let (placed, jobs) = plan_outcomes(&plan_of(&visual), PdfMode::Hybrid);

        let last_read = jobs.last().map(|job| job.page);
        assert_eq!(jobs.len(), MAX_VISION_PAGES);
        assert_eq!(last_read, Some(MAX_VISION_PAGES));
        assert!(placed[MAX_VISION_PAGES..].iter().all(is_deferred));
    }

    /// A text page takes its place at once and is never a job, so the jobs
    /// keep the order of their pages.
    #[test]
    fn text_pages_take_their_place_at_once() {
        let (placed, jobs) = plan_outcomes(&plan_of(&[false, true, false, true]), PdfMode::Hybrid);

        let slots: Vec<usize> = jobs.iter().map(|job| job.slot).collect();
        assert_eq!(slots, vec![1, 3]);
        assert!(matches!(
            &placed[0],
            Some(PageOutcome::Text { page: 1, .. })
        ));
        assert!(matches!(
            &placed[2],
            Some(PageOutcome::Text { page: 3, .. })
        ));
        assert!(placed[1].is_none() && placed[3].is_none());
    }

    /// A vision read that never comes back is bounded: the page degrades to
    /// Unread keeping its render, instead of wedging the whole call (#3387).
    #[tokio::test]
    async fn a_hanging_vision_read_degrades_to_unread_keeping_the_render() {
        let image = PathBuf::from("/tmp/page_0001.png");
        let never = std::future::pending::<super::Result<ToolResult>>();
        let read = read_rendered_bounded(never, image.clone(), 1, Duration::from_millis(5)).await;
        match read {
            VisionRead::Unread { error, rendered } => {
                assert!(error.contains("timed out"), "{error}");
                assert_eq!(rendered, Some(image));
            }
            other => panic!("a hanging read should degrade to Unread, got {other:?}"),
        }
    }

    /// A read that finishes in time still maps through: success becomes Read,
    /// so the bound did not change the happy path (#3387).
    #[tokio::test]
    async fn a_vision_read_that_finishes_in_time_still_maps_through() {
        let image = PathBuf::from("/tmp/page_0001.png");
        let done = async {
            Ok::<_, super::ToolError>(ToolResult::success("the page says hello".to_string()))
        };
        let read = read_rendered_bounded(done, image, 1, Duration::from_secs(5)).await;
        assert_eq!(read, VisionRead::Read("the page says hello".to_string()));
    }
}
