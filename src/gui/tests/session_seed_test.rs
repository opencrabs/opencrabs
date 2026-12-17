//! A bundle launch re-roots the GLOBAL cwd to home (#3460).
//!
//! A macOS `.app` / Linux `.desktop` / systemd launch roots the process at
//! `/`, which `launch_cwd` heals to `~/.opencrabs` (#3304). `build` seeded the
//! GLOBAL working directory from plain `launch_cwd`, so every session that
//! never persisted its own `/cd` fell back to home the moment the window was
//! opened from a bundle instead of a terminal in the project. The recovery
//! (`last_good_session_dir`) existed but was wired only into new-session
//! creation. The global boot seed and new-session creation must share one
//! recovery-backed decision so an existing user lands on their last real
//! project, not home, and the two call sites cannot drift.
//!
//! The window has no headless harness, so the route is held in the source,
//! the same shape as the hydration pins (#3441). The seed decision itself is
//! pure, so it is also called directly.

use crate::agent_bridge::seed_working_directory;
use std::path::PathBuf;

const BRIDGE: &str = include_str!("../agent_bridge.rs");

#[test]
fn the_global_boot_seed_recovers_the_last_real_session() {
    let (_, after) = BRIDGE
        .split_once("async fn build(")
        .expect("the bootstrap exists");
    let (body, _) = after
        .split_once("\n/// ")
        .expect("the build body ends at the next doc comment");
    assert!(
        body.contains("seeded_launch_cwd("),
        "the global cwd must seed from the last-good-session recovery on a bundle launch (#3460)"
    );
    assert!(
        !body.contains("let working_directory = opencrabs::utils::cwd::launch_cwd();"),
        "the plain launch_cwd global seed re-roots unset sessions to ~/.opencrabs (#3460)"
    );
}

#[test]
fn new_session_creation_shares_the_same_seed() {
    let (_, after) = BRIDGE
        .split_once("pub fn spawn_create_session(")
        .expect("the new-session worker exists");
    let (body, _) = after
        .split_once("\n/// ")
        .expect("the worker body ends at the next doc comment");
    assert!(
        body.contains("seeded_launch_cwd("),
        "new-session creation and the global boot share one seed decision so they cannot drift (#3460, #3304)"
    );
}

#[test]
fn a_bundle_launch_seeds_from_the_last_real_session_not_home() {
    let home = PathBuf::from("/tmp/opencrabs-home-3460");
    let repo = PathBuf::from("/tmp/srv/rs/opencrabs");
    assert_eq!(
        seed_working_directory(true, home.clone(), Some(repo.clone())),
        repo,
        "an accident launch with a recovered project dir lands on the project, not home"
    );
}

#[test]
fn a_bundle_launch_with_no_history_falls_back_to_home() {
    let home = PathBuf::from("/tmp/opencrabs-home-3460");
    assert_eq!(
        seed_working_directory(true, home.clone(), None),
        home,
        "a brand-new install has no session to recover: home is the deterministic fallback"
    );
}

#[test]
fn a_terminal_launch_keeps_its_own_project_dir() {
    let repo = PathBuf::from("/tmp/srv/rs/opencrabs");
    let other = PathBuf::from("/tmp/some/other-3460");
    assert_eq!(
        seed_working_directory(false, repo.clone(), Some(other)),
        repo,
        "a real launch directory is never an accident: the recovery is not consulted"
    );
}
