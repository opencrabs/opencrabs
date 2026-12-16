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
//! the same shape as the hydration pins (#3441).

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