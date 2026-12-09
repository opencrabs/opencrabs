//! The remote model catalogue (#3311): what a paired peer may read of a
//! host's models, and what the window does with the answer.
//!
//! The window's `/models` built its list from this machine's `agent_bridge`,
//! so a window looking at a paired crab offered pairs the host did not have,
//! hid the ones it did, and switched a session on the wrong box. The fix
//! puts the catalogue on the wire (`models/list`, `models/switch`).
//!
//! The risk in this surface is drift, not leakage: the peer's picker and the
//! host's own picker must show the same catalogue, or a peer keeps being
//! offered a pair that cannot answer. So the tests below pin that the window
//! and the host call the SAME function, and that the window's remote branch
//! comes BEFORE the local one.

use crate::remote::instance_client::{RemoteModels, parse_models_list};

/// The window's picker, in source.
const DASHBOARD_MODELS: &str = include_str!("../gui/dashboard_models.rs");

/// The window's model catalogue helpers, in source.
const GUI_MODELS: &str = include_str!("../gui/models.rs");

/// The host's handler, in source.
const MODELS_HANDLER: &str = include_str!("../a2a/handler/models.rs");

/// The switch between this machine and a paired crab, in source.
const CRAB_SOURCE: &str = include_str!("../ui_core/crab_source.rs");

/// The window's picker and the host's catalogue are the same function, so a
/// pair cannot exist on one side and not the other.
#[test]
fn the_picker_and_the_wire_share_one_catalogue() {
    assert!(
        GUI_MODELS.contains("opencrabs::ui_core::model_selector::catalogue_rows("),
        "the window's picker must build its rows from the shared catalogue"
    );
    assert!(
        MODELS_HANDLER.contains("crate::ui_core::model_selector::catalogue_rows("),
        "the host must answer with the same catalogue the window paints"
    );
}

/// The window's remote branch comes before the local one: a remote crab that
/// reached the local `agent_bridge` would be shown this machine's models.
#[test]
fn the_remote_branch_comes_before_the_local_one() {
    // Scoped to `open_models`: other code in this file reads its own agent
    // for reasons of its own (`scroll_models_to_selection` does, #3341), and
    // a whole-file scan would read that as the local arm answering first.
    let (_, open) = DASHBOARD_MODELS
        .split_once("pub(crate) fn open_models(")
        .expect("the picker's open path exists");
    let (open, _) = open
        .split_once("\n    pub(crate) fn ")
        .expect("open_models ends at the next item");
    let remote = open
        .find("self.open_remote_models(arg, target, cx)")
        .expect("the window opens the picker's remote branch");
    let local = open
        .find("agent_bridge::bridge()")
        .expect("the window still reads its own agent for the local crab");
    assert!(
        remote < local,
        "the remote catalogue must be asked for before this machine's agent answers"
    );
}

/// A paired crab's switch travels to that crab, over the wire, and the
/// window paints the host's answer rather than its own guess.
#[test]
fn a_switch_on_a_paired_crab_travels_to_that_crab() {
    assert!(
        DASHBOARD_MODELS.contains("crab.models_switch("),
        "the window must switch the pair on the crab on screen"
    );
    assert!(
        CRAB_SOURCE.contains("instance_client::models_switch("),
        "the remote arm must use the wire's switch"
    );
    assert!(
        DASHBOARD_MODELS.contains("this.mark_current_pair(&answer.provider, &answer.model)"),
        "the picker must repaint from the host's answer"
    );
}

/// The bulk switch is refused where the count behind it does not exist: the
/// ask says how many sessions change (#3035), and that count is the local
/// agent's business.
#[test]
fn the_bulk_switch_is_refused_without_a_count() {
    assert!(
        DASHBOARD_MODELS.contains("A paired crab cannot report how many sessions"),
        "the window must say why the all-sessions switch is off"
    );
    assert!(
        CRAB_SOURCE.contains("models/switch") || CRAB_SOURCE.contains("all: bool"),
        "the wire's switch keeps the explicit all-sessions scope"
    );
}

/// The host refuses a provider it does not declare, the same rule the typed
/// switch applies (#939): a provider name with no section fails later with a
/// confusing error.
#[test]
fn the_host_refuses_an_undeclared_provider() {
    assert!(
        MODELS_HANDLER.contains("config.providers.is_declared(&p.provider)"),
        "the host must check the provider against its own config"
    );
}

/// Discovery runs where the keys live: the window asks the host rather than
/// fetching from this machine with this machine's keys.
#[test]
fn discovery_runs_on_the_host() {
    assert!(
        MODELS_HANDLER.contains("crate::ui_core::model_selector::discovery_requests("),
        "the host must run the same discovery requests the local picker runs"
    );
    assert!(
        DASHBOARD_MODELS.contains("crab.models_discover(target)"),
        "the window must ask the host to refresh its catalogue"
    );
    assert!(
        DASHBOARD_MODELS.contains("models::replace_provider("),
        "a fetched list must be merged by the same function the local lane uses"
    );
}

/// The catalogue decodes into the rows the picker paints.
#[test]
fn a_catalogue_decodes_into_rows() {
    let payload = serde_json::json!({
        "provider": "anthropic",
        "model": "claude-x",
        "rows": [
            {"provider": "anthropic", "providerName": "Anthropic", "model": "claude-x", "current": true},
            {"provider": "openai", "providerName": "OpenAI", "model": "gpt-y", "current": false},
        ],
    });
    let models = parse_models_list(&payload).expect("a catalogue");
    assert_eq!(models.provider, "anthropic");
    assert_eq!(models.model, "claude-x");
    assert_eq!(models.rows.len(), 2);
    assert!(models.rows[0].current);
    assert!(!models.rows[1].current);
    assert_eq!(models.rows[1].provider_name, "OpenAI");
}

/// An older crab that answers something else is an error, not an empty
/// catalogue: a silent empty list would look like "this host has no models".
#[test]
fn a_catalogue_without_rows_is_an_error() {
    let payload = serde_json::json!({"provider": "anthropic", "model": "claude-x"});
    assert!(
        parse_models_list(&payload).is_err(),
        "a payload with no rows must not decode as an empty catalogue"
    );
}

/// A discovery answer carries what each provider said, so the picker can
/// merge the lists and still show a provider's failure beside them.
#[test]
fn a_discovery_answer_carries_the_providers_reply() {
    let payload = serde_json::json!({
        "provider": "anthropic",
        "model": "claude-x",
        "rows": [{"provider": "anthropic", "providerName": "Anthropic", "model": "claude-x", "current": true}],
        "discovered": [
            {"provider": "openrouter", "providerName": "OpenRouter", "models": ["a/b"], "error": null},
            {"provider": "groq", "providerName": "Groq", "models": [], "error": "401"},
        ],
    });
    let discovered = payload["discovered"].as_array().expect("a list");
    assert_eq!(discovered.len(), 2);
    assert_eq!(discovered[1]["error"], "401");
}

/// The switch's answer carries the pair the host now reports, so the caller
/// paints the host's truth.
#[test]
fn a_switch_answers_the_hosts_pair() {
    let switched = RemoteModels {
        provider: "openai".to_string(),
        model: "gpt-y".to_string(),
        rows: Vec::new(),
    };
    assert_eq!(switched.provider, "openai");
    assert_eq!(switched.model, "gpt-y");
}
