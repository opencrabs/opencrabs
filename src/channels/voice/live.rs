//! Live transcription for the desktop composer (#3578).
//!
//! A streaming TinyASR `Session` fed 16 kHz chunks while a person records,
//! reporting read-only captions: the committed words and the open sentence.
//! The SENT message still comes from the batch path on stop; this is a preview
//! only. Gated behind `local-stt-tinyasr`, and only when TinyASR is the primary
//! STT, so a cloud setup keeps batch behavior and never opens a worker.
//!
//! The worker owns the engine's `Arc<Models>` and creates the `Session` inside
//! its own thread, so the borrow lives as long as the worker and no `Send`
//! bound on `Session` is needed. Plain types cross to the window: `Vec<f32>`
//! in, `LiveCaption` out.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use tinyasr::{Event, Options, Session, Word};

use super::service;
use super::tinyasr::join_words;
use crate::config::VoiceConfig;

/// The stack the live worker runs on: it builds a `Config`-shaped value and a
/// runtime, the same thin-stack hazard the transcription thread guards (#2452).
const STACK_BYTES: usize = 4 * 1024 * 1024;

/// One read-only caption update: the final words so far and the open sentence.
///
/// `committed` never changes once written; `partial` is replaced on every
/// update and clears when its words commit. The window paints committed solid
/// and partial dim. Both are plain text, so no model type crosses to the GUI.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveCaption {
    pub committed: String,
    pub partial: String,
}

/// One live transcription in flight.
///
/// Dropping it disconnects the feed: the worker finishes its session and
/// exits, so an abandoned recording never holds a worker for the life of the
/// window. `feed` returning false means the worker is gone (no engine, or a
/// failed start), and the capture thread stops teeing.
pub struct LiveTranscription {
    feed: Sender<Vec<f32>>,
    captions: Receiver<LiveCaption>,
}

impl LiveTranscription {
    /// Spawn the worker. Returns immediately; the engine is resolved off the
    /// UI thread, and an unavailable one simply closes the feed.
    pub fn start(cfg: VoiceConfig) -> Self {
        let (feed, feed_rx) = channel::<Vec<f32>>();
        let (cap_tx, captions) = channel::<LiveCaption>();
        // A failed spawn drops the closure, which drops feed_rx and cap_tx:
        // feed() then fails and try_next() stays empty, so the GUI falls back
        // to batch with no special case.
        if let Err(e) = thread::Builder::new()
            .name("voice-live-stt".into())
            .stack_size(STACK_BYTES)
            .spawn(move || run_worker(cfg, feed_rx, cap_tx))
        {
            tracing::warn!("live transcription worker did not start: {e}");
        }
        Self { feed, captions }
    }

    /// Hand the worker one 16 kHz mono chunk. False when it is gone.
    pub fn feed(&self, chunk: Vec<f32>) -> bool {
        self.feed.send(chunk).is_ok()
    }

    /// A clone of the feed sender for the capture thread to tee with (#3578).
    ///
    /// The worker finishes only when every sender drops: this clone lives on
    /// the capture thread, the original on the handle the window holds, so the
    /// session ends when the take is over and the handle is gone.
    pub fn feed_sender(&self) -> Sender<Vec<f32>> {
        self.feed.clone()
    }

    /// Take the next caption, if one has landed. Non-blocking.
    pub fn try_next(&self) -> Option<LiveCaption> {
        self.captions.try_recv().ok()
    }
}

/// The worker body: resolve the engine, hear the language on the first ~1s,
/// then stream every chunk through one session until the feed disconnects.
fn run_worker(cfg: VoiceConfig, feed: Receiver<Vec<f32>>, caps: Sender<LiveCaption>) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => return,
    };
    // None for a cloud primary or an unavailable machine: dropping feed_rx
    // here is what tells the capture thread to stop teeing.
    let engine = match runtime.block_on(service::live_tinyasr_engine(&cfg)) {
        Some(engine) => engine,
        None => return,
    };
    let models = engine.models();

    let mut committed: Vec<Word> = Vec::new();
    let mut partial: Vec<Word> = Vec::new();
    let mut last: Option<LiveCaption> = None;
    let mut session = None;
    let mut warmup: Vec<f32> = Vec::new();

    loop {
        let chunk = match feed.recv() {
            Ok(chunk) => chunk,
            // The window dropped the handle: the take is over, finish below.
            Err(_) => break,
        };
        if session.is_none() {
            warmup.extend_from_slice(&chunk);
            if warmup.len() < tinyasr::SAMPLE_RATE as usize {
                continue;
            }
            let lang = engine.pick_session_language(&warmup);
            match Session::new(&models, &lang, Options::default()) {
                Ok(mut opened) => {
                    let events = opened.push(&warmup);
                    let changed = apply_events(&mut committed, &mut partial, events);
                    warmup.clear();
                    session = Some(opened);
                    if changed && !emit(&committed, &partial, &mut last, &caps) {
                        return;
                    }
                }
                Err(_) => return,
            }
            continue;
        }
        let events = session.as_mut().unwrap().push(&chunk);
        let changed = apply_events(&mut committed, &mut partial, events);
        if changed && !emit(&committed, &partial, &mut last, &caps) {
            return;
        }
    }

    if let Some(session) = session.as_mut() {
        let events = session.finish();
        apply_events(&mut committed, &mut partial, events);
        let _ = emit(&committed, &partial, &mut last, &caps);
    }
}

/// Fold one push's events into the running word lists. Pure, so the caption
/// assembly is testable without a loaded model. Returns whether anything moved.
///
/// `Commit` appends final words and clears the open sentence (those words are
/// no longer partial). `Partial` replaces the open sentence with the newest
/// re-decode plus streaming tail. `Replace` (tinypar, at finish) rewrites the
/// committed text. `Eou` is a diagnostic and changes nothing.
fn apply_events(committed: &mut Vec<Word>, partial: &mut Vec<Word>, events: Vec<Event>) -> bool {
    let mut changed = false;
    for event in events {
        match event {
            Event::Commit(words) => {
                committed.extend(words);
                partial.clear();
                changed = true;
            }
            Event::Partial { open, tail } => {
                partial.clear();
                partial.extend(open);
                partial.extend(tail);
                changed = true;
            }
            Event::Replace(words) => {
                committed.clear();
                committed.extend(words);
                partial.clear();
                changed = true;
            }
            Event::Eou { .. } => {}
        }
    }
    changed
}

/// Send a caption when the text actually changed. False when the window is
/// gone (its receiver dropped), which is the worker's cue to stop.
fn emit(
    committed: &[Word],
    partial: &[Word],
    last: &mut Option<LiveCaption>,
    caps: &Sender<LiveCaption>,
) -> bool {
    let caption = LiveCaption {
        committed: join_words(std::iter::once(committed.to_vec())),
        partial: join_words(std::iter::once(partial.to_vec())),
    };
    if last.as_ref() == Some(&caption) {
        return true;
    }
    *last = Some(caption.clone());
    caps.send(caption).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str) -> Word {
        Word {
            text: text.to_string(),
            start: 0.0,
            end: 0.0,
            join: false,
        }
    }

    fn texts(words: &[Word]) -> Vec<&str> {
        words.iter().map(|w| w.text.as_str()).collect()
    }

    #[test]
    fn commit_appends_final_words_and_clears_the_open_sentence() {
        let mut committed = vec![word("Hello")];
        let mut partial = vec![word("world")];
        let changed = apply_events(
            &mut committed,
            &mut partial,
            vec![Event::Commit(vec![word("world")])],
        );
        assert!(changed);
        assert_eq!(texts(&committed), ["Hello", "world"]);
        assert!(partial.is_empty());
    }

    #[test]
    fn partial_replaces_the_open_sentence_and_keeps_committed() {
        let mut committed = vec![word("Hello")];
        let mut partial = vec![word("wor")];
        let changed = apply_events(
            &mut committed,
            &mut partial,
            vec![Event::Partial {
                open: vec![word("world")],
                tail: vec![word("again")],
            }],
        );
        assert!(changed);
        assert_eq!(texts(&partial), ["world", "again"]);
        assert_eq!(texts(&committed), ["Hello"]);
    }

    #[test]
    fn replace_rewrites_committed_and_clears_partial() {
        let mut committed = vec![word("Hello"), word("world")];
        let mut partial = vec![word("x")];
        let changed = apply_events(
            &mut committed,
            &mut partial,
            vec![Event::Replace(vec![word("Hi"), word("there")])],
        );
        assert!(changed);
        assert_eq!(texts(&committed), ["Hi", "there"]);
        assert!(partial.is_empty());
    }

    #[test]
    fn eou_alone_changes_nothing() {
        let mut committed = vec![word("Hello")];
        let mut partial = Vec::new();
        let changed = apply_events(
            &mut committed,
            &mut partial,
            vec![Event::Eou { at: 1.0, p: 0.9 }],
        );
        assert!(!changed);
        assert_eq!(texts(&committed), ["Hello"]);
    }
}
