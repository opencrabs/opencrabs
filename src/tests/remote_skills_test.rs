//! `/skills` under a paired crab lists and runs the host's skills (#3399).
//!
//! The screen used to fill its list from `skills_view::rows()`, which reads
//! THIS machine's skill directories, and ran a pick with the local turn, so
//! a paired crab's `/skills` stayed routed to the host as text. The list now
//! comes through `CrabSource::skills` (the host runs the same loader over
//! `skills/list`) and a pick on a paired crab goes out through the crab's
//! send, so the screen opens here for both crabs.
//!
//! The window's half is a gpui view, which this crate does not drive in a
//! test; it is pinned by reading the window's source, the convention the other
//! remote surface tests follow. The wire half is in `crab_source_parity_test`.

/// The screen's door and its run.
const MODELS: &str = include_str!("../gui/dashboard_models.rs");
/// The screen's loader.
const VIEW: &str = include_str!("../gui/skills_view.rs");
/// The screen's painter.
const RENDER: &str = include_str!("../gui/dashboard_render.rs");

/// The source after the first `anchor`, bounded by characters.
fn after(src: &str, anchor: &str, chars: usize) -> String {
    src.split(anchor)
        .nth(1)
        .map(|rest| rest.chars().take(chars).collect())
        .unwrap_or_default()
}

#[test]
fn the_list_is_read_from_the_crab_on_screen() {
    let body = after(MODELS, "pub(crate) fn open_skills", 2400);
    assert!(
        body.contains("let crab = self.crab.clone();"),
        "the read carries the crab on screen"
    );
    assert!(
        body.contains("skills_view::load(crab)"),
        "the loader is handed the crab, not this machine's directories"
    );
    assert!(
        body.contains("this.crab_epoch != epoch"),
        "a list read for a crab the window has left must not paint the new one"
    );
    assert!(
        !MODELS.contains("skills_view::rows()"),
        "the screen must never list this machine's skills for a paired crab"
    );
}

#[test]
fn the_loader_goes_through_the_crab_switch_only() {
    let body = after(VIEW, "pub async fn load(", 700);
    assert!(
        body.contains("crab.skills()"),
        "one door for both arms: CrabSource::skills"
    );
    assert!(
        body.contains("refusal_line(\"skills\""),
        "a host's refusal is printed as a sentence"
    );
    assert!(
        !VIEW.contains("pub fn rows()"),
        "no second loader beside the crab's"
    );
}

#[test]
fn a_pick_on_a_paired_crab_runs_through_the_crabs_send() {
    let body = after(MODELS, "pub(crate) fn run_skill", 1600);
    let remote = body
        .find("if self.crab.as_remote().is_some()")
        .expect("the paired-crab branch exists");
    let send = body
        .find("self.send_remote_text(prompt")
        .expect("the crab's send carries the prompt");
    assert!(
        remote < send,
        "the remote send sits in the paired-crab branch"
    );
}

#[test]
fn a_failed_list_says_why_instead_of_an_empty_screen() {
    let body = after(RENDER, "Screen::Skills => {", 1600);
    assert!(
        body.contains("self.skills_err"),
        "the screen prints the loader's sentence"
    );
}
