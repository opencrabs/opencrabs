//! Mission control under a paired crab paints the host's panels (#3336,
//! #3394).
//!
//! The snapshot used to be four reads of the window's `db_path`, which is
//! always this machine's ledger, so #3336 refused the screen under a paired
//! crab rather than paint the wrong box. #3394 put the read on the crab
//! switch: the host runs the same loader over `mission/snapshot` and the
//! screen reads through `CrabSource`, so the refusal is gone and this
//! machine's ledger is never opened for a remote panel. What a host refuses
//! (a pairing without `a2a:manage`) is printed as the host's sentence.
//!
//! The window's half is a gpui view, which this crate does not drive in a
//! test; it is pinned by reading the window's source, the convention the other
//! remote surface tests follow. The wire half is in `crab_source_parity_test`.

/// The window's mission control screen.
const SCREENS: &str = include_str!("../gui/dashboard_screens.rs");
/// The window's loader.
const LOADER: &str = include_str!("../gui/mission_control.rs");
/// The view that prints the snapshot's error line.
const VIEW: &str = include_str!("../gui/mission_control_view.rs");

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
fn the_snapshot_is_read_from_the_crab_on_screen() {
    let body = after(SCREENS, "pub(crate) fn fetch_mission_control", 2400);
    assert!(
        body.contains("let crab = self.crab.clone();"),
        "the read carries the crab on screen"
    );
    assert!(
        body.contains("mission_control::load(crab, window)"),
        "the loader is handed the crab, not this machine's path"
    );
    assert!(
        !body.contains("self.db_path"),
        "a remote panel must never open this machine's ledger"
    );
    assert!(
        !body.contains("does not travel over A2A yet"),
        "the refusal is gone: the snapshot travels"
    );
}

#[test]
fn the_loader_goes_through_the_crab_switch_only() {
    let body = after(LOADER, "pub async fn load(", 900);
    assert!(
        body.contains("crab.mission_control(window)"),
        "one door for both arms: CrabSource::mission_control"
    );
    assert!(
        body.contains("refusal_line(\"mission control\""),
        "a host's refusal is printed as a sentence"
    );
    assert!(
        !LOADER.contains("pub struct Snapshot"),
        "the snapshot is the library's, served by the host as the same type"
    );
}

/// Apply / reject decide the proposal of the crab on screen (#3401). #3394
/// refused a decision under a paired crab, because it ran this machine's
/// `RsiProposalsTool` on this machine's files; it now goes through
/// `CrabSource::decide_proposal`, which a paired crab answers on the host
/// (`mission/decide`), so the refusal is gone.
#[test]
fn a_decision_runs_on_the_crab_on_screen() {
    let body = after(SCREENS, "pub(crate) fn decide_selected", 3000);
    assert!(
        body.contains("let crab = self.crab.clone();"),
        "the decision carries the crab on screen"
    );
    assert!(
        body.contains("mission_control::decide(crab, registry,"),
        "the decision is handed the crab, not this machine's agent alone"
    );
    assert!(
        !body.contains("Decide it on that crab."),
        "the paired-crab refusal is gone: a decision travels"
    );
    let door = after(LOADER, "pub async fn decide(", 1200);
    assert!(
        door.contains("crab.decide_proposal(registry"),
        "one door for both arms: CrabSource::decide_proposal"
    );
    assert!(
        !LOADER.contains("pub fn decide_with("),
        "the decision is the library's, run by the host as the same code"
    );
}

#[test]
fn the_view_prints_the_error_as_the_caller_wrote_it() {
    assert!(
        VIEW.contains("text(err.to_string()"),
        "the error line is shown verbatim"
    );
    assert!(
        !VIEW.contains("snapshot failed:"),
        "a fixed prefix would turn a refusal into a claim that a read was attempted and broke"
    );
}
