//! Custom provider add: one section per provider, and a notice when the
//! name already exists (#3569).
//!
//! Every writer used to navigate `providers.custom.<name>` on its own: some
//! split the raw name, some the folded one. A case-variant re-add, or a
//! write under the loader's name into a file that spells the key another
//! way, therefore landed in a second physical section, and the loader
//! collapses both keys onto one entry last-wins, so the models-only ghost
//! could mask the real provider's `base_url`, `enabled` flag and
//! `default_model` (#3569, and #3353's in-place save through it).
//!
//! Every write test uses a temporary home. No test may touch the live config.

use std::path::PathBuf;

use crate::config::Config;
use crate::config::profile::with_home_override;

fn test_home(config: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::write(home.join("config.toml"), config).expect("write config");
    std::fs::write(home.join("keys.toml"), "").expect("write empty keys");
    (dir, home)
}

#[test]
fn write_array_folds_a_case_variant_into_the_existing_section() {
    let original = concat!(
        "[providers.custom.antling]\n",
        "enabled = true\n",
        "base_url = \"https://api.ant-ling.com/v1\"\n",
    );
    let (_temp, home) = test_home(original);
    with_home_override(home.clone(), || {
        Config::write_array("providers.custom.AntLing", "models", &["combo".to_string()])
            .expect("the array write lands");
        let content = std::fs::read_to_string(home.join("config.toml")).expect("config readable");
        assert!(
            !content.contains("[providers.custom.AntLing]"),
            "no ghost section may be created: {content}"
        );
        let doc: toml_edit::DocumentMut = content.parse().expect("valid TOML");
        let models = doc["providers"]["custom"]["antling"]["models"]
            .as_array()
            .expect("models land on the one normalized section");
        assert_eq!(models.len(), 1);
        assert_eq!(models.get(0).and_then(|v| v.as_str()), Some("combo"));
        // The ghost used to mask base_url on load; the real entry survives.
        let loaded = Config::load().expect("the edited config still loads");
        let p = loaded
            .providers
            .custom_by_name("antling")
            .expect("provider present");
        assert_eq!(p.base_url.as_deref(), Some("https://api.ant-ling.com/v1"));
        assert_eq!(p.models, vec!["combo".to_string()]);
    });
}

#[test]
fn the_add_dialog_checks_the_existing_name_and_says_so() {
    // Source pin: the GUI has no headless harness, same shape as #3294.
    const MODELS: &str = include_str!("../gui/dashboard_models.rs");
    let (_, body) = MODELS
        .split_once("fn save_add_custom(")
        .expect("save_add_custom exists");
    let (body, _) = body
        .split_once("/// Put a built wizard on screen")
        .expect("the fn body ends at the next doc comment");
    assert!(
        body.contains("custom_by_name(&name)"),
        "the dialog must look the name up the same way the read side folds it"
    );
    assert!(
        body.contains("already exists, updated it"),
        "an existing name must produce a notice, not a silent duplicate"
    );
    assert!(
        body.contains("reload_agent(cx, Some(&notice))"),
        "the notice must route through the save notice surface"
    );
}

#[test]
fn a_custom_save_persists_the_typed_model_as_a_selectable_row() {
    use crate::tui::onboarding::{OnboardingStep, OnboardingWizard};
    use crate::ui_core::model_selector::CUSTOM_PROVIDER_IDX;
    let (_temp, home) = test_home("");
    with_home_override(home.clone(), || {
        let mut wizard = OnboardingWizard::new();
        wizard.ps.selected_provider = CUSTOM_PROVIDER_IDX;
        wizard.ps.custom_name = "AntLing".to_string();
        wizard.ps.base_url = "https://api.ant-ling.com/v1".to_string();
        wizard.ps.custom_model = "Ling-3.3-flash-1225".to_string();
        wizard
            .apply_step_config(OnboardingStep::ProviderAuth)
            .expect("custom save lands");
        let content = std::fs::read_to_string(home.join("config.toml")).expect("readable");
        assert!(
            !content.contains("[providers.custom.AntLing]"),
            "one normalized section only: {content}"
        );
        let loaded = Config::load().expect("loads");
        let p = loaded
            .providers
            .custom_by_name("antling")
            .expect("provider present");
        assert_eq!(p.default_model.as_deref(), Some("Ling-3.3-flash-1225"));
        assert!(
            p.models.iter().any(|m| m == "Ling-3.3-flash-1225"),
            "the typed model is a selectable row: {:?}",
            p.models
        );
    });
}

#[test]
fn the_picker_offers_default_model_when_a_custom_section_has_no_models() {
    use crate::ui_core::model_selector::{CUSTOM_INSTANCES_START, ProviderSelectorState};
    let original = concat!(
        "[providers.custom.antling]\n",
        "enabled = true\n",
        "base_url = \"https://api.ant-ling.com/v1\"\n",
        "default_model = \"Ling-3.3-flash-1225\"\n",
    );
    let (_temp, home) = test_home(original);
    with_home_override(home.clone(), || {
        let mut selector = ProviderSelectorState {
            selected_provider: CUSTOM_INSTANCES_START,
            custom_names: vec!["antling".to_string()],
            ..Default::default()
        };
        selector.reload_config_models();
        assert_eq!(
            selector.config_models,
            vec!["Ling-3.3-flash-1225".to_string()]
        );
        assert!(selector.all_model_names().contains(&"Ling-3.3-flash-1225"));
    });
}

/// #3353 names the section exactly as the file spells it, which is not
/// always the folded spelling the loader names the instance by. The write
/// must land in that table: a second table under the folded name sorts
/// after it, the loader keeps the last key, and the models-only ghost took
/// `default_model` and `base_url` down with it.
#[test]
fn a_write_reaches_the_section_the_file_spells_another_way() {
    let original = concat!(
        "[providers.custom.LM_Studio]\n",
        "enabled = true\n",
        "base_url = \"http://localhost:1234/v1\"\n",
        "default_model = \"keep-me\"\n",
        "models = [\"old-one\"]\n",
    );
    let (_temp, home) = test_home(original);
    with_home_override(home.clone(), || {
        Config::write_array(
            "providers.custom.lm-studio",
            "models",
            &["old-one".to_string(), "fresh-one".to_string()],
        )
        .expect("the array write lands");
        let content = std::fs::read_to_string(home.join("config.toml")).expect("config readable");
        assert!(
            !content.contains("[providers.custom.lm-studio]"),
            "no table under the folded name beside the real one: {content}"
        );
        let loaded = Config::load().expect("the edited config still loads");
        let p = loaded
            .providers
            .custom_by_name("lm-studio")
            .expect("provider present");
        assert_eq!(p.default_model.as_deref(), Some("keep-me"));
        assert_eq!(p.base_url.as_deref(), Some("http://localhost:1234/v1"));
        assert!(p.enabled, "the real entry is the one that loads");
        assert_eq!(
            p.models,
            vec!["old-one".to_string(), "fresh-one".to_string()]
        );
    });
}

/// The string writers go through the same door: a `default_model` saved
/// under the loader's name lands in the table the file spells, and so does
/// an api key in keys.toml through both of its writers. The ghost-key
/// cleanup compares keys.toml spellings with config.toml exactly, so a key
/// under any other spelling is wiped on the next save.
#[test]
fn the_string_writers_reach_that_section_too() {
    let original = concat!(
        "[providers.custom.LM_Studio]\n",
        "base_url = \"http://localhost:1234/v1\"\n",
        "default_model = \"old\"\n",
    );
    let (_temp, home) = test_home(original);
    with_home_override(home.clone(), || {
        Config::write_key_string("providers.custom.lm-studio", "default_model", "fresh")
            .expect("the string write lands");
        let content = std::fs::read_to_string(home.join("config.toml")).expect("config readable");
        assert!(
            !content.contains("[providers.custom.lm-studio]"),
            "one section only: {content}"
        );
        assert!(content.contains("default_model = \"fresh\""), "{content}");

        Config::write_keys_key("providers.custom.lm-studio", "api_key", "sk-test")
            .expect("the keys write lands");
        crate::config::write_secret_key("providers.custom.lm-studio", "api_key", "sk-typed")
            .expect("the secret write lands");
        let keys = std::fs::read_to_string(home.join("keys.toml")).expect("keys readable");
        assert!(
            !keys.contains("[providers.custom.lm-studio]"),
            "no key table under the folded name: {keys}"
        );
        assert!(
            keys.contains("[providers.custom.LM_Studio]"),
            "the key sits under the spelling config.toml uses: {keys}"
        );
        assert!(
            keys.contains("sk-typed"),
            "the second writer lands in the same table: {keys}"
        );

        // The cleanup drops every keys.toml section config.toml does not
        // spell the same way; this one stays.
        Config::cleanup_keys_custom_providers();
        let keys = std::fs::read_to_string(home.join("keys.toml")).expect("keys readable");
        assert!(
            keys.contains("sk-typed"),
            "the key survives the ghost cleanup: {keys}"
        );

        let loaded = Config::load().expect("the edited config still loads");
        let p = loaded
            .providers
            .custom_by_name("lm-studio")
            .expect("provider present");
        assert_eq!(p.default_model.as_deref(), Some("fresh"));
        assert_eq!(p.api_key.as_deref(), Some("sk-typed"));
    });
}
