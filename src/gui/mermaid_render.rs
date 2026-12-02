//! Diagram renders for the window's document surfaces (#3266).
//!
//! The paint path in `transcript.rs` only reads the shared cache, so the work
//! that fills it lives here: one pass per poll tick over the document on
//! screen, asking for any diagram that has no cached answer yet. Rendering
//! happens on a worker thread with its own small Tokio runtime, the same
//! shape as the model fetch, because GPUI hands the window no Tokio context.

use opencrabs::mermaid::{self, MermaidOutcome};

use super::*;

/// Diagrams requested at most during one tick. A document with a hundred
/// fences should not fire a hundred sockets the moment it opens.
const MERMAID_FETCH_BUDGET: usize = 3;

impl Dashboard {
    /// Start a render for every diagram in the open document that has no
    /// cached answer. Idempotent: the module's in-flight guard refuses a
    /// second request for a source already being fetched, so a tick per
    /// repaint costs a cache lookup, not a socket.
    pub(crate) fn spawn_mermaid_fetches(&mut self) {
        let mut sources: Vec<String> = Vec::new();
        let mut collect = |blocks: &[markdown::MdBlock]| {
            for block in blocks {
                if let markdown::MdBlock::Diagram { source } = block
                    && !sources.iter().any(|known| known == source)
                {
                    sources.push(source.clone());
                }
            }
        };
        if let Some(document) = self.preview_document.as_ref()
            && let preview_document::DocumentStatus::Ready(parsed) = &document.status
        {
            collect(&parsed.blocks);
        }
        for dialog in self.editor_dialogs.values() {
            if let Some((_, blocks)) = dialog.preview_cache.as_ref() {
                collect(blocks);
            }
        }
        sources.retain(|source| mermaid::cache_get(source).is_none());
        sources.truncate(MERMAID_FETCH_BUDGET);
        for source in sources {
            spawn_render(source);
        }
    }

    /// True when a diagram render landed since the last tick, so the window
    /// repaints and the paint path reads the SVG out of the cache.
    pub(crate) fn poll_mermaid(&mut self) -> bool {
        let stamp = mermaid::render_stamp();
        if stamp == self.mermaid_stamp {
            return false;
        }
        self.mermaid_stamp = stamp;
        true
    }
}

/// One render on its own thread. The outcome is cached by the module itself
/// and the render stamp is bumped there, which is what the poll tick watches;
/// the thread has nothing to hand back.
fn spawn_render(source: String) {
    let spawned = std::thread::Builder::new()
        .name("gui-mermaid".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    logging::error(&format!("mermaid worker runtime: {error}"));
                    return;
                }
            };
            // `fetch_svg` answers `None` when another fetch already owns this
            // source; it also caches the outcome and bumps the stamp.
            match runtime.block_on(mermaid::fetch_svg(&source)) {
                Some(MermaidOutcome::Svg(_)) => {}
                Some(MermaidOutcome::ParseError(note)) => {
                    logging::info(&format!("mermaid: renderer rejected a diagram: {note}"))
                }
                Some(MermaidOutcome::Transport(note)) => {
                    logging::warn(&format!("mermaid: render failed: {note}"))
                }
                None => {}
            }
        });
    if let Err(error) = spawned {
        logging::error(&format!("mermaid worker thread: {error}"));
    }
}
