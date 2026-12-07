//! A usage period tab under a paired crab refuses instead of repainting this
//! machine's spend (#3339).
//!
//! `reload_usage` already refuses the usage ledger under a paired crab, but the
//! period tabs reach the same read through `set_usage_period`, which fetched
//! anyway: the screen went from an honest "not available" to wrong numbers
//! without leaving the crab. The arm fires before the fetch starts.
//!
//! The window's half is a gpui view, which this crate does not drive in a
//! test; it is pinned by reading the window's source, the convention the other
//! remote surface tests follow.

/// The window's usage screen.
const SCREENS: &str = include_str!("../gui/dashboard_screens.rs");

/// The source after the first `anchor`, bounded by characters.
///
/// A byte window is what the byte-slice ratchet counts, and these files carry
/// accented prose, so bounding by char keeps the same window and adds no site.
fn after(src: &str, anchor: &str, chars: usize) -> String {
    src.split(anchor)
        .nth(1)
        .map(|rest| rest.chars().take(chars).collect())
        .unwrap_or_default()
}

#[test]
fn a_period_click_under_a_paired_crab_refuses_before_the_fetch() {
    let body = after(SCREENS, "pub(crate) fn set_usage_period", 1200);
    let refuse_at = body
        .find("if self.crab.as_remote().is_some()")
        .expect("the refusal exists");
    let fetch_at = body
        .find("logging::info(&format!(\"period ->")
        .expect("the fetch exists");
    assert!(
        refuse_at < fetch_at,
        "the refusal must fire before this machine's usage is fetched"
    );
    assert!(
        body.contains("o uso de um crab emparelhado ainda não viaja por A2A"),
        "the refusal names what will not travel, the same sentence shape as reload_usage"
    );
}
