//! The remote directory browse (#3312): what a paired peer may read of a
//! host's folders, and what the window does with the answer.
//!
//! The window's `/cd` picker read this machine's disk through `agent_bridge`
//! and `std::fs`, so with a crab from another box on screen it offered
//! folders that do not exist over there, and told the human "not a directory"
//! for a path that is one on the host. A folder is a fact of the machine
//! holding it, so the listing and the check travel (`cwd/list`, `cwd/set`).
//!
//! The risk in this surface is drift, not leakage: the peer's picker and the
//! host's own picker must show the same tree, or a peer keeps being offered a
//! path the host refuses. So the tests below pin that the window and the host
//! call the SAME function, and that the window's remote branch comes BEFORE
//! the local one.

use crate::remote::instance_client::parse_cwd_list;
use crate::ui_core::directory_list::list_directories;

/// The window's picker, in source.
const DASHBOARD_SCREENS: &str = include_str!("../gui/dashboard_screens.rs");

/// The window's `/cd` command arm, in source.
const DASHBOARD_COMMANDS: &str = include_str!("../gui/dashboard_commands.rs");

/// The window's picker card, in source.
const DIRECTORY_MODAL: &str = include_str!("../gui/directory_modal.rs");

/// The window's own listing, in source.
const OVERLAYS: &str = include_str!("../gui/overlays.rs");

/// The host's handler, in source.
const CWD_HANDLER: &str = include_str!("../a2a/handler/cwd.rs");

/// The switch between this machine and a paired crab, in source.
const CRAB_SOURCE: &str = include_str!("../ui_core/crab_source.rs");

/// The window's picker and the host's answer are the same function, so a
/// folder cannot exist on one side and not the other.
#[test]
fn the_picker_and_the_wire_share_one_listing() {
    assert!(
        OVERLAYS.contains("opencrabs::ui_core::directory_list::list_directories("),
        "the window must build its rows from the shared listing"
    );
    assert!(
        CWD_HANDLER.contains("crate::ui_core::directory_list::list_directories("),
        "the host must answer with the same listing the window paints"
    );
}

/// The window's remote branch comes before the local one: a remote crab that
/// reached the local disk would be shown this machine's folders.
#[test]
fn the_remote_branch_comes_before_the_local_one() {
    let remote = DASHBOARD_SCREENS
        .find("if self.crab.host_id().is_none() {")
        .expect("the refresh branches on the crab on screen");
    let local = DASHBOARD_SCREENS
        .find("cd_entries_for(&self.cd_dir, self.cd_show_hidden)")
        .expect("the window still reads its own disk for the local crab");
    assert!(
        remote < local,
        "the remote listing must be asked for before this machine's disk answers"
    );
}

/// A `/cd` on a paired crab travels to that crab, over the wire, and the
/// window paints the host's answer rather than its own guess.
#[test]
fn a_cd_on_a_paired_crab_travels_to_that_crab() {
    assert!(
        DASHBOARD_COMMANDS.contains("self.apply_remote_cd(session"),
        "the typed /cd must go to the crab on screen"
    );
    assert!(
        DASHBOARD_SCREENS.contains("crab.cwd_set("),
        "the picker's apply must travel to the crab on screen"
    );
    assert!(
        CRAB_SOURCE.contains("instance_client::cwd_set("),
        "the remote arm must use the wire's apply"
    );
}

/// The apply runs the HOST's own operator-cd applier, so the per-session
/// isolation ruling from #2007 survives the trip (#3312).
#[test]
fn the_apply_runs_the_hosts_own_applier() {
    assert!(
        CWD_HANDLER.contains("apply_operator_cd("),
        "the host must apply through the applier its own /cd uses"
    );
}

/// The listing never names a file, only directories: a peer can browse a
/// tree, never read what is inside it.
#[test]
fn the_listing_names_directories_only() {
    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(tmp.path().join("folder")).expect("folder");
    std::fs::write(tmp.path().join("file.txt"), "secret").expect("file");
    let listing = list_directories(tmp.path(), false).expect("a readable directory");
    let names: Vec<&str> = listing
        .entries
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(names, vec!["folder"]);
}

/// A path the machine cannot open answers with nothing at all, never with an
/// empty list: "no subdirectories" and "I cannot read this" are different
/// answers, and a peer that conflates them believes the host said yes.
#[test]
fn an_unreadable_path_is_not_an_empty_listing() {
    assert!(
        list_directories(std::path::Path::new("/definitely/not/here-3312"), false).is_none(),
        "a missing path has no listing"
    );
}

/// Dotfile directories stay hidden until the toggle asks for them, the same
/// rule the host's own picker follows.
#[test]
fn dotfile_directories_wait_for_the_toggle() {
    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(tmp.path().join(".secret")).expect("secret");
    std::fs::create_dir(tmp.path().join("plain")).expect("plain");
    let off = list_directories(tmp.path(), false).expect("listing");
    let on = list_directories(tmp.path(), true).expect("listing");
    // A named function, not a closure: a closure cannot tie the lifetime of
    // what it returns to the lifetime of what it was handed, and the names
    // borrow from the listing.
    fn names(listing: &crate::ui_core::directory_list::DirectoryListing) -> Vec<&str> {
        listing
            .entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
    }
    assert_eq!(names(&off), vec!["plain"]);
    assert_eq!(names(&on), vec![".secret", "plain"]);
}

/// A peer's answer decodes into the rows the picker paints.
#[test]
fn a_listing_decodes_into_entries() {
    let listing = parse_cwd_list(&serde_json::json!({
        "dir": "/home/peer/project",
        "parent": true,
        "entries": [{ "name": "src", "path": "/home/peer/project/src" }],
    }))
    .expect("a listing decodes");
    assert_eq!(listing.dir, "/home/peer/project");
    assert!(listing.parent);
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].name, "src");
    assert_eq!(listing.entries[0].path, "/home/peer/project/src");
}

/// A host that answers without rows is an error, not an empty tree: the
/// picker must not paint "no subdirectories" for a malformed answer.
#[test]
fn a_listing_without_entries_is_an_error() {
    assert!(
        parse_cwd_list(&serde_json::json!({ "dir": "/home/peer" })).is_err(),
        "a missing entries array is a failure"
    );
}

/// The picker says whose tree it is reading, and keeps "reading", "refused"
/// and "nothing inside" apart (#3312).
#[test]
fn the_picker_says_whose_tree_it_reads() {
    assert!(
        DIRECTORY_MODAL.contains("self.cd_host"),
        "the card must name the crab whose folders are on screen"
    );
    assert!(
        DIRECTORY_MODAL.contains("self.cd_loading"),
        "the card must say it is still reading"
    );
    assert!(
        DIRECTORY_MODAL.contains("self.cd_error"),
        "the card must show the host's refusal"
    );
}
