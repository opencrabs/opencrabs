//! The TUI's local Connect any crab editor (#3428).
//!
//! The desktop keeps its row table in the GUI binary's `settings_view.rs`,
//! which the TUI cannot import, so this module carries its own copy of the
//! six Connect rows and the write path they share. A drift test in
//! `src/tests` reads both sources as text and pins the copies together,
//! the same way the remote-visible wire pins work.
//!
//! Everything here writes this machine's own config, exactly the desktop's
//! local path: `Config::write_key` / `write_key_string` for scalars and
//! strings, `write_keys_key` for the a2a api key because the loader merges
//! `keys.toml` over `config.toml` on start, and `remove_key` plus
//! `remove_secret_section` to clear it. The masked value is never echoed
//! back anywhere: rows paint "configured" or "not configured", and nothing
//! returns the typed material.

use crate::config::Config;

/// What a row's control does to its value. Mirrors the desktop's
/// `SettingKind` for the Connect section only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectKind {
    /// A boolean: enter flips it.
    Toggle,
    /// One line of free text: enter arms a typed editor, enter again saves.
    Text,
    /// A tcp port: the same editor, but only a whole number in 1..=65535
    /// saves; anything else keeps the editor armed with the reason.
    Port,
    /// A comma-separated list: enter arms an editor over the joined text,
    /// and saving splits it back into items.
    List,
    /// A secret: enter arms an editor that never shows the current value,
    /// typed characters paint as dots, and an empty commit writes nothing.
    /// Clearing is a separate action, like the desktop's clear button.
    MaskedKey,
}

/// One row of the TUI's Connect any crab editor, mirroring the desktop
/// spec: same rows, same order, same labels. `requires_rail` mirrors
/// `requires: Some(("gui", "instance_rail"))`.
pub struct ConnectRow {
    pub section: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub kind: ConnectKind,
    pub restart: bool,
    pub requires_rail: bool,
}

/// The six Connect rows, in the desktop SPECS order: remote access first,
/// then the five a2a rows it gates. The home rows stay desktop-only
/// because the TUI page has no home square to name.
pub const ROWS: &[ConnectRow] = &[
    ConnectRow {
        section: "gui",
        key: "instance_rail",
        label: "Remote access",
        kind: ConnectKind::Toggle,
        restart: false,
        requires_rail: false,
    },
    ConnectRow {
        section: "a2a",
        key: "enabled",
        label: "A2A listener",
        kind: ConnectKind::Toggle,
        restart: true,
        requires_rail: true,
    },
    ConnectRow {
        section: "a2a",
        key: "bind",
        label: "A2A bind address",
        kind: ConnectKind::Text,
        restart: true,
        requires_rail: true,
    },
    ConnectRow {
        section: "a2a",
        key: "port",
        label: "A2A port",
        kind: ConnectKind::Port,
        restart: true,
        requires_rail: true,
    },
    ConnectRow {
        section: "a2a",
        key: "api_key",
        label: "A2A api key",
        kind: ConnectKind::MaskedKey,
        restart: true,
        requires_rail: true,
    },
    ConnectRow {
        section: "a2a",
        key: "allowed_origins",
        label: "Allowed origins",
        kind: ConnectKind::List,
        restart: true,
        requires_rail: true,
    },
];

fn restart_note(row: &ConnectRow) -> &'static str {
    if row.restart {
        "; restart to apply"
    } else {
        ""
    }
}

/// What a row paints as: the desktop's `value_label` rules, read from the
/// live merged config. The masked row names a state, never a value.
pub fn row_text(row: &ConnectRow, config: &Config) -> String {
    let a2 = &config.a2a;
    match (row.section, row.key, row.kind) {
        ("gui", "instance_rail", _) | ("a2a", "enabled", _) => {
            let on = if row.section == "gui" {
                config.gui.instance_rail
            } else {
                a2.enabled
            };
            if on { "on" } else { "off" }.to_string()
        }
        ("a2a", "bind", _) => a2.bind.clone(),
        ("a2a", "port", _) => a2.port.to_string(),
        ("a2a", "api_key", _) => if a2.api_key.is_some() {
            "configured"
        } else {
            "not configured"
        }
        .to_string(),
        ("a2a", "allowed_origins", _) => {
            if a2.allowed_origins.is_empty() {
                "none".to_string()
            } else {
                a2.allowed_origins.join(", ")
            }
        }
        _ => String::new(),
    }
}

/// The desktop's requires gate: an a2a row refuses everything while the
/// remote access switch is off, because the listener it configures would
/// not start anyway.
pub fn row_gated(row: &ConnectRow, config: &Config) -> bool {
    row.requires_rail && !config.gui.instance_rail
}

/// The desktop's bind guard, out of the live config: a bind address that
/// is not loopback without an api key is refused at gateway startup
/// (a2a/server.rs), so the editor says so instead of implying the save
/// turned the gateway into something reachable.
pub fn bind_guard(config: &Config) -> Option<&'static str> {
    if config.a2a.api_key.is_some() {
        return None;
    }
    let loopback = config
        .a2a
        .bind
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    if loopback {
        return None;
    }
    Some("refused at startup: non-loopback bind needs an api key")
}

/// The typed buffer a row's editor starts from. Text rows edit over their
/// current value; the masked row starts empty, because showing the key to
/// let the user "edit" it would print the secret on screen.
pub fn edit_buffer(row: &ConnectRow, config: &Config) -> String {
    match row.kind {
        ConnectKind::MaskedKey => String::new(),
        _ => row_text(row, config),
    }
}

/// Flip a Toggle row. The typed path never calls this.
pub fn flip(row: &ConnectRow, config: &Config) -> Result<String, String> {
    if row_gated(row, config) {
        return Err("enable remote access first".to_string());
    }
    if row.kind != ConnectKind::Toggle {
        return Err(format!("{}.{} is not a switch", row.section, row.key));
    }
    let (current, section, key) = if row.section == "gui" {
        (config.gui.instance_rail, row.section, row.key)
    } else {
        (config.a2a.enabled, row.section, row.key)
    };
    let next = (!current).to_string();
    match Config::write_key(section, key, &next) {
        Ok(_) => Ok(format!(
            "saved {section}.{key} = {next}{note}",
            note = restart_note(row)
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// Commit the armed typed buffer for `row`. The answer is the message the
/// user sees; `Err` keeps the editor armed so a bad value can be fixed
/// instead of dropped.
pub fn commit(row: &ConnectRow, edit: &str, config: &Config) -> Result<String, String> {
    if row_gated(row, config) {
        return Err("enable remote access first".to_string());
    }
    let typed = edit.trim();
    let note = restart_note(row);
    match row.kind {
        ConnectKind::Toggle => flip(row, config),
        ConnectKind::Port => match typed.parse::<u16>() {
            Ok(port) if port > 0 => {
                match Config::write_key(row.section, row.key, &port.to_string()) {
                    Ok(_) => Ok(format!("saved {}.{} = {port}{note}", row.section, row.key)),
                    Err(e) => Err(e.to_string()),
                }
            }
            _ => Err("port is a whole number from 1 to 65535".to_string()),
        },
        ConnectKind::List => {
            let items: Vec<String> = typed
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect();
            let serialised = serde_json::to_string(&items).map_err(|e| e.to_string())?;
            let joined = items.join(", ");
            let shown = if items.is_empty() {
                "none".to_string()
            } else {
                joined
            };
            match Config::write_key(row.section, row.key, &serialised) {
                Ok(_) => Ok(format!("saved {}.{} = {shown}{note}", row.section, row.key)),
                Err(e) => Err(e.to_string()),
            }
        }
        ConnectKind::Text => {
            if typed.is_empty() {
                return Err("nothing typed".to_string());
            }
            match Config::write_key_string(row.section, row.key, typed) {
                Ok(_) => Ok(format!("saved {}.{} = {typed}{note}", row.section, row.key)),
                Err(e) => Err(e.to_string()),
            }
        }
        ConnectKind::MaskedKey => {
            if typed.is_empty() {
                return Err("empty key not written; clear removes it".to_string());
            }
            // The a2a key's home is keys.toml, like every other api key:
            // the loader merges it over the config value on start, so
            // writing config.toml instead would be silently clobbered.
            match Config::write_keys_key(row.section, row.key, typed) {
                Ok(_) => Ok(format!("saved {}.{}{note}", row.section, row.key)),
                Err(e) => Err(e.to_string()),
            }
        }
    }
}

/// Remove the a2a api key from both stores: `remove_key` for the config
/// value and `remove_secret_section` for the keys.toml block, because the
/// loader merges keys over config and a leftover there would win.
pub fn clear_key(row: &ConnectRow, config: &Config) -> Result<String, String> {
    if row_gated(row, config) {
        return Err("enable remote access first".to_string());
    }
    if row.kind != ConnectKind::MaskedKey {
        return Err(format!("{}.{} has no key to clear", row.section, row.key));
    }
    Config::remove_key(row.section, row.key)
        .and_then(|()| Config::remove_secret_section(&format!("{}.{}", row.section, row.key)))
        .map(|()| format!("cleared {}.{}", row.section, row.key))
        .map_err(|e| e.to_string())
}
