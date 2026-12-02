//! Remote mermaid diagram rendering shared by every surface that can show a
//! rendered diagram (#3266).
//!
//! Delivery is remote-only (#1238, owner directive: the in-process renderer's
//! visual quality is not acceptable and was ordered removed from the tree).
//! The diagram source is base64url-encoded into a `mermaid.ink` SVG URL,
//! fetched, and painted by the caller. Nothing here knows about Telegram or
//! the GUI: classification, the URL, the cache and the in-flight guard are
//! shared; the presentation stays with each surface.
//!
//! The Telegram channel keeps its richer ladder in
//! [`crate::channels::telegram::rich::mermaid`], which predates this module
//! and serves PNG media. Its behaviour is not rewritten here.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;

/// The vector endpoint. The GUI paints SVG directly, so this lane asks for
/// the dedicated `image/svg+xml` answer and never the PNG ladder.
const MERMAID_INK_SVG_BASE: &str = "https://mermaid.ink/svg/";

/// Connect budget. A handshake that cannot finish in this window means the
/// renderer is unreachable, and the caller should show the source rather
/// than hold a half-open socket.
const CONNECT_TIMEOUT_SECS: u64 = 5;

/// Request ceiling. mermaid.ink renders on demand; wide diagrams have been
/// observed taking tens of seconds (#1238 measured 3200×7404), so the
/// ceiling is generous but bounded.
const REQUEST_TIMEOUT_SECS: u64 = 30;

/// Freshness window for a cached outcome (#37 in the Telegram module, same
/// reasoning here: the render of a given source is deterministic, so a fresh
/// answer is reused instead of re-paid).
const CACHE_TTL_SECS: u64 = 600;

/// Most cached outcomes held. The oldest entry is evicted when the cap is
/// reached, the same shape as the Telegram cache.
const CACHE_CAP: usize = 64;

/// A render outcome for one diagram source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MermaidOutcome {
    /// The renderer's SVG, ready to paint.
    Svg(Vec<u8>),
    /// The renderer rejected this exact source: a syntax problem in the
    /// diagram, deterministic for this input. The note is the renderer's own
    /// diagnostic, trimmed.
    ParseError(String),
    /// The renderer was unreachable or misbehaved: timeouts, 5xx, dropped
    /// bodies. Nothing here says the diagram is wrong, so the caller shows
    /// the source and may offer the escape-hatch link.
    Transport(String),
}

/// Encode `input` as base64url (RFC 4648 §5, no padding), the alphabet
/// mermaid.ink requires. Standard base64 (`+`, `/`) returns 404 there.
pub fn base64url(input: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(input.as_bytes())
}

/// The mermaid.ink SVG URL for a diagram source.
pub fn svg_url(source: &str) -> String {
    format!("{}{}", MERMAID_INK_SVG_BASE, base64url(source))
}

/// Whether a fence body (the text between opening and closing ``` lines)
/// starts like a mermaid diagram. Used to classify *untagged* fences, whose
/// info string is empty: models frequently emit diagrams as ```graph TD ...
/// without the `mermaid` tag. The first non-blank, non-comment (`%%`) line
/// must start with a known diagram opener; `graph` additionally requires a
/// direction word (`TD`/`TB`/`BT`/`LR`/`RL`) so DOT-style `graph G {` and
/// similar foreign notations are not misclassified.
pub fn looks_like_mermaid_source(source: &str) -> bool {
    for raw in source.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("%%") {
            continue;
        }
        let mut words = line.split_whitespace();
        let head = words.next().unwrap_or("").to_ascii_lowercase();
        return match head.as_str() {
            "graph" => words.next().is_some_and(|d| {
                matches!(
                    d.to_ascii_lowercase().as_str(),
                    "td" | "tb" | "bt" | "lr" | "rl"
                )
            }),
            "flowchart" | "sequencediagram" | "classdiagram" | "classdiagram-v2"
            | "statediagram" | "statediagram-v2" | "erdiagram" | "journey" | "gantt" | "pie"
            | "quadrantchart" | "requirementdiagram" | "gitgraph" | "mindmap" | "timeline"
            | "zenuml" | "sankey-beta" | "xychart-beta" | "block-beta" | "packet-beta"
            | "architecture-beta" => true,
            _ => false,
        };
    }
    false
}

/// Classify a non-image renderer response: HTTP 4xx, except the transient
/// 408/429, is a deterministic parse rejection of this exact source;
/// mermaid.ink answers it with plain text naming the offending construct.
/// Anything else is transport/infra and says nothing about the diagram.
/// Pure, so the branching is unit-testable without a network call.
pub fn classify_render_failure(status: u16, body: &str) -> MermaidOutcome {
    let note = error_note(status, body);
    if (400..500).contains(&status) && !matches!(status, 408 | 429) {
        MermaidOutcome::ParseError(note)
    } else {
        MermaidOutcome::Transport(note)
    }
}

/// A short, legible note from the renderer's response body. An empty body
/// still names the status, because a bare failure with no text is the worst
/// thing to debug from a log.
pub fn error_note(status: u16, body: &str) -> String {
    const NOTE_MAX_CHARS: usize = 400;
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return format!("diagram renderer returned HTTP {status}");
    }
    trimmed.chars().take(NOTE_MAX_CHARS).collect()
}

/// The cache: diagram source to (insertion instant, outcome). Parse errors
/// and SVGs are both deterministic for their input, so both are cached;
/// transport failures are not, so a retryable outage is never pinned as a
/// stuck failure.
static CACHE: LazyLock<Mutex<HashMap<String, (Instant, MermaidOutcome)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Sources with a fetch already running. A repaint storm that re-enters the
/// paint path before the first fetch answers must not queue a hundred
/// identical requests; the second and later callers see the source here and
/// keep showing what they have.
static IN_FLIGHT: LazyLock<Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// Monotonic stamp bumped every time a fetch settles with an outcome worth
/// painting. The GUI's poll tick compares this against what it last saw and
/// repaints when it moved, the same shape as its other probe checks.
static RENDER_STAMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The value of [`render_stamp`] the GUI last observed, as a plain u64 so a
/// poll method does not have to name the atomic.
pub fn render_stamp() -> u64 {
    RENDER_STAMP.load(std::sync::atomic::Ordering::Relaxed)
}

fn bump_stamp() {
    RENDER_STAMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Normalize a cache key: trailing newlines stripped. The parser's fence
/// body keeps the fence's trailing newline in some surfaces and drops it in
/// others; without this the same diagram gets two keys one byte apart and
/// each surface re-pays the render.
fn cache_key(source: &str) -> &str {
    source.trim_end_matches('\n')
}

/// A fresh cached outcome for `source`, if any. Expired entries are swept on
/// every lookup so an idle cache cannot bloat.
pub fn cache_get(source: &str) -> Option<MermaidOutcome> {
    let key = cache_key(source);
    let mut cache = CACHE.lock().ok()?;
    let now = Instant::now();
    cache.retain(|_, (at, _)| now.duration_since(*at) < Duration::from_secs(CACHE_TTL_SECS));
    cache.get(key).map(|(_, outcome)| outcome.clone())
}

/// Store a deterministic outcome for `source`. Transport failures are
/// skipped: they say nothing about the diagram, so a transient outage must
/// not pin a stuck failure for ten minutes.
pub fn cache_put(source: &str, outcome: &MermaidOutcome) {
    let key = cache_key(source).to_string();
    if !matches!(
        outcome,
        MermaidOutcome::Svg(_) | MermaidOutcome::ParseError(_)
    ) {
        return;
    }
    let Ok(mut cache) = CACHE.lock() else {
        return;
    };
    if cache.len() >= CACHE_CAP && !cache.contains_key(&key) {
        let oldest = cache
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(k, _)| k.clone());
        if let Some(key) = oldest {
            cache.remove(&key);
        }
    }
    cache.insert(key, (Instant::now(), outcome.clone()));
}

/// Whether a fetch for `source` is already running. Marks it running on
/// `true`, so the caller that won the race is the one that fetches.
fn claim_in_flight(source: &str) -> bool {
    let key = cache_key(source).to_string();
    let Ok(mut set) = IN_FLIGHT.lock() else {
        return false;
    };
    set.insert(key)
}

fn release_in_flight(source: &str) {
    if let Ok(mut set) = IN_FLIGHT.lock() {
        set.remove(cache_key(source));
    }
}

/// Whether `source` has neither a fresh cached outcome nor a fetch already
/// running. The GUI's poll tick asks this once per diagram per tick, so a
/// cached answer costs a map lookup and nothing else.
pub fn needs_fetch(source: &str) -> bool {
    if cache_get(source).is_some() {
        return false;
    }
    let key = cache_key(source);
    IN_FLIGHT
        .lock()
        .map(|set| set.contains(key))
        .unwrap_or(false)
}

/// Fetch the SVG for `source`, consulting the cache first. Returns `None`
/// when a fetch for this source is already running: the caller keeps showing
/// what it has and the poll tick will repaint when the running fetch lands.
///
/// The returned outcome is cached before it is returned, and the render
/// stamp is bumped, so every watcher sees the landing.
pub async fn fetch_svg(source: &str) -> Option<MermaidOutcome> {
    if let Some(cached) = cache_get(source) {
        return Some(cached);
    }
    if !claim_in_flight(source) {
        return None;
    }
    let outcome = fetch_svg_uncached(source).await;
    release_in_flight(source);
    cache_put(source, &outcome);
    bump_stamp();
    Some(outcome)
}

/// The network leg, split from [`fetch_svg`] so the cache and in-flight
/// bookkeeping stays in one place.
async fn fetch_svg_uncached(source: &str) -> MermaidOutcome {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = crate::utils::http::cached_client(&CLIENT, |b| {
        b.connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
    });
    let url = svg_url(source);
    let response = match client.get(&url).send().await {
        Ok(r) => r,
        Err(e) => return transport_note("request failed", &e),
    };
    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    if !(status.is_success() && content_type.to_lowercase().starts_with("image/")) {
        let body = response.text().await.unwrap_or_default();
        return classify_render_failure(status.as_u16(), &body);
    }
    match response.bytes().await {
        Ok(b) => MermaidOutcome::Svg(b.to_vec()),
        Err(e) => transport_note("body read failed", &e),
    }
}

/// A transport failure with a legible note in the log, the same discipline
/// as the Telegram module's `fail`: a non-image exit with zero log output is
/// how incidents get argued from absence.
fn transport_note(stage: &str, e: &reqwest::Error) -> MermaidOutcome {
    let note = if e.is_timeout() {
        "diagram renderer timed out".to_string()
    } else {
        "diagram renderer unreachable".to_string()
    };
    tracing::warn!(
        stage,
        timed_out = e.is_timeout(),
        error = %e,
        "mermaid svg fetch failed"
    );
    MermaidOutcome::Transport(note)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_is_url_safe_and_unpadded() {
        // `+` and `/` inputs must not leak into the payload: mermaid.ink
        // answers 404 on the standard alphabet.
        let encoded = base64url("graph TD\n  A-->B");
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
        assert!(!encoded.contains('='));
    }

    #[test]
    fn svg_url_carries_the_encoded_source() {
        let url = svg_url("flowchart LR");
        assert!(url.starts_with("https://mermaid.ink/svg/"));
        let payload = url.strip_prefix("https://mermaid.ink/svg/").unwrap();
        assert_eq!(payload, base64url("flowchart LR"));
    }

    #[test]
    fn tagged_and_shape_matching_bodies_classify_as_diagrams() {
        assert!(looks_like_mermaid_source("graph TD\n  A-->B"));
        assert!(looks_like_mermaid_source("flowchart LR\n  A-->B"));
        assert!(looks_like_mermaid_source(
            "%% comment\nsequenceDiagram\n  A->>B: hi"
        ));
        // `graph` without a direction word is DOT shape, not mermaid.
        assert!(!looks_like_mermaid_source("graph G {\n  a -- b\n}"));
        assert!(!looks_like_mermaid_source("fn main() {}"));
        assert!(!looks_like_mermaid_source(""));
    }

    #[test]
    fn classify_renders_4xx_as_parse_and_5xx_as_transport() {
        assert!(matches!(
            classify_render_failure(400, "Syntax error"),
            MermaidOutcome::ParseError(_)
        ));
        // The transient 4xx pair is transport, not a syntax verdict.
        assert!(matches!(
            classify_render_failure(429, "slow down"),
            MermaidOutcome::Transport(_)
        ));
        assert!(matches!(
            classify_render_failure(408, "timed out"),
            MermaidOutcome::Transport(_)
        ));
        assert!(matches!(
            classify_render_failure(502, "bad gateway"),
            MermaidOutcome::Transport(_)
        ));
    }

    #[test]
    fn error_note_names_an_empty_body_with_the_status() {
        assert_eq!(
            error_note(503, "  \n"),
            "diagram renderer returned HTTP 503"
        );
        let long = error_note(400, &"x".repeat(1000));
        assert_eq!(long.chars().count(), 400);
    }

    #[test]
    fn cache_stores_deterministic_outcomes_and_skips_transport() {
        let key = "cache test source";
        cache_put(key, &MermaidOutcome::Transport("down".into()));
        assert_eq!(cache_get(key), None);
        cache_put(key, &MermaidOutcome::ParseError("bad".into()));
        assert_eq!(
            cache_get(key),
            Some(MermaidOutcome::ParseError("bad".into()))
        );
        cache_put(key, &MermaidOutcome::Svg(b"<svg/>".to_vec()));
        assert_eq!(
            cache_get(key),
            Some(MermaidOutcome::Svg(b"<svg/>".to_vec()))
        );
    }

    #[test]
    fn cache_key_ignores_trailing_newlines() {
        let key = "newline key";
        cache_put(key, &MermaidOutcome::Svg(b"<svg/>".to_vec()));
        assert_eq!(
            cache_get("newline key\n"),
            Some(MermaidOutcome::Svg(b"<svg/>".to_vec()))
        );
    }

    /// The in-flight guard: a source that is being fetched is refused a
    /// second claim, and releasing it frees the claim again. This is what
    /// keeps a repaint storm from queueing a fetch per frame (#3266).
    #[test]
    fn in_flight_claim_is_exclusive_until_released() {
        let key = "in-flight key";
        assert!(claim_in_flight(key));
        assert!(!claim_in_flight(key));
        release_in_flight(key);
        assert!(claim_in_flight(key));
        release_in_flight(key);
    }

    /// A cached outcome satisfies the request without a fetch: the pending
    /// check sees the cache before it sees the in-flight set.
    #[test]
    fn a_cached_source_is_never_pending() {
        let key = "pending key";
        cache_put(key, &MermaidOutcome::Svg(b"<svg/>".to_vec()));
        assert!(!needs_fetch(key));
    }
}
