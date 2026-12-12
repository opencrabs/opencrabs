//! The TUI's Connect any crab editor (#3428).
//!
//! The write path lives in `tui::app::settings_rows`, so these run for real
//! against a throwaway home: toggles land in config.toml, the a2a key lands
//! in keys.toml, and clearing removes it from both stores. A drift pin reads
//! the desktop source as text and keeps the TUI's row copy aligned with the
//! desktop's Connect section. No test touches the live config.

use std::path::PathBuf;

use crate::config::Config;
use crate::config::profile::with_home_override;
use crate::tui::app::settings_rows::{self, ConnectKind, ROWS};

const SETTINGS_VIEW_SOURCE: &str = include_str!("../gui/settings_view.rs");
const TUI_STATE_SOURCE: &str = include_str!("../tui/app/state.rs");
const TUI_MESSAGING_SOURCE: &str = include_str!("../tui/app/messaging.rs");
const TUI_HELP_SOURCE: &str = include_str!("../tui/render/help.rs");

fn empty_home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::write(
        home.join("config.toml"),
        "[agent]\napproval_policy = \"ask\"\n",
    )
    .expect("write config");
    std::fs::write(home.join("keys.toml"), "").expect("write empty keys");
    (dir, home)
}

/// A home with remote access already on: the state the a2a row tests
/// exercise, because every a2a row refuses while the rail switch is off,
/// exactly like the desktop's requires gate.
fn enabled_home() -> (tempfile::TempDir, PathBuf) {
    let (dir, home) = empty_home();
    std::fs::write(
        home.join("config.toml"),
        "[agent]\napproval_policy = \"ask\"\n\n[gui]\ninstance_rail = true\n",
    )
    .expect("write config");
    (dir, home)
}

fn loaded() -> Config {
    Config::load().expect("config loads")
}

fn row(key: &str) -> &'static settings_rows::ConnectRow {
    ROWS.iter()
        .find(|row| row.key == key)
        .expect("the row exists")
}

#[test]
fn toggles_write_the_config_file() {
    let (_temp, home) = empty_home();
    with_home_override(home.clone(), || {
        let rail = row("instance_rail");
        let config = loaded();
        assert_eq!(
            settings_rows::flip(rail, &config).as_deref(),
            Ok("saved gui.instance_rail = true"),
            "the remote access switch saves and answers with the new value"
        );
        assert_eq!(loaded().gui.instance_rail, true);

        let listener = row("enabled");
        let config = loaded();
        assert_eq!(
            settings_rows::flip(listener, &config).as_deref(),
            Ok("saved a2a.enabled = true; restart to apply"),
            "the listener switch carries the honest restart note"
        );
        assert_eq!(loaded().a2a.enabled, true);
    });
}

#[test]
fn the_port_row_refuses_junk_and_saves_whole_numbers() {
    let (_temp, home) = enabled_home();
    with_home_override(home.clone(), || {
        let port = row("port");
        let config = loaded();
        assert_eq!(
            settings_rows::commit(port, "not a port", &config),
            Err("port is a whole number from 1 to 65535".to_string())
        );
        assert_eq!(
            settings_rows::commit(port, "0", &config),
            Err("port is a whole number from 1 to 65535".to_string()),
            "zero is not a port, it is an unbound socket"
        );
        assert_eq!(
            settings_rows::commit(port, "70000", &config),
            Err("port is a whole number from 1 to 65535".to_string()),
            "the range cap is 65535, not whatever a u64 would take"
        );
        assert_eq!(
            settings_rows::commit(port, " 18790 ", &config).as_deref(),
            Ok("saved a2a.port = 18790; restart to apply")
        );
        assert_eq!(loaded().a2a.port, 18790);
    });
}

#[test]
fn text_and_list_rows_round_trip_through_config() {
    let (_temp, home) = enabled_home();
    with_home_override(home.clone(), || {
        let bind = row("bind");
        let config = loaded();
        assert_eq!(
            settings_rows::commit(bind, "0.0.0.0", &config).as_deref(),
            Ok("saved a2a.bind = 0.0.0.0; restart to apply")
        );
        assert_eq!(loaded().a2a.bind, "0.0.0.0");

        let origins = row("allowed_origins");
        let config = loaded();
        assert_eq!(
            settings_rows::commit(origins, " http://a:1, http://b:2 ", &config).as_deref(),
            Ok("saved a2a.allowed_origins = http://a:1, http://b:2; restart to apply")
        );
        assert_eq!(
            loaded().a2a.allowed_origins,
            vec!["http://a:1".to_string(), "http://b:2".to_string()]
        );

        let config = loaded();
        assert_eq!(
            settings_rows::commit(origins, "", &config).as_deref(),
            Ok("saved a2a.allowed_origins = none; restart to apply"),
            "an emptied list writes an empty array, the deny-cross-origin state"
        );
        assert!(loaded().a2a.allowed_origins.is_empty());
    });
}

#[test]
fn an_empty_text_commit_writes_nothing() {
    let (_temp, home) = enabled_home();
    with_home_override(home.clone(), || {
        let bind = row("bind");
        let config = loaded();
        assert_eq!(
            settings_rows::commit(bind, "", &config),
            Err("nothing typed".to_string()),
            "an empty text row never writes an empty bind address"
        );
    });
}

#[test]
fn the_masked_key_goes_to_keys_toml_and_never_echoes() {
    let (_temp, home) = enabled_home();
    with_home_override(home.clone(), || {
        let key = row("api_key");
        let config = loaded();
        assert_eq!(
            settings_rows::commit(key, "hunter2", &config).as_deref(),
            Ok("saved a2a.api_key; restart to apply"),
            "the key saves with no note of a listener restart, nothing of the value"
        );

        let config_text = std::fs::read_to_string(home.join("config.toml")).expect("read config");
        assert!(
            !config_text.contains("hunter2"),
            "the typed key must never land in config.toml: the loader merges \
             keys.toml over it, so config.toml would be clobbered on restart"
        );
        let keys_text = std::fs::read_to_string(home.join("keys.toml")).expect("read keys");
        assert!(keys_text.contains("a2a"), "the key's home is keys.toml");

        assert_eq!(
            settings_rows::row_text(key, &loaded()),
            "configured",
            "rows paint a state, never the value"
        );

        let config = loaded();
        assert_eq!(
            settings_rows::commit(key, "", &config),
            Err("empty key not written; clear removes it".to_string()),
            "an empty commit does not silently clear; clearing is its own action"
        );
    });
}

#[test]
fn clearing_the_key_removes_it_from_both_stores() {
    let (_temp, home) = enabled_home();
    with_home_override(home.clone(), || {
        let key = row("api_key");
        let config = loaded();
        settings_rows::commit(key, "hunter2", &config).expect("save the key");

        let config = loaded();
        assert_eq!(
            settings_rows::clear_key(key, &config).as_deref(),
            Ok("cleared a2a.api_key")
        );
        assert_eq!(
            loaded().a2a.api_key,
            None,
            "a leftover keys.toml value would win the load merge, so both go"
        );
        let keys_text = std::fs::read_to_string(home.join("keys.toml")).expect("read keys");
        assert!(!keys_text.contains("hunter2"));
    });
}

#[test]
fn the_bind_guard_mirrors_the_desktop_rule() {
    let (_temp, home) = enabled_home();
    with_home_override(home.clone(), || {
        let config = loaded();
        assert_eq!(
            settings_rows::bind_guard(&config),
            None,
            "the default loopback bind with no key is exactly the safe case"
        );

        let bind = row("bind");
        let config = loaded();
        settings_rows::commit(bind, "0.0.0.0", &config).expect("save the bind");
        let config = loaded();
        assert_eq!(
            settings_rows::bind_guard(&config),
            Some("refused at startup: non-loopback bind needs an api key"),
            "the editor warns the same words the gateway refuses with"
        );

        let key = row("api_key");
        let config = loaded();
        settings_rows::commit(key, "hunter2", &config).expect("save the key");
        let config = loaded();
        assert_eq!(
            settings_rows::bind_guard(&config),
            None,
            "with a key configured the non-loopback bind is legitimate"
        );
    });
}

#[test]
fn gated_rows_refuse_until_remote_access_is_on() {
    let (_temp, home) = empty_home();
    with_home_override(home.clone(), || {
        let listener = row("enabled");
        let config = loaded();
        assert_eq!(
            settings_rows::commit(listener, "true", &config),
            Err("enable remote access first".to_string()),
            "a2a rows are gated on the rail switch, like the desktop requires field"
        );

        let rail = row("instance_rail");
        let config = loaded();
        settings_rows::flip(rail, &config).expect("turn remote access on");
        let config = loaded();
        assert_eq!(
            settings_rows::flip(listener, &config).as_deref(),
            Ok("saved a2a.enabled = true; restart to apply"),
            "with the rail on, the listener row answers"
        );
    });
}

#[test]
fn the_row_copy_matches_the_desktop_specs_in_order() {
    // The TUI cannot import the desktop binary's settings_view.rs, so it
    // carries a copy; this pin reads the desktop source and fails when the
    // two drift apart in rows or order. The needle is the exact two-line
    // shape a SettingSpec literal uses, so a key of the same name in some
    // other section cannot satisfy it. Update both sides together.
    let mut search_from = 0;
    for row in ROWS {
        let needle = format!(
            "section: \"{}\",\n        key: \"{}\",",
            row.section, row.key
        );
        let at = SETTINGS_VIEW_SOURCE[search_from..]
            .find(&needle)
            .expect("the desktop source still declares this row, in this order")
            + search_from;
        search_from = at;
    }
    assert_eq!(ROWS.len(), 6, "remote access plus the five a2a rows");
}

#[test]
fn the_tui_page_wires_the_editor_end_to_end() {
    assert!(
        TUI_MESSAGING_SOURCE.contains("\"/settings\" =>"),
        "the dispatcher must answer /settings or the command is a dead pin"
    );
    assert!(
        TUI_STATE_SOURCE.contains("settings_rows::ROWS"),
        "the state machine must walk the shared row list"
    );
    assert!(
        TUI_STATE_SOURCE.contains("AppMode::Settings =>"),
        "the settings mode needs its own keyboard arm, not the help arm"
    );
    assert!(
        TUI_HELP_SOURCE.contains("CONNECT ANY CRAB"),
        "the page must render the section or nothing is editable on it"
    );
}

#[test]
fn the_masked_row_starts_empty_and_never_reveals() {
    let (_temp, home) = enabled_home();
    with_home_override(home.clone(), || {
        let key = row("api_key");
        let config = loaded();
        settings_rows::commit(key, "hunter2", &config).expect("save the key");
        assert_eq!(
            settings_rows::edit_buffer(key, &loaded()),
            String::new(),
            "the editor starts empty: showing the key to let someone edit it \
             would print the secret on screen"
        );
        assert_eq!(key.kind, ConnectKind::MaskedKey);
    });
}
