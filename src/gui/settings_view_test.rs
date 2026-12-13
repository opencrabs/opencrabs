//! Behaviour tests for the desktop settings model (#2878).

use opencrabs::config::{Config, ProviderConfig};

use crate::settings_view::{
    RowValue, SPECS, SettingKind, SettingSpec, SettingsSection, WriteOp, advance, bind_guard_note,
    bind_warning, credential_rows, current_values, home_display_name, pane_index, parse_port,
    row_editable, section_rows, step_number, value_from_json, value_label, values_from_json,
    write_op,
};

fn spec_of(key: &str) -> &'static SettingSpec {
    SPECS.iter().find(|s| s.key == key).expect("spec exists")
}

fn spec_index(key: &str) -> usize {
    SPECS
        .iter()
        .position(|s| s.key == key)
        .expect("spec exists")
}

fn value_of(config: &Config, key: &str) -> RowValue {
    let index = SPECS
        .iter()
        .position(|spec| spec.key == key)
        .expect("setting exists");
    current_values(config)
        .into_iter()
        .nth(index)
        .expect("one value per setting")
}

/// The desktop's default values with remote access switched on, so the
/// Connect pane's dependent rows are visible to the paint-order tests.
fn rail_on_values() -> Vec<RowValue> {
    let mut values = current_values(&Config::default());
    values[spec_index("instance_rail")] = RowValue::Bool(true);
    values
}

#[test]
fn every_spec_has_a_reader_and_a_real_control() {
    let src = include_str!("settings_view.rs");
    let readers = src
        .split("pub fn current_values")
        .nth(1)
        .and_then(|tail| tail.split("pub fn credential_rows").next())
        .expect("current_values has a body before credential_rows");
    let mut seen: Vec<(&str, &str)> = Vec::new();
    for spec in SPECS {
        assert!(!spec.label.is_empty(), "{} has no label", spec.key);
        // Every row explains itself: the master switch that used to explain
        // the notification children is gone (#3118), so nothing inherits a
        // blurb from above any more.
        assert!(!spec.blurb.is_empty(), "{} has no blurb", spec.key);
        assert!(
            !seen.contains(&(spec.section, spec.key)),
            "{}.{} is listed twice",
            spec.section,
            spec.key
        );
        seen.push((spec.section, spec.key));
        let pair = format!("(\"{}\", \"{}\")", spec.section, spec.key);
        assert!(readers.contains(&pair), "current_values misses {pair}");
        match spec.kind {
            SettingKind::Choice(options) => {
                assert!(!options.is_empty(), "{} cycles nothing", spec.key)
            }
            SettingKind::Number { min, step, max } => {
                assert!(step > 0, "{} cannot step", spec.key);
                assert!(min <= max, "{} has an inverted range", spec.key);
            }
            _ => {}
        }
    }
}

#[test]
fn every_row_declares_a_paintable_section() {
    let values = rail_on_values();
    let mut painted = 0;
    for section in SettingsSection::ALL {
        if section == SettingsSection::Credentials {
            continue;
        }
        let rows = section_rows(section, &values, 0);
        assert!(
            !rows.is_empty(),
            "{} paints no rows, so the rail would open an empty pane",
            section.label()
        );
        painted += rows.len();
    }
    // No row is orphaned and none is painted twice.
    assert_eq!(painted, SPECS.len());
}

#[test]
fn connect_dependents_wait_for_remote_access() {
    let off = current_values(&Config::default());
    let on = rail_on_values();

    // With remote access off the pane holds the switch and the two home
    // identity rows, which are local display prefs with no dependency on
    // remote access; every a2a row is invisible to paint and navigation.
    let hidden = section_rows(SettingsSection::Connect, &off, 0);
    assert_eq!(
        hidden,
        vec![
            spec_index("instance_rail"),
            spec_index("home_name"),
            spec_index("home_glyph"),
        ]
    );

    // With it on, the switch is the pane's first row and the a2a rows
    // follow in table order, with the home identity rows closing the pane.
    let shown = section_rows(SettingsSection::Connect, &on, 0);
    assert_eq!(
        shown,
        vec![
            spec_index("instance_rail"),
            spec_index("enabled"),
            spec_index("bind"),
            spec_index("port"),
            spec_index("api_key"),
            spec_index("allowed_origins"),
            spec_index("home_name"),
            spec_index("home_glyph"),
        ]
    );
    assert_eq!(SPECS[shown[0]].label, "Remote access");
}

#[test]
fn sections_paint_their_own_rows_only() {
    let values = rail_on_values();
    let notifications = section_rows(SettingsSection::Notifications, &values, 0);
    assert_eq!(notifications.len(), 2);
    for index in &notifications {
        assert_eq!(SPECS[*index].group, SettingsSection::Notifications);
    }
    // The approval policy is General, never swept into a neighbouring pane.
    let general = section_rows(SettingsSection::General, &values, 0);
    assert_eq!(general, vec![spec_index("approval_policy")]);
}

#[test]
fn credentials_are_the_last_section_only() {
    let values = rail_on_values();
    let creds = section_rows(SettingsSection::Credentials, &values, 3);
    assert_eq!(creds, vec![SPECS.len(), SPECS.len() + 1, SPECS.len() + 2]);
    for section in SettingsSection::ALL {
        if section == SettingsSection::Credentials {
            continue;
        }
        let rows = section_rows(section, &values, 3);
        assert!(
            rows.iter().all(|row| *row < SPECS.len()),
            "{} must not paint a credential row",
            section.label()
        );
    }
}

#[test]
fn pane_index_tracks_the_cursor_inside_its_section() {
    let values = rail_on_values();
    let memory = section_rows(SettingsSection::Memory, &values, 2);
    for (position, row) in memory.iter().enumerate() {
        assert_eq!(
            pane_index(SettingsSection::Memory, *row, &values, 2),
            position
        );
    }
    // A credential row scrolls to its own place in the credentials pane.
    assert_eq!(
        pane_index(SettingsSection::Credentials, SPECS.len() + 1, &values, 2),
        1
    );
}

#[test]
fn tab_walks_the_rail_both_ways_and_wraps() {
    assert_eq!(SettingsSection::General.step(1), SettingsSection::Connect);
    assert_eq!(
        SettingsSection::Connect.step(1),
        SettingsSection::Notifications
    );
    assert_eq!(
        SettingsSection::Credentials.step(1),
        SettingsSection::General
    );
    assert_eq!(
        SettingsSection::General.step(-1),
        SettingsSection::Credentials
    );
    for (position, section) in SettingsSection::ALL.iter().enumerate() {
        assert_eq!(section.position(), position);
    }
}

#[test]
fn values_come_from_the_real_config() {
    let mut config = Config::default();
    config.agent.approval_policy = "auto-always".to_string();
    config.agent.redact_group = Some(false);
    config.agent.thinking_loop_timeout_secs = 900;
    config.memory.vector_enabled = true;
    config.memory.backfill_interval_secs = 120;
    assert_eq!(
        value_of(&config, "approval_policy"),
        RowValue::Choice("auto-always".to_string())
    );
    assert_eq!(
        value_of(&config, "redact_group"),
        RowValue::OptBool(Some(false))
    );
    assert_eq!(
        value_of(&config, "thinking_loop_timeout_secs"),
        RowValue::Number(900)
    );
    assert_eq!(value_of(&config, "vector_enabled"), RowValue::Bool(true));
    assert_eq!(
        value_of(&config, "backfill_interval_secs"),
        RowValue::Number(120)
    );
}

#[test]
fn every_keyed_chat_provider_is_listed_without_keeping_its_secret() {
    let mut config = Config::default();
    config.providers.qwen = Some(ProviderConfig {
        api_key: Some("test-qwen-secret".to_string()),
        ..ProviderConfig::default()
    });
    config.providers.ollama = Some(ProviderConfig {
        api_key: Some("test-ollama-secret".to_string()),
        ..ProviderConfig::default()
    });
    config.providers.opencode = Some(ProviderConfig::default());
    let rows = credential_rows(&config);
    for label in [
        "Anthropic",
        "OpenAI",
        "OpenRouter",
        "MiniMax",
        "z.ai (GLM)",
        "Moonshot AI",
        "Xiaomi MiMo",
        "Google Gemini",
        "GitHub Copilot",
        "AWS Bedrock",
        "Google Vertex",
        "OpenCrabs (built-in)",
        "Qwen",
        "Ollama",
        "OpenCode API",
    ] {
        assert!(rows.iter().any(|row| row.label == label), "missing {label}");
    }
    let qwen = rows.iter().find(|row| row.label == "Qwen").expect("Qwen");
    assert!(qwen.configured);
    assert_eq!(qwen.section, "providers.qwen");
    assert!(!rows.iter().any(|row| row.label.contains("secret")));
}

#[test]
fn writes_map_to_the_right_file_operation() {
    let toggle = spec_of("lazy_tools");
    assert_eq!(
        write_op(toggle, &RowValue::Bool(false)),
        Some(WriteOp::SetScalar("false".to_string()))
    );
    let policy = spec_of("approval_policy");
    assert_eq!(
        write_op(policy, &RowValue::Choice("ask".to_string())),
        Some(WriteOp::SetString("ask".to_string())),
        "a choice always writes as a string, never a parsed scalar"
    );
    let group = spec_of("redact_group");
    assert_eq!(
        write_op(group, &RowValue::OptBool(None)),
        Some(WriteOp::Remove),
        "the default state is the key's absence, not a written value"
    );
    assert_eq!(
        write_op(group, &RowValue::OptBool(Some(true))),
        Some(WriteOp::SetScalar("true".to_string()))
    );
    let guard = spec_of("thinking_loop_timeout_secs");
    assert_eq!(
        write_op(guard, &RowValue::Number(600)),
        Some(WriteOp::SetScalar("600".to_string()))
    );
    assert_eq!(write_op(toggle, &RowValue::Number(1)), None);
}

#[test]
fn enter_advances_every_kind() {
    let toggle = spec_of("lazy_tools");
    assert_eq!(
        advance(toggle, &RowValue::Bool(false)),
        Some(RowValue::Bool(true))
    );
    let policy = spec_of("approval_policy");
    assert_eq!(
        advance(policy, &RowValue::Choice("ask".to_string())),
        Some(RowValue::Choice("auto-session".to_string()))
    );
    assert_eq!(
        advance(policy, &RowValue::Choice("auto-always".to_string())),
        Some(RowValue::Choice("ask".to_string())),
        "the last option wraps to the first"
    );
    assert_eq!(
        advance(policy, &RowValue::Choice("hand-edited".to_string())),
        Some(RowValue::Choice("ask".to_string())),
        "an unknown hand-edited value restarts the cycle"
    );
    let dm = spec_of("redact_dm");
    assert_eq!(
        advance(dm, &RowValue::OptBool(None)),
        Some(RowValue::OptBool(Some(true)))
    );
    assert_eq!(
        advance(dm, &RowValue::OptBool(Some(true))),
        Some(RowValue::OptBool(Some(false)))
    );
    assert_eq!(
        advance(dm, &RowValue::OptBool(Some(false))),
        Some(RowValue::OptBool(None))
    );
}

#[test]
fn number_steps_clamp_to_the_range() {
    let guard = spec_of("thinking_loop_timeout_secs");
    assert_eq!(step_number(guard, 600, 1), 660);
    assert_eq!(step_number(guard, 600, -1), 540);
    assert_eq!(
        step_number(guard, 0, -1),
        0,
        "zero is the floor, not a wrap"
    );
    assert_eq!(step_number(guard, 7200, 1), 7200);
    assert_eq!(
        step_number(guard, 99999, -1),
        7140,
        "out of range snaps first"
    );
    let sweep = spec_of("sweep_interval_secs");
    assert_eq!(
        step_number(sweep, 10, -1),
        10,
        "the engine minimum is respected"
    );
}

#[test]
fn labels_say_what_the_value_is() {
    assert_eq!(value_label(&RowValue::Bool(true)), "on");
    assert_eq!(value_label(&RowValue::OptBool(None)), "default");
    assert_eq!(value_label(&RowValue::OptBool(Some(false))), "off");
    assert_eq!(value_label(&RowValue::Number(900)), "900");
}

#[test]
fn the_instance_rail_row_is_named_for_what_it_opens() {
    // The switch turns remote access on and off. The row is named for
    // that, not for the layout part it shows (#3371).
    assert_eq!(spec_of("instance_rail").label, "Remote access");
}

#[test]
fn no_row_cites_an_issue_number() {
    // A row speaks to the owner. A tracker reference cannot be followed
    // from the settings table, and it goes stale (#3371).
    for spec in SPECS {
        assert!(
            !spec.label.contains('#') && !spec.blurb.contains('#'),
            "{}.{} cites an issue in its text",
            spec.section,
            spec.key
        );
    }
}

#[test]
fn typed_rows_write_their_own_shapes() {
    // A text row writes a TOML string, a port writes a scalar number, a
    // list writes a JSON array the reader parses back, and a masked row's
    // "not configured" is the removal intent (#3428).
    let text = spec_of("bind");
    assert_eq!(
        write_op(text, &RowValue::Text("127.0.0.1".to_string())),
        Some(WriteOp::SetString("127.0.0.1".to_string()))
    );
    let port = spec_of("port");
    assert_eq!(
        write_op(port, &RowValue::Number(18790)),
        Some(WriteOp::SetScalar("18790".to_string()))
    );
    let origins = spec_of("allowed_origins");
    assert_eq!(
        write_op(
            origins,
            &RowValue::List(vec!["http://localhost:5173".to_string()])
        ),
        Some(WriteOp::SetScalar(
            "[\"http://localhost:5173\"]".to_string()
        ))
    );
    let key = spec_of("api_key");
    assert_eq!(
        write_op(key, &RowValue::Masked(false)),
        Some(WriteOp::Remove)
    );
    // Replacing a key goes through the armed editor's direct write; a row
    // value can never carry key material, so Masked(true) writes nothing.
    assert_eq!(write_op(key, &RowValue::Masked(true)), None);
}

#[test]
fn typed_rows_never_advance() {
    // Enter on a typed row arms an editor instead of writing; if advance
    // returned a value here, a click would silently overwrite the buffer
    // flow (#3428).
    for key in ["bind", "port", "api_key", "allowed_origins"] {
        let spec = spec_of(key);
        let value = match key {
            "port" => RowValue::Number(18790),
            "api_key" => RowValue::Masked(false),
            "bind" => RowValue::Text("127.0.0.1".to_string()),
            _ => RowValue::List(vec![]),
        };
        assert_eq!(advance(spec, &value), None, "{key} must not advance");
    }
}

#[test]
fn typed_labels_say_what_the_value_is() {
    assert_eq!(value_label(&RowValue::Text(String::new())), "empty");
    assert_eq!(
        value_label(&RowValue::Text("127.0.0.1".to_string())),
        "127.0.0.1"
    );
    assert_eq!(value_label(&RowValue::List(vec![])), "none");
    assert_eq!(
        value_label(&RowValue::List(vec![
            "http://a".to_string(),
            "http://b".to_string()
        ])),
        "http://a, http://b"
    );
    assert_eq!(value_label(&RowValue::Masked(true)), "configured");
    assert_eq!(value_label(&RowValue::Masked(false)), "not configured");
}

#[test]
fn a_port_saves_only_whole_numbers_in_range() {
    assert_eq!(parse_port("18790"), Some(18790));
    assert_eq!(parse_port(" 18790 "), Some(18790));
    assert_eq!(parse_port("1"), Some(1));
    assert_eq!(parse_port("65535"), Some(65535));
    assert_eq!(parse_port("0"), None, "zero is not a port");
    assert_eq!(parse_port("65536"), None, "above the range");
    assert_eq!(parse_port("18790.5"), None, "not a whole number");
    assert_eq!(parse_port("abc"), None);
    assert_eq!(parse_port(""), None);
}

#[test]
fn a_masked_row_reports_configuration_without_the_secret() {
    // The row's value is a yes/no about the key, never the key (#3428).
    let mut config = Config::default();
    assert_eq!(value_of(&config, "api_key"), RowValue::Masked(false));
    config.a2a.api_key = Some("sk-test".to_string());
    assert_eq!(value_of(&config, "api_key"), RowValue::Masked(true));
    // An empty string is not a configured key: it would look set while no
    // reader accepts it.
    config.a2a.api_key = Some(String::new());
    assert_eq!(value_of(&config, "api_key"), RowValue::Masked(false));
}

#[test]
fn connect_rows_read_their_own_fields() {
    let config = Config::default();
    assert_eq!(
        value_of(&config, "bind"),
        RowValue::Text(config.a2a.bind.clone())
    );
    assert_eq!(
        value_of(&config, "allowed_origins"),
        RowValue::List(config.a2a.allowed_origins.clone())
    );
}

#[test]
fn paired_connect_rows_are_the_only_disabled_ones() {
    // The Connect pane is this machine's own wiring: a paired crab's copy
    // of it is a read-only mirror, and nothing else changes sides (#3428).
    for section in SettingsSection::ALL {
        let rows = section_rows(section, &rail_on_values(), 0);
        for index in rows {
            let spec = &SPECS[index];
            if section == SettingsSection::Connect {
                assert!(
                    !row_editable(spec, true),
                    "{} disables only when paired",
                    spec.key
                );
            } else {
                assert!(
                    row_editable(spec, true),
                    "{}.{} stays editable while paired",
                    spec.section,
                    spec.key
                );
            }
            assert!(
                row_editable(spec, false),
                "{}.{} is always editable locally",
                spec.section,
                spec.key
            );
        }
    }
}

#[test]
fn the_wire_never_carries_a_secret() {
    // value_from_json on a masked row reads only the boolean the host's
    // visible config answers with; the key material never crosses (#3428).
    let key = spec_of("api_key");
    assert_eq!(value_from_json(key, None), RowValue::Masked(false));
    assert_eq!(
        value_from_json(key, Some(&serde_json::json!(true))),
        RowValue::Masked(true)
    );
    assert_eq!(
        value_from_json(key, Some(&serde_json::json!("sk-test"))),
        RowValue::Masked(false),
        "a string answer is not a configuration claim"
    );
    let origins = spec_of("allowed_origins");
    assert_eq!(
        value_from_json(origins, Some(&serde_json::json!(["http://a", "http://b"]))),
        RowValue::List(vec!["http://a".to_string(), "http://b".to_string()])
    );
    assert_eq!(
        value_from_json(origins, Some(&serde_json::json!("http://a"))),
        RowValue::List(vec![]),
        "a non-array answer falls back to empty, not to a guessed list"
    );
    let bind = spec_of("bind");
    assert_eq!(
        value_from_json(bind, Some(&serde_json::json!("0.0.0.0"))),
        RowValue::Text("0.0.0.0".to_string())
    );
    assert_eq!(value_from_json(bind, None), RowValue::Text(String::new()));
}

// ---- home identity (#3428) -------------------------------------------------

#[test]
fn home_display_name_falls_back_to_this_crab() {
    let unset = Config::default();
    assert_eq!(home_display_name(&unset), "this crab");
    assert_eq!(
        home_display_name(&unset),
        "this crab",
        "None keeps the builtin"
    );

    let mut blank = Config::default();
    blank.gui.home_name = Some("   ".to_string());
    assert_eq!(
        home_display_name(&blank),
        "this crab",
        "whitespace-only is treated as unset"
    );

    let mut named = Config::default();
    named.gui.home_name = Some("lenovo".to_string());
    assert_eq!(home_display_name(&named), "lenovo");
}

#[test]
fn home_rows_read_the_gui_fields() {
    let config = Config::default();
    assert_eq!(
        value_of(&config, "home_name"),
        RowValue::Text(String::new())
    );
    assert_eq!(
        value_of(&config, "home_glyph"),
        RowValue::Text(String::new())
    );

    let mut config = Config::default();
    config.gui.home_name = Some("den".to_string());
    config.gui.home_glyph = Some("H!".to_string());
    assert_eq!(
        value_of(&config, "home_name"),
        RowValue::Text("den".to_string())
    );
    assert_eq!(
        value_of(&config, "home_glyph"),
        RowValue::Text("H!".to_string())
    );
}

#[test]
fn home_display_name_never_consults_the_paired_crab_store() {
    let src = include_str!("settings_view.rs");
    let body = src
        .split("pub fn home_display_name")
        .nth(1)
        .expect("home_display_name exists")
        .split("pub fn wire_write")
        .next()
        .expect("helper body ends at the next pub fn");
    assert!(
        !body.contains("KnownInstance") && !body.contains("instance_store"),
        "home identity is this machine's display state; the paired-crab store holds remote crabs only"
    );
}

#[test]
fn the_home_specs_sit_in_connect_and_are_local_only() {
    let name = spec_of("home_name");
    assert_eq!(name.group, SettingsSection::Connect);
    assert!(
        name.requires.is_none(),
        "home rows do not hinge on remote access"
    );
    assert!(!name.restart, "a name change repaints, it does not restart");
    let glyph = spec_of("home_glyph");
    assert_eq!(glyph.group, SettingsSection::Connect);
    assert!(!glyph.restart);
    // Local-only rows must never cross the wire: their (section, key) stays
    // out of the visible-config key list the host answers remote reads with.
    let loader = include_str!("../config/types/loader.rs");
    assert!(
        !loader.contains("\"home_name\"") && !loader.contains("\"home_glyph\""),
        "home identity never rides the remote-visible config"
    );
}

#[test]
fn the_paired_masked_row_reads_the_hosts_configured_claim() {
    // The masked row maps off the claim key the host answers with, never
    // off the key itself, which does not leave the host (#3428).
    let row = |section: serde_json::Value| {
        let settings = serde_json::json!({ "a2a": section });
        let values = values_from_json(settings.as_object().expect("an object"));
        let index = spec_index("api_key");
        values[index].clone()
    };
    assert_eq!(
        row(serde_json::json!({ Config::MASKED_STATE_KEY: true })),
        RowValue::Masked(true)
    );
    assert_eq!(
        row(serde_json::json!({ Config::MASKED_STATE_KEY: false })),
        RowValue::Masked(false)
    );
    assert_eq!(
        row(serde_json::json!({})),
        RowValue::Masked(false),
        "an older host that does not answer the claim paints not configured, never invented state"
    );
}

#[test]
fn the_paired_connect_rows_read_their_wire_values() {
    let settings = serde_json::json!({
        "gui": { "instance_rail": true },
        "a2a": {
            "enabled": true,
            "bind": "0.0.0.0",
            "port": 18790,
            "allowed_origins": ["http://a"]
        }
    });
    let values = values_from_json(settings.as_object().expect("an object"));
    let get = |key: &str| values[spec_index(key)].clone();
    assert_eq!(get("enabled"), RowValue::Bool(true));
    assert_eq!(get("bind"), RowValue::Text("0.0.0.0".to_string()));
    assert_eq!(get("port"), RowValue::Number(18790));
    assert_eq!(
        get("allowed_origins"),
        RowValue::List(vec!["http://a".to_string()])
    );
    // Identity rows the wire does not carry stay empty here: the modal
    // overlays the pairing record's name and mark for a paired crab.
    assert_eq!(get("home_name"), RowValue::Text(String::new()));
}

#[test]
fn the_bind_row_carries_the_startup_gate_refusal() {
    // Mirrors the server's check_gate_authenticated: a configured key makes
    // any bind safe, loopback is safe on its own, everything else is
    // refused, and a bind that fails to parse as an IP fails safe (#3428).
    let refused = "refused at startup: non-loopback bind needs an api key";
    let note = |bind: &str, key: RowValue| bind_guard_note(&RowValue::Text(bind.to_string()), &key);
    assert_eq!(note("127.0.0.1", RowValue::Masked(false)), None);
    assert_eq!(note("::1", RowValue::Masked(false)), None);
    assert_eq!(note("0.0.0.0", RowValue::Masked(false)), Some(refused));
    assert_eq!(note("192.168.1.10", RowValue::Masked(false)), Some(refused));
    assert_eq!(
        note("localhost", RowValue::Masked(false)),
        Some(refused),
        "a bind that does not parse as an IP fails safe, like the server"
    );
    assert_eq!(
        note("0.0.0.0", RowValue::Masked(true)),
        None,
        "a configured key makes any bind safe"
    );
    // The live-values lookup: the default bind is loopback, so no warning;
    // a non-loopback bind with no key warns; a configured key silences it.
    assert_eq!(bind_warning(&current_values(&Config::default())), None);
    let mut config = Config::default();
    config.a2a.bind = "0.0.0.0".to_string();
    assert_eq!(bind_warning(&current_values(&config)), Some(refused));
    let mut keyed = Config::default();
    keyed.a2a.bind = "0.0.0.0".to_string();
    keyed.a2a.api_key = Some("sk-test".to_string());
    assert_eq!(bind_warning(&current_values(&keyed)), None);
}
