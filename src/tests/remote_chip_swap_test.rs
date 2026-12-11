//! The channel chip and mission control across a crab swap (#3316).
//!
//! Three things are pinned here:
//!
//! 1. The wire answers the host's own channel state (`channel/status`), and
//!    the window classifies it with the same model the host used.
//! 2. A swap drops everything that described the crab left behind: the chip,
//!    the mission-control snapshot and the preview map.
//! 3. A read that lands after a swap is dropped instead of painting the new
//!    crab's screen.
//!
//! The window's half is a gpui view, which this crate does not drive in a
//! test; those parts are pinned by reading the window's source, the same
//! convention the other remote surface tests use.

use crate::a2a::handler::channel::channel_status_answer;
use crate::config::Config;
use crate::remote::instance_client::parse_channel_status;
use crate::ui_core::channel_status::Ownership;

/// The window's chip module.
const WINDOW_CHIP: &str = include_str!("../gui/channel_chip.rs");
/// The shared model both the window and the host read.
const MODEL: &str = include_str!("../ui_core/channel_status.rs");
/// The window's swap.
const INSTANCES: &str = include_str!("../gui/dashboard_instances.rs");
/// The window's mission control screen.
const SCREENS: &str = include_str!("../gui/dashboard_screens.rs");
/// The window's rail, and its preview read.
const RAIL: &str = include_str!("../gui/dashboard_rail.rs");
/// The window's shell, and its chip probe.
const APP: &str = include_str!("../gui/app.rs");

/// A config with one channel carrying a credential.
fn telegram_config() -> Config {
    let mut config = Config::default();
    config.channels.telegram.enabled = true;
    config.channels.telegram.token = Some("123:abc".to_string());
    config
}

#[test]
fn the_wire_answers_the_configured_channels_and_who_serves_them() {
    let dir = tempfile::tempdir().unwrap();
    let locks = dir.path().join("locks");
    std::fs::create_dir(&locks).unwrap();
    let answer = channel_status_answer(&telegram_config(), &locks, "default");
    assert_eq!(answer["channels"], serde_json::json!(["Telegram"]));
    // No lock at all: nothing is claiming the channels.
    assert_eq!(answer["ownership"], serde_json::json!("unowned"));
}

#[test]
fn a_claim_without_an_instance_reads_as_stale() {
    let dir = tempfile::tempdir().unwrap();
    let locks = dir.path().join("locks");
    std::fs::create_dir(&locks).unwrap();
    std::fs::write(locks.join("telegram_ab12.lock"), "1").unwrap();
    let answer = channel_status_answer(&telegram_config(), &locks, "default");
    assert_eq!(answer["ownership"], serde_json::json!("stale"));
}

#[test]
fn a_claim_with_a_live_instance_reads_as_running() {
    let dir = tempfile::tempdir().unwrap();
    let locks = dir.path().join("locks");
    std::fs::create_dir_all(locks.join("instance")).unwrap();
    std::fs::write(locks.join("telegram_ab12.lock"), "1").unwrap();
    std::fs::write(
        locks.join("instance").join("default.lock"),
        std::process::id().to_string(),
    )
    .unwrap();
    let answer = channel_status_answer(&telegram_config(), &locks, "default");
    assert_eq!(answer["ownership"], serde_json::json!("running"));
}

#[test]
fn the_window_classifies_the_hosts_answer_with_the_same_model() {
    let status = parse_channel_status(&serde_json::json!({
        "channels": ["Telegram", "Discord"],
        "ownership": "stale",
    }))
    .expect("a full answer parses");
    assert_eq!(status.channels, vec!["Telegram", "Discord"]);
    assert_eq!(status.ownership, Ownership::Stale);
    // The line the chip draws is the shared model's, not a second copy.
    let line = status.line().expect("a stale host draws a chip");
    assert!(line.contains("Telegram, Discord"));
    assert!(line.contains("start the daemon"));
}

#[test]
fn an_older_host_answers_no_chip_at_all() {
    let status = parse_channel_status(&serde_json::json!({})).expect("an empty answer parses");
    assert!(status.channels.is_empty());
    assert_eq!(status.ownership, Ownership::Unowned);
    assert!(status.line().is_none(), "nothing configured draws no chip");
}

#[test]
fn the_window_and_the_host_share_one_channel_model() {
    // The window re-exports the shared mapping instead of keeping its own.
    assert!(
        WINDOW_CHIP.contains(
            "pub(crate) use opencrabs::ui_core::channel_status::configured_channels_from"
        ),
        "the window must not carry a second copy of the mapping"
    );
    assert!(
        !WINDOW_CHIP.contains("channels.telegram.enabled"),
        "the mapping belongs to the shared model, not to the window"
    );
    assert!(
        MODEL.contains("channels.telegram.enabled"),
        "the shared model must hold the mapping"
    );
    // And the probes behind the ownership word are shared too.
    assert!(WINDOW_CHIP.contains("channel_status::ownership_at("));
    assert!(MODEL.contains("pub fn ownership_at("));
}

/// `crab_switch` from its signature to its closing brace. A fixed byte window
/// broke the day the swap learned to reopen the conversation it left (#3404)
/// and the reads it pins slid past the window's end.
fn crab_switch_body() -> &'static str {
    let at = INSTANCES
        .find("pub(crate) fn crab_switch")
        .expect("the swap is a method on the dashboard");
    let body = INSTANCES.get(at..).expect("find lands on a char boundary");
    let end = body
        .find("\n    }\n")
        .expect("crab_switch closes at the impl's indent");
    body.get(..end)
        .expect("the close starts on a char boundary")
}

#[test]
fn a_swap_drops_what_described_the_crab_left_behind() {
    let clear = INSTANCES
        .find("fn clear_crab_stores")
        .expect("the swap clears the stores");
    let body = &INSTANCES[clear..];
    // The chip, the snapshot and the preview map all belong to the crab that
    // was on screen a moment ago.
    assert!(body.contains("self.channel_chip = None;"));
    assert!(body.contains("self.mc = None;"));
    assert!(body.contains("self.mc_err = None;"));
    assert!(body.contains("self.sessions.previews.clear();"));
    // And the clear happens before the new crab's reads are started.
    let body = crab_switch_body();
    let clear_at = body.find("self.clear_crab_stores();").unwrap();
    let usage_at = body.find("self.reload_usage(cx);").unwrap();
    assert!(clear_at < usage_at, "the old crab's chip must go first");
    assert!(
        body.find("self.fetch_mission_control(cx);").unwrap() > clear_at,
        "the panel must be read again only after the old snapshot is gone"
    );
}

#[test]
fn a_swap_reads_mission_control_again_for_the_new_crab() {
    let body = crab_switch_body();
    assert!(
        body.contains("if self.screen == Screen::MissionControl {"),
        "the panel must be read again when it is the screen on show"
    );
    assert!(body.contains("self.fetch_mission_control(cx);"));
}

#[test]
fn an_answer_from_the_crab_left_is_dropped() {
    // Mission control: the read carries the epoch it started under.
    let fetch = SCREENS.find("pub(crate) fn fetch_mission_control").unwrap();
    let body = &SCREENS[fetch..fetch + 2000];
    assert!(body.contains("let epoch = self.crab_epoch;"));
    assert!(body.contains("if this.crab_epoch != epoch {"));
    // Previews: the same guard, or a row would draw the previous crab's line.
    let previews = RAIL.find("pub(crate) fn refresh_previews").unwrap();
    let body = &RAIL[previews..previews + 3000];
    assert!(body.contains("let epoch = self.crab_epoch;"));
    assert!(body.contains("if this.crab_epoch != epoch {"));
}

#[test]
fn a_remote_crab_is_asked_instead_of_this_ledger_being_queried() {
    // The early return was the blank card: it left a paired crab's rows with no
    // line at all (#3316). `session/previews` (#3335) replaced it, so the read
    // goes through the crab on screen and this machine's ledger is never
    // consulted with the host's ids.
    let previews = RAIL.find("pub(crate) fn refresh_previews").unwrap();
    let body = &RAIL[previews..previews + 3000];
    assert!(
        body.contains("sessions::load_previews(crab, ids)"),
        "the read must carry the crab on screen, not this machine's path"
    );
    assert!(
        !body.contains("let db_path = self.db_path.clone();"),
        "the previews read must not bind this machine's ledger"
    );
    assert!(
        !body.contains("if self.crab.as_remote().is_some()"),
        "a paired crab must no longer be skipped"
    );
}

#[test]
fn the_chip_asks_the_crab_on_screen() {
    let probe = APP.find("// The channel chip's slow probe").unwrap();
    let body = &APP[probe..probe + 5000];
    assert!(
        body.contains("crab.channel_status().await"),
        "the chip must ask the crab it is looking at"
    );
    assert!(body.contains("as_remote().cloned()"));
    assert!(
        body.contains("if this.crab_epoch != epoch {"),
        "an answer for a crab the window left must not paint the new chip"
    );
}
