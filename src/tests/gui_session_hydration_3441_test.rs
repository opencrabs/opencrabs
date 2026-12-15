//! Opening a conversation never hydrated its saved pair (#3441). The open
//! path loaded only the transcript: the `/cd` row was read at boot (#3305)
//! and at turn start, the provider/model pair only at turn start or an
//! explicit switch. Every display reader falls back to the GLOBAL handles
//! while the in-memory maps are empty, so a rail click showed the launch
//! directory and the default model, and the cd picker or a new session could
//! bake those wrong values into rows. The open path now spawns one hydration
//! worker per conversation, and the boot/pane restore hydrates the pair with
//! the cwd. The window has no headless harness, so the route is held in the
//! source, the same shape as the restart pins (#3305).

const NAV: &str = include_str!("../gui/dashboard_nav.rs");
const BRIDGE: &str = include_str!("../gui/agent_bridge.rs");
const TURNS: &str = include_str!("../gui/dashboard_turns.rs");

#[test]
fn every_open_hydrates_the_saved_pair() {
    let (_, after) = NAV
        .split_once("pub(crate) fn open_session_handing_back(")
        .expect("the open path exists");
    let (body, _) = after
        .split_once("\n    /// ")
        .expect("the open body ends at the next doc comment");
    assert!(
        body.contains("spawn_hydrate_session("),
        "every door into a conversation must hydrate its saved cwd and pair"
    );
}

#[test]
fn the_hydration_worker_restores_both_handles() {
    let (_, after) = BRIDGE
        .split_once("pub fn spawn_hydrate_session(")
        .expect("the hydration worker exists");
    let (body, _) = after
        .split_once("\n/// ")
        .expect("the worker body ends at the next doc comment");
    assert!(
        body.contains("restore_persisted_working_directory"),
        "the saved /cd row is half of what the open must read back"
    );
    assert!(
        body.contains("hydrate_session_pair"),
        "the saved provider/model pair is the other half"
    );
    assert!(
        body.contains("TurnEvent::SessionHydrated"),
        "the window must hear the pair landed or a stale footer outlives the fix"
    );
}

#[test]
fn the_pair_hydration_installs_the_saved_model() {
    let (_, after) = BRIDGE
        .split_once("async fn hydrate_session_pair(")
        .expect("the pair hydration helper exists");
    let (body, _) = after
        .split_once("\n/// ")
        .expect("the helper body ends at the next doc comment");
    assert!(
        body.contains("ensure_session_provider_restored"),
        "the row's pair must reach the per-session maps, not just the transcript"
    );
    assert!(
        body.contains("provider_name.as_deref()"),
        "the saved provider name is what the restore matches on"
    );
    assert!(
        body.contains("model.as_deref()"),
        "the saved model is the pick the displays must show"
    );
}

#[test]
fn the_boot_restore_hydrates_the_pair_too() {
    let (_, after) = BRIDGE
        .split_once("pub fn spawn_restore_boot_cwd(")
        .expect("the boot cwd restore worker exists");
    let (body, _) = after
        .split_once("\n/// ")
        .expect("the worker body ends at the next doc comment");
    assert!(
        body.contains("hydrate_session_pair"),
        "a restored pane shows its own model pick, not the global default"
    );
}

#[test]
fn the_drain_repaints_on_hydration() {
    let (_, turns) = TURNS
        .split_once("agent_bridge::TurnEvent::SessionHydrated =>")
        .expect("the drain answers the hydration event");
    let (arm, _) = turns
        .split_once("\n                }")
        .expect("the arm ends at its closing brace");
    assert!(
        arm.contains("cx.notify()"),
        "the footer and pickers re-read the handles on the repaint"
    );
}
