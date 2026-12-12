//! The remote settings surface (#3310): what a paired peer may read and
//! write of a host's config, and the desktop table it mirrors.
//!
//! The window's settings modal used to read and write THIS machine's config
//! no matter which crab was on screen, so a window looking at a paired crab
//! showed the wrong values and wrote them to the wrong file. The fix is a
//! small wire surface (`config/get`, `config/set`, `config/remove`), and the
//! risk in a wire surface is exactly what it carries: a host that answers
//! more than the table draws is a host that leaks its config to every peer.
//!
//! These tests pin the two ends of that contract. The wire's key list and
//! the modal's row list must be the same set, and the visible config must
//! hold nothing that is not a row.

use crate::config::types::Config;

/// The desktop's settings table, in source. The window has no headless
/// harness, so the table is read where it is written, the same way the
/// instance-rail tests read the GUI's mount rules.
const SETTINGS_VIEW: &str = include_str!("../gui/settings_view.rs");

/// The A2A handler that serves the surface, in source: the write path has to
/// go through the config's own locked, revalidating route, and the refusal
/// of a key outside the table has to happen before the file is opened.
const CONFIG_HANDLER: &str = include_str!("../a2a/handler/config.rs");

/// Every `(section, key)` the desktop table owns, read out of `SPECS`.
fn modal_spec_keys() -> Vec<(String, String)> {
    let block = SETTINGS_VIEW
        .split("pub const SPECS")
        .nth(1)
        .expect("SPECS is declared")
        .split("\n];")
        .next()
        .expect("SPECS is a list");
    let mut out = Vec::new();
    let mut section = String::new();
    for line in block.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("section: \"") {
            section = value.trim_end_matches("\",").to_string();
        } else if let Some(value) = line.strip_prefix("key: \"") {
            out.push((section.clone(), value.trim_end_matches("\",").to_string()));
        }
    }
    out
}

/// The wire's key list is the shareable part of the modal's row list, in
/// the table's order. A key on the wire that the modal cannot paint is a
/// config leak; a shareable row the wire cannot answer is a row showing
/// "off" on a host that has it on. Rows the table keeps to this machine
/// (the a2a api key) sit in `SPECS` but never join the wire list, so the
/// wire list may be a subset, never a superset, and the order must agree.
#[test]
fn the_wire_keys_are_the_modals_rows() {
    let modal = modal_spec_keys();
    assert!(
        !modal.is_empty(),
        "the modal's specs could not be read out of the source"
    );
    let wire: Vec<(String, String)> = Config::REMOTE_VISIBLE_KEYS
        .iter()
        .map(|(section, key)| (section.to_string(), key.to_string()))
        .collect();
    for key in &wire {
        assert!(
            modal.contains(key),
            "{key:?} is on the wire but the desktop table has no row for it"
        );
    }
    let shareable: Vec<(String, String)> = modal
        .iter()
        .filter(|key| wire.contains(key))
        .cloned()
        .collect();
    assert_eq!(
        shareable, wire,
        "the wire's visible keys and the desktop table drifted apart"
    );
}

/// Every visible key has a reader in the config: a key the config cannot
/// answer paints as an empty row instead of a value.
#[test]
fn every_visible_key_answers_a_value() {
    let config = Config::default();
    let visible = config.remote_visible();
    let sections = visible.as_object().expect("an object");
    for (section, keys) in sections {
        let keys = keys.as_object().expect("a section object");
        assert!(!keys.is_empty(), "{section} carries no visible key");
        for (key, value) in keys {
            assert!(
                !value.is_null() || key == "redact_group" || key == "redact_dm",
                "{section}.{key} answered null: the config has no reader for it"
            );
        }
    }
}

/// The visible config holds nothing but the table's rows: no provider
/// blob, no path, no key. This is the whole point of the surface being a
/// list instead of the file.
#[test]
fn the_visible_config_carries_no_secret() {
    let config = Config::default();
    let visible = config.remote_visible();
    let rendered = visible.to_string();
    for forbidden in ["api_key", "token", "password", "secret"] {
        assert!(
            !rendered.to_lowercase().contains(forbidden),
            "the visible config mentions {forbidden}: {rendered}"
        );
    }
}

/// A key outside the table is refused before the file is touched, on both
/// write shapes, and the refusal names the key.
#[test]
fn the_handler_refuses_a_key_outside_the_table() {
    assert!(
        CONFIG_HANDLER.contains("Config::remote_settable(&p.section, &p.key)"),
        "the handler must check the key against the table before writing"
    );
    assert!(
        !Config::remote_settable("agent", "session_notify_enabled"),
        "a key with no row must not be settable over the wire"
    );
    assert!(Config::remote_settable("agent", "debug_logs"));
}

/// The host's writes go through the config's own write path, so a value the
/// host would refuse locally is refused over the wire too.
#[test]
fn the_handler_writes_through_the_config_route() {
    assert!(
        CONFIG_HANDLER.contains("Config::write_key("),
        "the handler must use the config's own write path"
    );
    assert!(
        CONFIG_HANDLER.contains("Config::write_key_string("),
        "a choice row's value must stay a TOML string"
    );
}

/// The Connect rows ride the wire as reads only (#3428): the rescope grants
/// no paired-crab writes, and a peer must not be able to flip the gateway's
/// own switch, port or origins and lock the host's remote access out from
/// under it. Reads stay open, so the paired table still paints real values.
#[test]
fn the_connect_rows_are_reads_never_writes() {
    for key in ["enabled", "bind", "port", "allowed_origins"] {
        assert!(
            !Config::remote_settable("a2a", key),
            "a2a.{key} must not be writable over the wire"
        );
    }
    assert!(
        !Config::remote_settable("a2a", Config::MASKED_STATE_KEY),
        "the masked claim is not a row anyone may write"
    );
    let visible = Config::default().remote_visible();
    let a2a = visible
        .get("a2a")
        .and_then(|s| s.as_object())
        .expect("a2a answers");
    for key in ["enabled", "bind", "port", "allowed_origins"] {
        assert!(
            a2a.contains_key(key),
            "a2a.{key} must stay readable: {a2a:?}"
        );
    }
}

/// The masked api key never rides the wire; its configured state answers as
/// a bare boolean under `MASKED_STATE_KEY` (#3428). A host with a key claims
/// configured, one without claims not, and an older host that answers
/// nothing leaves the row at "not configured".
#[test]
fn the_masked_key_answers_only_its_configured_claim() {
    let mut config = Config::default();
    assert_eq!(
        config
            .remote_visible()
            .get("a2a")
            .unwrap()
            .get(Config::MASKED_STATE_KEY),
        Some(&serde_json::json!(false)),
        "no key means the claim says not configured"
    );
    config.a2a.api_key = Some("sk-test".to_string());
    assert_eq!(
        config
            .remote_visible()
            .get("a2a")
            .unwrap()
            .get(Config::MASKED_STATE_KEY),
        Some(&serde_json::json!(true)),
        "a configured key claims exactly that, never the material"
    );
    let rendered = config.remote_visible().to_string();
    assert!(
        !rendered.contains("sk-test"),
        "the claim must not leak the value"
    );
}
