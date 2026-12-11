//! Mission control under a paired crab says so instead of painting this
//! machine's services (#3336).
//!
//! The snapshot is four reads of the window's `db_path`, which is always this
//! machine's ledger. Nothing in `mission_control` travels over A2A, so under a
//! paired crab the four cards would answer for the wrong box, and after #3316
//! that answer is fresh rather than stale. The window now refuses the read the
//! way `reload_usage` refuses the usage ledger, and the view prints the error
//! verbatim so a refusal never reads as a failed read.
//!
//! The window's half is a gpui view, which this crate does not drive in a
//! test; it is pinned by reading the window's source, the convention the other
//! remote surface tests follow.

/// The window's mission control screen.
const SCREENS: &str = include_str!("../gui/dashboard_screens.rs");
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
fn a_paired_crab_is_refused_before_this_ledger_is_opened() {
    let body = after(SCREENS, "pub(crate) fn fetch_mission_control", 2400);
    let refuse_at = body
        .find("if self.crab.as_remote().is_some()")
        .expect("the refusal exists");
    let open_at = body
        .find("let db_path = self.db_path.clone();")
        .expect("the local read exists");
    assert!(
        refuse_at < open_at,
        "the refusal must fire before this machine's ledger is opened"
    );
    assert!(
        body.contains("the mission control of a paired crab does not travel over A2A yet"),
        "the refusal names what will not travel, the same sentence shape as reload_usage"
    );
    // A refusal also clears what the last crab left on the cards.
    assert!(body.contains("self.mc = None;"));
    assert!(body.contains("self.mc_err ="));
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
