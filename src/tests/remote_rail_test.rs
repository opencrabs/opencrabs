//! The rail's Projects, Files and Schedules cards under a paired crab show
//! the host's data, never this machine's (#3367).
//!
//! Each card opens a screen whose loader goes through `CrabSource`: the
//! organizer through `CrabSource::projects` (#3400), the schedule through
//! the Mission Control snapshot `CrabSource::mission_control` reads (#3394),
//! and the tracked files through `CrabSource::session_files`. The wire half
//! of each is in `crab_source_parity_test`; the window's half is a gpui view,
//! which this crate does not drive in a test, so it is pinned by reading the
//! window's source, the convention the other remote surface tests follow.

/// The rail's cards and their clicks.
const RAIL: &str = include_str!("../gui/rail_view.rs");
/// The screens the cards open: Mission Control's fetch and the Files screen.
const SCREENS: &str = include_str!("../gui/dashboard_screens.rs");

/// The source after the first `anchor`, bounded by characters.
fn after(src: &str, anchor: &str, chars: usize) -> String {
    src.split(anchor)
        .nth(1)
        .map(|rest| rest.chars().take(chars).collect())
        .unwrap_or_default()
}

/// The nav cards' clicks, from the Projects card to the end of the list.
fn nav_rows() -> String {
    after(RAIL, "fn nav_rows(", 6000)
}

/// The Projects card opens the organizer, whose every action already runs on
/// the crab on screen (#3400): no remote gate of its own, and no second
/// loader beside the organizer's.
#[test]
fn the_projects_card_opens_the_crab_on_screens_organizer() {
    let nav = nav_rows();
    let card = after(&nav, "let projects = {", 700);
    assert!(
        card.contains("dash.open_projects(cx)"),
        "the card is the organizer's own door"
    );
    assert!(
        !card.contains("db_path") && !card.contains("instance_remote_open"),
        "the card neither reads this machine nor refuses a paired crab"
    );
    let open = after(
        include_str!("../gui/dashboard_projects.rs"),
        "fn open_projects_mode(",
        1600,
    );
    assert!(
        open.contains("self.request_projects(ProjectAction::Refresh { detail: None }, cx)"),
        "the organizer opens on a read through the crab switch"
    );
}

/// The Schedules card lands on Mission Control's schedule panel, and the
/// snapshot behind it is the crab on screen's (#3394): the host's own crons
/// for a paired crab, never this machine's.
#[test]
fn the_schedules_card_reads_the_crab_on_screens_crons() {
    let nav = nav_rows();
    let card = after(&nav, "let schedules = {", 700);
    assert!(
        card.contains("dash.open_mission_control_panel(")
            && card.contains("crate::mission_control::Panel::Schedule"),
        "the card opens on the schedule panel"
    );
    assert!(
        !card.contains("db_path") && !card.contains("instance_remote_open"),
        "the card neither reads this machine nor refuses a paired crab"
    );
    let fetch = after(SCREENS, "pub(crate) fn fetch_mission_control(", 1800);
    assert!(fetch.contains("let crab = self.crab.clone();"));
    assert!(fetch.contains("mission_control::load(crab, window)"));
    assert!(
        fetch.contains("if this.crab_epoch != epoch {"),
        "an answer for a crab the window left paints nothing"
    );
    assert!(
        !fetch.contains("self.db_path"),
        "a paired crab's schedule must never be read from this machine"
    );
}

/// The conversation the Files card lists: the host's session while a paired
/// crab is on screen, this machine's chat otherwise. It used to be
/// `chat_session` alone, which a crab swap clears, so under a paired crab
/// the card sat dim and ctrl+g did nothing.
#[test]
fn the_files_card_lists_the_conversation_on_screen() {
    let pick = after(SCREENS, "pub(crate) fn files_session(&self)", 900);
    let remote = pick
        .find("if self.instance_remote_open() {")
        .expect("a paired crab names its own session");
    let host = pick
        .find("self.remote_transcript.as_ref().map(|t| t.session_id)")
        .expect("the host's session is the one on screen");
    let local = pick
        .find("self.chat_session")
        .expect("this machine's chat otherwise");
    assert!(
        remote < host && host < local,
        "a paired crab never falls back to this machine's chat"
    );

    let toggle = after(SCREENS, "pub(crate) fn toggle_files(", 1200);
    assert!(toggle.contains("let Some(sid) = self.files_session() else {"));
    assert!(
        !toggle.contains("self.chat_session"),
        "the door opens on the conversation on screen, whichever crab holds it"
    );
    assert!(
        include_str!("../gui/dashboard_rail.rs")
            .contains("files_enabled: self.files_session().is_some(),"),
        "the card is lit when a conversation on screen has files to list"
    );
}

/// The listing is read from the crab on screen: this machine's ledger for
/// this crab, the host's `session/files` for a paired one, one reader
/// (`services::session_files`) on both sides.
#[test]
fn the_files_listing_goes_through_the_crab_switch_only() {
    let fetch = after(SCREENS, "pub(crate) fn fetch_files(", 1400);
    assert!(fetch.contains("let crab = self.crab.clone();"));
    assert!(fetch.contains("agent_bridge::load_files(crab, sid)"));
    assert!(
        !fetch.contains("self.db_path"),
        "a paired crab's files must never be read from this machine's ledger"
    );
    assert!(
        fetch.contains("if this.crab_epoch != epoch {"),
        "an answer for a crab the window left paints nothing"
    );

    let bridge = include_str!("../gui/agent_bridge.rs");
    let load = after(bridge, "pub async fn load_files(", 1000);
    assert!(load.contains("crab.session_files(session_id)"));
    assert!(load.contains("refusal_line(\"files\""));
    assert!(
        !load.contains("Database::connect") && !load.contains("FileService"),
        "no second reader beside the library's"
    );
}

/// The files describe a crab's conversation: a swap drops them, and a Files
/// screen left open goes back to the chat, since the conversation it listed
/// left with the crab.
#[test]
fn a_crab_swap_drops_the_old_crabs_files() {
    let clear = after(
        include_str!("../gui/dashboard_instances.rs"),
        "fn clear_crab_stores(&mut self)",
        4800,
    );
    for line in [
        "self.files.clear();",
        "self.files_for = None;",
        "self.files_err = None;",
        "if self.screen == Screen::Files {",
    ] {
        assert!(clear.contains(line), "the swap leaves `{line}` undone");
    }
}

/// A host's path is printed whole: folding it under `~` would use THIS
/// machine's home, a local fact dressed as the host's.
#[test]
fn a_hosts_file_path_is_not_folded_under_this_machines_home() {
    let view = after(SCREENS, "pub(crate) fn files_view(&self)", 1600);
    assert!(view.contains("let host = self.instance_remote_open();"));
    assert!(view.contains("f.path.display().to_string()"));
    assert!(view.contains("tilde_path(&f.path)"));
}
