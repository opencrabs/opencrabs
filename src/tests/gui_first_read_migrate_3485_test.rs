//! #3485: the window's first ledger read runs after the schema lands.
//!
//! On a fresh profile `app::run` spawned the bootstrap thread (which connects
//! and migrates) and immediately read the ledger on the main thread: usage,
//! sessions, hints, favorites and the topic sidecars. Those reads open the
//! ledger with pragmas only — a read must not run migrations against a daemon
//! that owns the schema (`src/ui_core/crab_source.rs`, `LocalCrab`) — so on a
//! fresh file the main thread won the race and painted
//! `Failed to list sessions: ... no such table: sessions` in the rail.
//!
//! The fix lands the schema before the first read, through the boot helper
//! `boot::ensure_ledger` over `db::ensure_migrated_blocking`. These tests pin
//! both halves: the order in the window's boot, and that a fresh ledger
//! prepared by that step answers an empty session list instead of
//! `no such table`.

use crate::config::profile::with_home_override;
use crate::db::repository::SessionListOptions;
use crate::db::{Database, ensure_migrated_blocking};
use crate::services::{ServiceContext, SessionService};

const APP: &str = include_str!("../gui/app.rs");
const BOOT: &str = include_str!("../gui/boot.rs");

#[test]
fn the_window_lands_the_schema_before_its_first_ledger_read() {
    let migrate = APP
        .find("ensure_ledger(&db_path)")
        .expect("the boot lands the ledger schema before the window reads it");
    for read in [
        "load_view(",
        "sessions::load_sessions(",
        "sessions::load_favorites(",
        "sessions::load_topics(",
        "hint_dismiss::load(",
    ] {
        let at = APP
            .find(read)
            .unwrap_or_else(|| panic!("the window's first read `{read}` is missing"));
        assert!(
            migrate < at,
            "the schema must land before the window's first read `{read}`"
        );
    }
    assert!(
        BOOT.contains("ensure_migrated_blocking"),
        "the boot helper must run the ledger migrations"
    );
}

#[tokio::test]
async fn a_fresh_ledger_answers_the_rail_after_the_boot_migrates_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("opencrabs.db");
    // A fresh profile has no file and so no `sessions` table.
    assert!(!db_path.exists());

    // The boot step the window runs before its first read.
    with_home_override(tmp.path().to_path_buf(), || {
        ensure_migrated_blocking(&db_path).expect("a fresh ledger migrates at boot")
    });

    let db = Database::connect(&db_path).await.expect("connect");
    assert_eq!(
        db.get_user_version().await.expect("user_version"),
        Database::MIGRATION_COUNT as i64,
        "the boot step lands the full schema"
    );
    let sessions = SessionService::new(ServiceContext::new(db.pool().clone()))
        .list_sessions(SessionListOptions::default())
        .await
        .expect("the rail's first read runs after the schema lands");
    assert!(sessions.is_empty(), "a fresh profile has no sessions yet");
}
