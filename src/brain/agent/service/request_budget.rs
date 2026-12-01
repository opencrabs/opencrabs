//! Context-aware request budgets.
//!
//! A model context window is shared by input, hidden reasoning, and output.
//! Reserving the global 65,536-token output cap unchanged on a 200K route
//! leaves barely 134K for the conversation and makes every tool round collide
//! with compaction. Keep this arithmetic pure and provider-agnostic: the caller
//! supplies the active context window, and this module leaves at least 80% for
//! input while respecting the configured output ceiling.

/// Maximum share of a context window one request may reserve for output.
const OUTPUT_WINDOW_PERCENT: u32 = 20;

/// Cap `configured_max` so output cannot consume more than 20% of `context_window`.
///
/// A zero window means "unknown"; preserve the configured value rather than
/// inventing a capacity. Non-zero windows use integer arithmetic deliberately:
/// rounding down leaves the extra fraction to input headroom.
pub(crate) fn bounded_output_tokens(configured_max: u32, context_window: u32) -> u32 {
    if context_window == 0 {
        return configured_max;
    }
    configured_max.min(context_window.saturating_mul(OUTPUT_WINDOW_PERCENT) / 100)
}

/// The compaction continuation DOCUMENT budget, in tokens.
///
/// This is the size the continuation document *should* be, and the value
/// `enforce_summary_budget` trims to. It is deliberately NOT the summariser
/// request's output allowance: on providers that bill hidden reasoning inside
/// `max_output_tokens`, a request allowed only this much comes back CUT at this
/// size, with the reasoning counted inside it (#1933). The request is allowed
/// `compaction_summary_request_allowance()` instead — the document budget plus
/// a reasoning allowance — and the guard trims the result back to this budget.
///
/// The request allowance and the input-side `output_reserve` MUST derive from
/// the SAME arithmetic. When they disagree the request reserves less room than
/// the call is allowed to consume, and nothing trims the result: measured
/// 2026-10-04 the allowance was `bounded_output_tokens(65_536, 200_000)` =
/// 40 000 tokens while the reserve was a hard-coded 9 000 (4.44x), and 208 of
/// 210 live markers exceeded this budget (mean 27.8 KB, max 69.2 KB).
/// See opencrabs/opencrabs#1930.
pub(crate) const COMPACTION_SUMMARY_MAX_TOKENS: u32 = 3_000;

/// Headroom the summariser *prompt* needs on top of its output allowance (~1k tokens).
const COMPACTION_PROMPT_HEADROOM_TOKENS: usize = 1_000;

/// The continuation DOCUMENT budget, in tokens.
///
/// Single source for the size the document should be and the value the trim
/// guard enforces. NOT the request's output allowance — see
/// `compaction_summary_request_allowance()`.
pub(crate) fn compaction_summary_output_tokens() -> u32 {
    COMPACTION_SUMMARY_MAX_TOKENS
}

/// The summariser REQUEST's output allowance, in tokens.
///
/// Pinned at 15 000 by the owner (2026-11-30): documents measured
/// 3 007-5 481 tokens across 2026-11-20..30, so the previous
/// 5 500 ceiling cut every large summary at source (#3238). This is what is
/// passed to `LLMRequest::with_max_tokens`. A generous allowance is safe
/// precisely BECAUSE `enforce_summary_budget` trims the result to the DOCUMENT
/// budget - #1930's protection is intact.
///
/// Single source for BOTH call sites (background `compaction.rs`, manual
/// `/compact` in `context.rs`) so they cannot drift apart again.
pub(crate) fn compaction_summary_request_allowance() -> u32 {
    15_000
}

/// Room the input budget must reserve for the summariser call: its output
/// allowance plus the prompt headroom.
///
/// `context.rs` subtracts this from the snapshot's context window to size the
/// messages sent to the summariser. Deriving it from the same arithmetic is the
/// whole point: a reserve smaller than the allowance means the summariser is
/// handed more input than the window can hold.
pub(crate) fn compaction_summary_input_reserve() -> usize {
    compaction_summary_request_allowance() as usize + COMPACTION_PROMPT_HEADROOM_TOKENS
}
