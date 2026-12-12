//! Behaviour tests for the desktop settings model (#2878).

use opencrabs::config::{Config, ProviderConfig};

use crate::settings_view::{
    RowValue, SPECS, SettingKind, SettingSpec, SettingsSection, WriteOp, advance, credential_rows,
    current_values, pane_index, section_rows, step_number, value_label, write_op,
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

    // With remote access off the pane holds only the switch itself, and
    // the dependent rows are invisible to paint and navigation alike.
    let hidden = section_rows(SettingsSection::Connect, &off, 0);
    assert_eq!(hidden, vec![spec_index("instance_rail")]);

    // With it on, the switch is the pane's first row and the a2a rows
    // follow in table order.
    let shown = section_rows(SettingsSection::Connect, &on, 0);
    assert_eq!(
        shown,
        vec![
            spec_index("instance_rail"),
            spec_index("enabled"),
            spec_index("port"),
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
