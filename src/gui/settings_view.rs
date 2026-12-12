//! The settings modal's rows (#2878).
//!
//! One static table describes every setting the window exposes: the config
//! section and key it writes, the control it paints, and whether the change
//! only takes effect after a restart. The pure decisions (what a click does
//! to a value, what a value does to the file) live here so ordinary unit
//! tests can exercise them without a window. GPUI shells live in
//! `settings_modal`; their listeners stay with the dashboard in `main.rs`.
//!
//! Credentials never show a value: a provider row says only whether a key is
//! configured. Key material never reaches the source, status line, or a log.

use opencrabs::config::Config;

/// What a row's control does to its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingKind {
    /// A boolean: enter or click flips it.
    Toggle,
    /// One of a fixed list of strings: enter or click cycles forward.
    Choice(&'static [&'static str]),
    /// An `Option<bool>`: `default` (key absent) -> `on` -> `off` -> `default`.
    OptBool,
    /// Seconds or counts: left/right or the -/+ buttons step it, clamped.
    Number { min: u64, step: u64, max: u64 },
    /// One line of free text: enter arms a typed editor, enter again saves,
    /// esc cancels. The value is written as a TOML string.
    Text,
    /// A tcp port: the same typed editor as Text, but only a whole number in
    /// 1..=65535 saves; anything else keeps the editor armed with the reason
    /// on the status line.
    Port,
    /// A comma-separated list of strings: the buffer splits on commas, an
    /// empty buffer saves an empty list. Stored as a TOML string array.
    List,
    /// A secret the table never shows: the row paints only whether one is
    /// configured. Enter arms a masked editor (same shape as the credential
    /// rows), a configured row offers clear, and a clear maps to Remove.
    /// Key material never reaches a row value, the status line, or a log.
    MaskedKey,
}

/// The rail categories (#2890). Every row declares its own group, so a new
/// setting has to pick one at compile time instead of landing in whichever
/// bucket a catch-all arm happened to name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsSection {
    General,
    Connect,
    Notifications,
    Privacy,
    Advanced,
    Memory,
    Credentials,
}

impl SettingsSection {
    /// Rail order, top to bottom.
    pub const ALL: [SettingsSection; 7] = [
        SettingsSection::General,
        SettingsSection::Connect,
        SettingsSection::Notifications,
        SettingsSection::Privacy,
        SettingsSection::Advanced,
        SettingsSection::Memory,
        SettingsSection::Credentials,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsSection::General => "General",
            SettingsSection::Connect => "Connect any crab",
            SettingsSection::Notifications => "Notifications",
            SettingsSection::Privacy => "Privacy",
            SettingsSection::Advanced => "Advanced",
            SettingsSection::Memory => "Memory",
            SettingsSection::Credentials => "Credentials",
        }
    }

    /// The one-line hint under the rail label.
    pub fn hint(self) -> &'static str {
        match self {
            SettingsSection::General => "approval and behaviour",
            SettingsSection::Connect => "pair crabs, remote access and a2a",
            SettingsSection::Notifications => "sound and OS alerts",
            SettingsSection::Privacy => "what output may show",
            SettingsSection::Advanced => "tools, timeouts, logging",
            SettingsSection::Memory => "indexing and shared sessions",
            SettingsSection::Credentials => "provider api keys",
        }
    }

    pub fn position(self) -> usize {
        Self::ALL
            .iter()
            .position(|s| *s == self)
            .unwrap_or_default()
    }

    /// tab / shift+tab on the rail, wrapping at both ends.
    pub fn step(self, dir: i32) -> SettingsSection {
        let count = Self::ALL.len();
        let at = self.position();
        let next = if dir < 0 {
            (at + count - 1) % count
        } else {
            (at + 1) % count
        };
        Self::ALL[next]
    }
}

/// One row of the modal, bound to one config key.
pub struct SettingSpec {
    pub section: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
    /// Which rail category paints this row.
    pub group: SettingsSection,
    /// The `(section, key)` this row depends on, when the row only makes
    /// sense while that key is `on`. The a2a rows hang off the remote
    /// access toggle: with it off they do not paint and the keyboard
    /// cannot reach them, in both the local and the paired table.
    pub requires: Option<(&'static str, &'static str)>,
    /// True when the running process cannot pick the change up: the row
    /// carries a `restart` chip instead of pretending to apply live.
    pub restart: bool,
    pub blurb: &'static str,
}

/// A row's current value, read out of the loaded config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowValue {
    Bool(bool),
    Choice(String),
    OptBool(Option<bool>),
    Number(u64),
    /// A free-text row's current value.
    Text(String),
    /// A string-list row's current value.
    List(Vec<String>),
    /// Whether a masked row's secret is configured. The secret itself is
    /// never in the table.
    Masked(bool),
}

/// Every row, in index order. This array is the storage order: a row's index
/// here is the index into the live values, so the rail filters it and never
/// reorders it.
pub const SPECS: &[SettingSpec] = &[
    SettingSpec {
        section: "agent",
        key: "approval_policy",
        label: "Approval policy",
        kind: SettingKind::Choice(&["ask", "auto-session", "auto-always"]),
        restart: false,
        blurb: "how tool calls are approved",
        requires: None,
        group: SettingsSection::General,
    },
    SettingSpec {
        section: "agent",
        key: "notify_on_plan_completed",
        label: "Notify when a plan finishes",
        kind: SettingKind::Toggle,
        restart: false,
        blurb: "plays the completion chime and raises an OS banner; one per plan",
        requires: None,
        group: SettingsSection::Notifications,
    },
    SettingSpec {
        section: "agent",
        key: "notify_on_turn_failed",
        label: "Notify when a turn fails",
        kind: SettingKind::Toggle,
        restart: false,
        blurb: "raises an OS banner when a turn ends in an error",
        requires: None,
        group: SettingsSection::Notifications,
    },
    SettingSpec {
        section: "agent",
        key: "redact_sensitive_data",
        label: "Redact sensitive data",
        kind: SettingKind::Toggle,
        restart: false,
        blurb: "hide keys, tokens, passwords and IPs in output",
        requires: None,
        group: SettingsSection::Privacy,
    },
    SettingSpec {
        section: "agent",
        key: "redact_group",
        label: "Redact in group chats",
        kind: SettingKind::OptBool,
        restart: false,
        blurb: "default follows the global switch",
        requires: None,
        group: SettingsSection::Privacy,
    },
    SettingSpec {
        section: "agent",
        key: "redact_dm",
        label: "Redact in direct messages",
        kind: SettingKind::OptBool,
        restart: false,
        blurb: "default shows secrets in owner-private DMs",
        requires: None,
        group: SettingsSection::Privacy,
    },
    SettingSpec {
        section: "agent",
        key: "lazy_tools",
        label: "Lazy tool schemas",
        kind: SettingKind::Toggle,
        restart: true,
        blurb: "ship core tools only, discover the rest on demand",
        requires: None,
        group: SettingsSection::Advanced,
    },
    SettingSpec {
        section: "agent",
        key: "thinking_loop_timeout_secs",
        label: "Thinking loop guard (s)",
        kind: SettingKind::Number {
            min: 0,
            step: 60,
            max: 7200,
        },
        restart: false,
        blurb: "kill a stream that produces no output; 0 disables",
        requires: None,
        group: SettingsSection::Advanced,
    },
    SettingSpec {
        section: "agent",
        key: "time_marker_interval_secs",
        label: "Time marker interval (s)",
        kind: SettingKind::Number {
            min: 0,
            step: 60,
            max: 7200,
        },
        restart: false,
        blurb: "mid-turn time notices in long tool loops; 0 disables",
        requires: None,
        group: SettingsSection::Advanced,
    },
    SettingSpec {
        section: "agent",
        key: "debug_logs",
        label: "Debug file logging",
        kind: SettingKind::Toggle,
        restart: false,
        blurb: "hot-reloads; the --debug flag always wins",
        requires: None,
        group: SettingsSection::Advanced,
    },
    SettingSpec {
        section: "gui",
        key: "instance_rail",
        label: "Remote access",
        kind: SettingKind::Toggle,
        restart: false,
        blurb: "the left column of remote crabs; off until you ask for it, applies on save",
        requires: None,
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "a2a",
        key: "enabled",
        label: "A2A listener",
        kind: SettingKind::Toggle,
        restart: true,
        blurb: "the gateway other crabs call; binds when the process starts",
        requires: Some(("gui", "instance_rail")),
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "a2a",
        key: "bind",
        label: "A2A bind address",
        kind: SettingKind::Text,
        restart: true,
        blurb: "address the gateway listens on; 127.0.0.1 keeps it local",
        requires: Some(("gui", "instance_rail")),
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "a2a",
        key: "port",
        label: "A2A port",
        kind: SettingKind::Port,
        restart: true,
        blurb: "tcp port the gateway binds; default 18790",
        requires: Some(("gui", "instance_rail")),
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "a2a",
        key: "api_key",
        label: "A2A api key",
        kind: SettingKind::MaskedKey,
        restart: true,
        blurb: "bearer token other crabs send; a non-loopback bind refuses to start without one",
        requires: Some(("gui", "instance_rail")),
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "a2a",
        key: "allowed_origins",
        label: "Allowed origins",
        kind: SettingKind::List,
        restart: true,
        blurb: "browser origins the gateway accepts, comma separated; empty denies cross-origin",
        requires: Some(("gui", "instance_rail")),
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "gui",
        key: "home_name",
        label: "Home name",
        kind: SettingKind::Text,
        restart: false,
        blurb: "what this machine's own crab is called; empty keeps this crab",
        requires: None,
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "gui",
        key: "home_glyph",
        label: "Home glyph",
        kind: SettingKind::Text,
        restart: false,
        blurb: "one or two characters for the home square, like a paired badge; empty keeps the logo",
        requires: None,
        group: SettingsSection::Connect,
    },
    SettingSpec {
        section: "memory",
        key: "vector_enabled",
        label: "Vector embeddings",
        kind: SettingKind::Toggle,
        restart: true,
        blurb: "semantic memory search",
        requires: None,
        group: SettingsSection::Memory,
    },
    SettingSpec {
        section: "memory",
        key: "sweep_interval_secs",
        label: "External sweep interval (s)",
        kind: SettingKind::Number {
            min: 10,
            step: 30,
            max: 86400,
        },
        restart: false,
        blurb: "freshness sweeps of the external index paths",
        requires: None,
        group: SettingsSection::Memory,
    },
    SettingSpec {
        section: "memory",
        key: "backfill_interval_secs",
        label: "Embedding backfill sweep (s)",
        kind: SettingKind::Number {
            min: 0,
            step: 60,
            max: 86400,
        },
        restart: false,
        blurb: "re-reads config each tick; 0 disables",
        requires: None,
        group: SettingsSection::Memory,
    },
    SettingSpec {
        section: "memory",
        key: "external_allowed_in_shared",
        label: "External memory in shared sessions",
        kind: SettingKind::Toggle,
        restart: false,
        blurb: "default deny outside the owner session",
        requires: None,
        group: SettingsSection::Memory,
    },
    SettingSpec {
        section: "memory",
        key: "internal_allowed_in_shared",
        label: "Brain files in shared sessions",
        kind: SettingKind::Toggle,
        restart: false,
        blurb: "default deny outside the owner session",
        requires: None,
        group: SettingsSection::Memory,
    },
];

/// What a row's new value asks the config file to do. Pure, so the decision
/// is testable without touching any file; `main.rs` executes the op.
#[derive(Debug, PartialEq, Eq)]
pub enum WriteOp {
    /// `Config::write_key`: the value parses as bool/integer on write.
    SetScalar(String),
    /// `Config::write_key_string`: always a TOML string, even for "2026".
    SetString(String),
    /// `Config::remove_key`: the absent-key third state of an OptBool.
    Remove,
}

/// The write a value maps to, or None when the shape does not fit the row
/// (a bug in the caller, not a user state, so it must not write anything).
pub fn write_op(spec: &SettingSpec, value: &RowValue) -> Option<WriteOp> {
    match (spec.kind, value) {
        (SettingKind::Toggle, RowValue::Bool(b)) => Some(WriteOp::SetScalar(b.to_string())),
        (SettingKind::Choice(_), RowValue::Choice(s)) => Some(WriteOp::SetString(s.clone())),
        (SettingKind::OptBool, RowValue::OptBool(None)) => Some(WriteOp::Remove),
        (SettingKind::OptBool, RowValue::OptBool(Some(b))) => {
            Some(WriteOp::SetScalar(b.to_string()))
        }
        (SettingKind::Number { .. }, RowValue::Number(n)) => {
            Some(WriteOp::SetScalar(n.to_string()))
        }
        (SettingKind::Text, RowValue::Text(s)) => Some(WriteOp::SetString(s.clone())),
        (SettingKind::Port, RowValue::Number(n)) => Some(WriteOp::SetScalar(n.to_string())),
        (SettingKind::List, RowValue::List(v)) => {
            // The reader parses this JSON, so the array round-trips: an
            // empty list writes `[]` and clears the key's value.
            serde_json::to_string(v).ok().map(WriteOp::SetScalar)
        }
        // The masked row's clear action: "not configured" is the intent to
        // remove. `Masked(true)` maps to None because replacing a key goes
        // through the armed editor, whose typed buffer must not pass
        // through a row value; the modal commits it to the keys store.
        (SettingKind::MaskedKey, RowValue::Masked(false)) => Some(WriteOp::Remove),
        _ => None,
    }
}

/// Enter/click on a row: the value it lands on.
pub fn advance(spec: &SettingSpec, value: &RowValue) -> Option<RowValue> {
    match (spec.kind, value) {
        (SettingKind::Toggle, RowValue::Bool(b)) => Some(RowValue::Bool(!b)),
        (SettingKind::Choice(options), RowValue::Choice(current)) => {
            let at = options.iter().position(|o| o == &current.as_str());
            // A value the list does not know (hand-edited config) restarts
            // the cycle at the first option rather than vanishing.
            let next = at.map_or(0, |i| (i + 1) % options.len());
            options
                .get(next)
                .map(|s| RowValue::Choice((*s).to_string()))
        }
        (SettingKind::OptBool, RowValue::OptBool(current)) => {
            Some(RowValue::OptBool(match current {
                None => Some(true),
                Some(true) => Some(false),
                Some(false) => None,
            }))
        }
        (SettingKind::Number { .. }, RowValue::Number(n)) => {
            Some(RowValue::Number(step_number(spec, *n, 1)))
        }
        _ => None,
    }
}

/// Left/right on a number row: one step, clamped to the row's range. A
/// hand-edited value outside the range snaps to the nearest bound first.
pub fn step_number(spec: &SettingSpec, current: u64, dir: i32) -> u64 {
    let SettingKind::Number { min, step, max } = spec.kind else {
        return current;
    };
    let clamped = current.clamp(min, max);
    if dir < 0 {
        clamped.saturating_sub(step).max(min)
    } else {
        clamped.saturating_add(step).min(max)
    }
}

/// The port a typed buffer may save, or None when it must not: whole numbers
/// only, 1..=65535. The editor keeps the row armed on None so the value can
/// be corrected in place; the reason goes on the status line.
pub fn parse_port(buffer: &str) -> Option<u64> {
    let port = buffer.trim().parse::<u64>().ok()?;
    (1..=65535).contains(&port).then_some(port)
}

/// One row's value out of the wire's JSON, in the shape its kind expects
/// (#3310). A value that is missing or of the wrong type falls back to the
/// kind's empty state, which paints as "unknown" instead of inventing a
/// number or a choice the host never sent.
pub fn value_from_json(spec: &SettingSpec, raw: Option<&serde_json::Value>) -> RowValue {
    match spec.kind {
        SettingKind::Toggle => RowValue::Bool(raw.and_then(|v| v.as_bool()).unwrap_or(false)),
        SettingKind::Choice(_) => {
            RowValue::Choice(raw.and_then(|v| v.as_str()).unwrap_or_default().to_string())
        }
        SettingKind::OptBool => RowValue::OptBool(raw.and_then(|v| v.as_bool())),
        SettingKind::Number { .. } => RowValue::Number(raw.and_then(|v| v.as_u64()).unwrap_or(0)),
        SettingKind::Text => {
            RowValue::Text(raw.and_then(|v| v.as_str()).unwrap_or_default().to_string())
        }
        SettingKind::Port => RowValue::Number(raw.and_then(|v| v.as_u64()).unwrap_or(0)),
        SettingKind::List => RowValue::List(
            raw.and_then(|v| v.as_array())
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
        ),
        // The wire never carries a secret: `config/get` answers the key with
        // a bare boolean saying whether one is configured, and the paired
        // table paints that. A host whose visible config omits the key
        // paints "not configured" rather than inventing state (#3428).
        SettingKind::MaskedKey => {
            RowValue::Masked(raw.is_some_and(|v| v.as_bool().unwrap_or(false)))
        }
    }
}

/// Every row's value out of the flat `{section: {key: value}}` object a crab
/// answers `config/get` with (#3310), in `SPECS` order. This is the remote
/// twin of [`current_values`]: the modal paints both through the same rows,
/// so a crab's settings table looks the same whether the crab is this machine
/// or another one.
pub fn values_from_json(settings: &serde_json::Map<String, serde_json::Value>) -> Vec<RowValue> {
    SPECS
        .iter()
        .map(|spec| {
            // The masked row reads the host's boolean configured claim
            // ([`Config::MASKED_STATE_KEY`]) instead of its own key, which
            // never leaves the host (#3428). A host that does not answer
            // the claim paints "not configured" rather than inventing
            // state.
            let raw = if spec.kind == SettingKind::MaskedKey {
                settings
                    .get(spec.section)
                    .and_then(|section| section.get(Config::MASKED_STATE_KEY))
            } else {
                settings
                    .get(spec.section)
                    .and_then(|section| section.get(spec.key))
            };
            value_from_json(spec, raw)
        })
        .collect()
}

/// What the startup gate does with a bind, as the editor should say it
/// (#3428). The server's `check_gate_authenticated` refuses to start an
/// a2a gateway bound off loopback with no api key, so the table must not
/// leave that row looking silently safe. The pair mirrors the server's
/// exact rule: a configured key makes any bind safe, loopback is safe on
/// its own, and anything else, including a bind that fails to parse as an
/// IP, is refused (the server fails safe the same way).
pub fn bind_guard_note(bind: &RowValue, key: &RowValue) -> Option<&'static str> {
    if *key == RowValue::Masked(true) {
        return None;
    }
    let loopback = match bind {
        RowValue::Text(text) => text
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        _ => false,
    };
    if loopback {
        return None;
    }
    Some("refused at startup: non-loopback bind needs an api key")
}

/// The bind row's warning out of the live values, if the guard trips.
/// The modal calls this only when painting the bind row; the lookup stays
/// here so the pair rule above is the one place that knows it.
pub fn bind_warning(values: &[RowValue]) -> Option<&'static str> {
    let bind = values.get(spec_position("bind")?)?;
    let key = values.get(spec_position("api_key")?)?;
    bind_guard_note(bind, key)
}

fn spec_position(key: &str) -> Option<usize> {
    SPECS.iter().position(|spec| spec.key == key)
}

/// The name the home header paints for this machine's own crab: the saved
/// `[gui] home_name` when one is set, else the built-in "this crab" (#3428).
/// One path for every surface that names the home card (the rail header,
/// this table's rows, the menus), so they cannot disagree. Home identity is
/// this machine's own display state: `KnownInstance` holds paired crabs
/// only, so it is never consulted here.
pub fn home_display_name(config: &Config) -> String {
    config
        .gui
        .home_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "this crab".to_string())
}

/// The wire shape of one row's write, for the remote arm (#3310): the value
/// string plus whether it must stay a TOML string, or a removal. `None` when
/// the value does not fit the row's kind, exactly like [`write_op`].
pub fn wire_write(spec: &SettingSpec, value: &RowValue) -> Option<WireWrite> {
    match write_op(spec, value)? {
        WriteOp::SetScalar(v) => Some(WireWrite::Set {
            value: v,
            string_mode: false,
        }),
        WriteOp::SetString(v) => Some(WireWrite::Set {
            value: v,
            string_mode: true,
        }),
        WriteOp::Remove => Some(WireWrite::Remove),
    }
}

/// One row's write, in the shape `config/set` and `config/remove` take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireWrite {
    Set { value: String, string_mode: bool },
    Remove,
}

/// Read every row's current value out of the loaded config, in SPECS order.
pub fn current_values(config: &Config) -> Vec<RowValue> {
    let a = &config.agent;
    let g = &config.gui;
    let a2 = &config.a2a;
    let m = &config.memory;
    SPECS
        .iter()
        .map(|spec| match (spec.section, spec.key) {
            ("agent", "approval_policy") => RowValue::Choice(a.approval_policy.clone()),
            ("agent", "notify_on_plan_completed") => RowValue::Bool(a.notify_on_plan_completed),
            ("agent", "notify_on_turn_failed") => RowValue::Bool(a.notify_on_turn_failed),
            ("agent", "redact_sensitive_data") => RowValue::Bool(a.redact_sensitive_data),
            ("agent", "redact_group") => RowValue::OptBool(a.redact_group),
            ("agent", "redact_dm") => RowValue::OptBool(a.redact_dm),
            ("agent", "lazy_tools") => RowValue::Bool(a.lazy_tools),
            ("agent", "thinking_loop_timeout_secs") => {
                RowValue::Number(a.thinking_loop_timeout_secs)
            }
            ("agent", "time_marker_interval_secs") => RowValue::Number(a.time_marker_interval_secs),
            ("agent", "debug_logs") => RowValue::Bool(a.debug_logs),
            ("gui", "instance_rail") => RowValue::Bool(g.instance_rail),
            ("a2a", "enabled") => RowValue::Bool(a2.enabled),
            ("a2a", "bind") => RowValue::Text(a2.bind.clone()),
            ("a2a", "port") => RowValue::Number(a2.port as u64),
            ("a2a", "api_key") => {
                RowValue::Masked(a2.api_key.as_ref().is_some_and(|key| !key.is_empty()))
            }
            ("a2a", "allowed_origins") => RowValue::List(a2.allowed_origins.clone()),
            ("gui", "home_name") => RowValue::Text(g.home_name.clone().unwrap_or_default()),
            ("gui", "home_glyph") => RowValue::Text(g.home_glyph.clone().unwrap_or_default()),
            ("memory", "vector_enabled") => RowValue::Bool(m.vector_enabled),
            ("memory", "sweep_interval_secs") => RowValue::Number(m.sweep_interval_secs),
            ("memory", "backfill_interval_secs") => RowValue::Number(m.backfill_interval_secs),
            ("memory", "external_allowed_in_shared") => {
                RowValue::Bool(m.external_allowed_in_shared)
            }
            ("memory", "internal_allowed_in_shared") => {
                RowValue::Bool(m.internal_allowed_in_shared)
            }
            // A spec without a reader is a table bug; the Bool is a paintable
            // placeholder, and the dedicated descriptor test is what fails.
            _ => RowValue::Bool(false),
        })
        .collect()
}

/// One keyed provider in the credentials section: where its key writes and
/// whether one is configured. The key itself is never read into a row.
pub struct CredSpec {
    pub section: String,
    pub label: String,
    pub configured: bool,
}

/// The chat providers that take an API key, in display order. CLI subprocess
/// providers carry no key and are not listed.
pub fn credential_rows(config: &Config) -> Vec<CredSpec> {
    let p = &config.providers;
    let named: &[(&str, &str, Option<&opencrabs::config::ProviderConfig>)] = &[
        ("providers.anthropic", "Anthropic", p.anthropic.as_ref()),
        ("providers.openai", "OpenAI", p.openai.as_ref()),
        ("providers.openrouter", "OpenRouter", p.openrouter.as_ref()),
        ("providers.minimax", "MiniMax", p.minimax.as_ref()),
        ("providers.zai", "z.ai (GLM)", p.zai.as_ref()),
        ("providers.moonshot", "Moonshot AI", p.moonshot.as_ref()),
        ("providers.xiaomi", "Xiaomi MiMo", p.xiaomi.as_ref()),
        ("providers.gemini", "Google Gemini", p.gemini.as_ref()),
        ("providers.github", "GitHub Copilot", p.github.as_ref()),
        ("providers.bedrock", "AWS Bedrock", p.bedrock.as_ref()),
        ("providers.vertex", "Google Vertex", p.vertex.as_ref()),
        (
            "providers.opencrabs",
            "OpenCrabs (built-in)",
            p.opencrabs.as_ref(),
        ),
        ("providers.qwen", "Qwen", p.qwen.as_ref()),
        ("providers.ollama", "Ollama", p.ollama.as_ref()),
        ("providers.opencode", "OpenCode API", p.opencode.as_ref()),
    ];
    let mut rows: Vec<CredSpec> = named
        .iter()
        .map(|(section, label, cfg)| CredSpec {
            section: (*section).to_string(),
            label: (*label).to_string(),
            configured: cfg
                .and_then(|c| c.api_key.as_ref())
                .is_some_and(|k| !k.is_empty()),
        })
        .collect();
    if let Some(customs) = &p.custom {
        for (name, cfg) in customs {
            rows.push(CredSpec {
                section: format!("providers.custom.{name}"),
                label: format!("Custom: {name}"),
                configured: cfg.api_key.as_ref().is_some_and(|k| !k.is_empty()),
            });
        }
    }
    rows
}

/// The value a control paints, in one place so the row and its tests agree.
pub fn value_label(value: &RowValue) -> String {
    match value {
        RowValue::Bool(b) => if *b { "on" } else { "off" }.to_string(),
        RowValue::Choice(s) => s.clone(),
        RowValue::OptBool(None) => "default".to_string(),
        RowValue::OptBool(Some(b)) => if *b { "on" } else { "off" }.to_string(),
        RowValue::Number(n) => n.to_string(),
        RowValue::Text(s) => if s.is_empty() { "empty" } else { s.as_str() }.to_string(),
        RowValue::List(items) => {
            if items.is_empty() {
                "none".to_string()
            } else {
                items.join(", ")
            }
        }
        RowValue::Masked(configured) => {
            if *configured {
                "configured".to_string()
            } else {
                "not configured".to_string()
            }
        }
    }
}

/// Whether a row shows now. A row that `requires` another key paints only
/// while that key's current value is `on`, and the same filter drives
/// keyboard navigation, so the cursor can never land on a row the pane
/// does not draw. A requirement the values do not answer hides the row,
/// rather than painting one whose premise is unknown.
pub fn row_visible(spec: &SettingSpec, values: &[RowValue]) -> bool {
    let Some((section, key)) = spec.requires else {
        return true;
    };
    let Some(at) = SPECS
        .iter()
        .position(|s| s.section == section && s.key == key)
    else {
        return false;
    };
    matches!(values.get(at), Some(RowValue::Bool(true)))
}

/// Whether a row accepts input at all (#3428). The Connect section is this
/// machine's own wiring: a paired crab's copy of it is a read-only mirror of
/// the peer's state, so its rows paint disabled and every activation path
/// refuses, no matter what the peer's scopes would allow. Other sections
/// keep their own behavior on both sides.
pub fn row_editable(spec: &SettingSpec, paired: bool) -> bool {
    !(paired && spec.group == SettingsSection::Connect)
}

/// The global row indices a rail section paints, in paint order: its
/// settings first, then the credential rows when the section is Credentials.
/// Dependent rows join or leave with the value they require.
pub fn section_rows(group: SettingsSection, values: &[RowValue], cred_count: usize) -> Vec<usize> {
    let settings = values.len().min(SPECS.len());
    let mut rows: Vec<usize> = SPECS
        .iter()
        .take(settings)
        .enumerate()
        .filter(|(_, spec)| spec.group == group && row_visible(spec, values))
        .map(|(index, _)| index)
        .collect();
    if group == SettingsSection::Credentials {
        rows.extend(settings..settings + cred_count);
    }
    rows
}

/// A row's child index inside its section pane, for scrolling to the cursor.
pub fn pane_index(
    group: SettingsSection,
    row: usize,
    values: &[RowValue],
    cred_count: usize,
) -> usize {
    section_rows(group, values, cred_count)
        .iter()
        .position(|candidate| *candidate == row)
        .unwrap_or_default()
}
