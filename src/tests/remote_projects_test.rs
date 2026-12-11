//! `/projects` under a paired crab reads and writes the host's ledger (#3400).
//!
//! The organizer used to run every read and write on the window's `db_path`,
//! THIS machine's ledger, so a paired crab's `/projects` stayed routed to the
//! host as text. Every action now goes through `CrabSource::projects`: this
//! machine's executor for this crab, the host's same executor over
//! `projects/list` and `projects/update` for a paired one.
//!
//! The window's half is a gpui view, which this crate does not drive in a
//! test; it is pinned by reading the window's source, the convention the other
//! remote surface tests follow. The wire half is in `crab_source_parity_test`.

/// The organizer's door, its actions and its keys.
const SCREEN: &str = include_str!("../gui/dashboard_projects.rs");
/// The window's loader.
const LOADER: &str = include_str!("../gui/projects.rs");
/// The crab switch.
const INSTANCES: &str = include_str!("../gui/dashboard_instances.rs");

/// The source after the first `anchor`, bounded by characters.
fn after(src: &str, anchor: &str, chars: usize) -> String {
    src.split(anchor)
        .nth(1)
        .map(|rest| rest.chars().take(chars).collect())
        .unwrap_or_default()
}

#[test]
fn every_action_runs_on_the_crab_on_screen() {
    let body = after(SCREEN, "pub(crate) fn request_projects", 2400);
    assert!(
        body.contains("let crab = self.crab.clone();"),
        "the action carries the crab on screen"
    );
    assert!(
        body.contains("crate::projects::run(crab, action)"),
        "the loader is handed the crab, not this machine's path"
    );
    assert!(
        !body.contains("self.db_path"),
        "a paired crab's organizer must never open this machine's ledger"
    );
}

#[test]
fn the_loader_goes_through_the_crab_switch_only() {
    let body = after(LOADER, "pub async fn run(", 900);
    assert!(
        body.contains("crab.projects(action)"),
        "one door for both arms: CrabSource::projects"
    );
    assert!(
        body.contains("refusal_line(\"projects\""),
        "a host's refusal is printed as a sentence"
    );
    assert!(
        !LOADER.contains("Database::connect"),
        "no second executor beside the library's"
    );
}

/// The organizer's rows describe a crab: a swap drops them and turns away
/// any answer still in flight, so an assign or a delete aimed at the old
/// crab's ids can never run on the new one, and an open organizer reads the
/// new crab's ledger.
#[test]
fn a_crab_swap_drops_the_old_crabs_projects() {
    let clear = after(INSTANCES, "fn clear_crab_stores(&mut self)", 3600);
    for field in [
        "self.projects.next_generation();",
        "self.projects.rows.clear();",
        "self.projects.sessions.clear();",
        "self.projects.assignable.clear();",
        "self.projects.selected_sessions.clear();",
    ] {
        assert!(clear.contains(field), "the swap keeps `{field}` undone");
    }
    let switch = after(INSTANCES, "self.clear_crab_stores();", 3600);
    assert!(
        switch.contains("if self.screen == Screen::Projects {"),
        "an open organizer reads the new crab's ledger"
    );
}

/// A session picked in a paired crab's project detail is the host's: it opens
/// through the crab's own door (`open_remote_session_by_id`), never as a
/// local open of an id this machine's ledger has never seen. Both the key and
/// the click walk the one door.
#[test]
fn a_session_picked_in_a_paired_crabs_project_opens_on_the_crab() {
    let door = after(SCREEN, "pub(crate) fn open_project_session(", 900);
    let remote = door
        .find("if self.instance_remote_open() {")
        .expect("the paired-crab branch exists");
    let open = door
        .find("self.open_remote_session_by_id(id, cx);")
        .expect("the crab's door opens it");
    assert!(remote < open);
    assert!(SCREEN.contains("self.open_project_session(id, cx);"));
    let view = include_str!("../gui/projects_screen.rs");
    assert!(view.contains("this.open_project_session(id, cx);"));
    assert!(!view.contains("this.open_session(id, cx);"));
}
