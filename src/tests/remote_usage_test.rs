//! The usage ledger under a paired crab is the host's (#3339, #3394).
//!
//! `reload_usage` and the period tabs (`set_usage_period`) used to read the
//! window's `db_path`, which is always this machine's ledger, so #3339 made
//! both refuse under a paired crab rather than repaint this machine's spend.
//! #3394 put the read on the crab switch: the host builds the same view with
//! its own `usage_view` over `usage/view`, both doors hand `load_view` the
//! crab on screen, and the refusals are gone. A host that refuses (a pairing
//! without `a2a:manage`) is printed as the host's sentence.
//!
//! The window's half is a gpui view, which this crate does not drive in a
//! test; it is pinned by reading the window's source, the convention the other
//! remote surface tests follow. The wire half is in `crab_source_parity_test`.

/// The window's usage screen: the period tabs.
const SCREENS: &str = include_str!("../gui/dashboard_screens.rs");
/// The crab switch: `reload_usage`.
const INSTANCES: &str = include_str!("../gui/dashboard_instances.rs");
/// The window's loader.
const LOADER: &str = include_str!("../gui/usage_load.rs");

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
fn both_doors_read_the_crab_on_screen() {
    for (name, body) in [
        (
            "set_usage_period",
            after(SCREENS, "pub(crate) fn set_usage_period", 1400),
        ),
        (
            "reload_usage",
            after(INSTANCES, "pub(crate) fn reload_usage", 900),
        ),
    ] {
        assert!(
            body.contains("let crab = self.crab.clone();"),
            "{name} carries the crab on screen"
        );
        assert!(
            body.contains("load_view(crab, period)"),
            "{name} hands the loader the crab, not this machine's path"
        );
        assert!(
            !body.contains("self.db_path"),
            "{name} must never open this machine's ledger for a paired crab"
        );
        assert!(
            !body.contains("does not travel over A2A yet"),
            "{name}: the refusal is gone, the ledger travels"
        );
    }
}

#[test]
fn the_loader_goes_through_the_crab_switch_only() {
    let body = after(LOADER, "pub(crate) async fn load_view(", 900);
    assert!(
        body.contains("crab.usage(period)"),
        "one door for both arms: CrabSource::usage"
    );
    assert!(
        body.contains("refusal_line(\"usage\""),
        "a host's refusal is printed as a sentence"
    );
    assert!(
        !LOADER.contains("std::thread::Builder"),
        "the thread and runtime are CrabSource::run's, not a second copy"
    );
}
