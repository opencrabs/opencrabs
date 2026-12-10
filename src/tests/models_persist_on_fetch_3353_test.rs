//! #3353: a model the picker fetched is saved into the provider's own list,
//! so the turn guard keeps the pick instead of replacing it.

use crate::config::Config;
use crate::config::profile::with_home_override;
use crate::ui_core::model_selector::{
    CUSTOM_INSTANCES_START, CUSTOM_PROVIDER_IDX, FetchOutcome, index_of_provider,
    persist_discovered_models,
};

const DASHBOARD_MODELS: &str = include_str!("../gui/dashboard_models.rs");

/// Run `f` with `opencrabs_home()` pointed at a throwaway directory, so no
/// test here can read or write the developer's real `~/.opencrabs`.
fn in_temp_home<T>(f: impl FnOnce() -> T) -> T {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&home).expect("create .opencrabs");
    with_home_override(home, f)
}

fn config_file() -> std::path::PathBuf {
    crate::config::opencrabs_home().join("config.toml")
}

fn read() -> String {
    std::fs::read_to_string(config_file()).expect("read the config back")
}

/// Write the fixture and hand its text back, so a test can prove a no-op left
/// the file exactly as it was written.
fn install(text: &str) -> String {
    std::fs::write(config_file(), text).expect("write the fixture config");
    text.to_string()
}

/// Every backup the config writers leave beside `config.toml`.
fn backups() -> usize {
    std::fs::read_dir(crate::config::opencrabs_home())
        .expect("list the home")
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak"))
        .count()
}

fn outcome(index: usize, id: &str, models: &[&str], error: Option<&str>) -> FetchOutcome {
    FetchOutcome {
        provider_index: index,
        provider_id: id.to_string(),
        provider_name: id.to_string(),
        models: models.iter().map(|model| model.to_string()).collect(),
        error: error.map(str::to_string),
    }
}

/// A confirmed fetch for a built-in provider.
fn built_in(id: &str, models: &[&str]) -> FetchOutcome {
    outcome(
        index_of_provider(id).unwrap_or_else(|| panic!("{id} is a provider")),
        id,
        models,
        None,
    )
}

/// A confirmed fetch for the first saved custom instance.
fn instance(id: &str, models: &[&str]) -> FetchOutcome {
    outcome(CUSTOM_INSTANCES_START + 1, id, models, None)
}

/// The name the picker gives the only custom instance on disk: whatever key
/// the loader normalized the table's key into.
fn instance_id() -> String {
    let config = Config::load().expect("the fixture loads");
    let names = config.providers.custom.expect("a custom instance is saved");
    assert_eq!(names.len(), 1, "the fixture saves exactly one instance");
    names.keys().next().cloned().expect("one key")
}

#[test]
fn a_fetched_model_the_saved_list_lacks_is_appended() {
    in_temp_home(|| {
        install(
            "# hand written\n\n[providers]\n\n[providers.custom.LM_Studio]\nenabled = true\nbase_url = \"http://localhost:1234/v1\"\ndefault_model = \"keep-me\"\nmodels = [\"old-one\", \"by-hand\"]\n",
        );
        let id = instance_id();
        let added = persist_discovered_models(&outcome(
            CUSTOM_INSTANCES_START + 1,
            &id,
            &["by-hand", "fresh-two", "fresh-one", "old-one", "  "],
            None,
        ));
        assert_eq!(
            added, 2,
            "two models were new; the blank one is not a model"
        );
        let after = read();
        assert!(after.contains("# hand written"), "edited in place: {after}");
        assert!(
            after.contains("default_model = \"keep-me\""),
            "the default is never touched: {after}"
        );
        assert!(
            after.contains("models = [\"old-one\", \"by-hand\", \"fresh-two\", \"fresh-one\"]"),
            "saved order first, then the fetched ones in fetch order: {after}"
        );
        let config = Config::load().expect("the written config still loads");
        let provider = config
            .providers
            .custom_by_name(&id)
            .expect("the instance is still there");
        assert_eq!(
            provider.models,
            ["old-one", "by-hand", "fresh-two", "fresh-one"]
        );
        assert_eq!(provider.default_model.as_deref(), Some("keep-me"));
    });
}

#[test]
fn a_list_that_already_has_every_fetched_model_is_left_alone() {
    in_temp_home(|| {
        let original = install(
            "[providers.custom.lm-studio]\nbase_url = \"http://localhost:1234/v1\"\nmodels = [\"old-one\", \"by-hand\"]\n",
        );
        let added = persist_discovered_models(&instance("lm-studio", &["by-hand", "old-one"]));
        assert_eq!(added, 0);
        assert_eq!(read(), original, "nothing new, nothing written");
        assert_eq!(backups(), 0, "no write, so no backup");
    });
}

#[test]
fn a_failed_or_empty_fetch_writes_nothing() {
    in_temp_home(|| {
        let original = install("[providers.zai]\nenabled = true\ndefault_model = \"glm-5.4\"\n");
        let index = index_of_provider("zai").expect("zai is a provider");
        // The section has no saved list, so a write here would take the whole
        // fetched list. That is the write a failed fetch must never make.
        let failed = outcome(
            index,
            "zai",
            &[],
            Some("the provider returned no live models"),
        );
        assert_eq!(persist_discovered_models(&failed), 0);
        assert_eq!(
            persist_discovered_models(&outcome(index, "zai", &[], None)),
            0
        );
        let unconfirmed = outcome(index, "zai", &["glm-new"], Some("a partial answer"));
        assert_eq!(persist_discovered_models(&unconfirmed), 0);
        assert_eq!(read(), original);
        assert_eq!(backups(), 0);
    });
}

#[test]
fn a_provider_with_no_section_on_disk_is_not_created() {
    in_temp_home(|| {
        let original = install("[providers.openai]\nenabled = true\nmodels = [\"gpt-old\"]\n");
        assert_eq!(persist_discovered_models(&built_in("zai", &["glm-new"])), 0);
        assert_eq!(
            persist_discovered_models(&instance("never-saved", &["m-new"])),
            0
        );
        assert_eq!(
            persist_discovered_models(&outcome(CUSTOM_PROVIDER_IDX, "", &["m"], None)),
            0
        );
        assert_eq!(
            persist_discovered_models(&outcome(CUSTOM_INSTANCES_START, "", &["m"], None)),
            0
        );
        assert_eq!(read(), original);
        assert_eq!(backups(), 0);
    });
}

#[test]
fn the_zai_section_takes_the_new_models() {
    in_temp_home(|| {
        install(
            "[providers.zai]\nenabled = true\ndefault_model = \"glm-5.4\"\nmodels = [\"glm-5.1\"]\n",
        );
        let added = persist_discovered_models(&built_in("zai", &["glm-5.4", "glm-5.3", "glm-5.1"]));
        assert_eq!(added, 2);
        let config = Config::load().expect("the written config still loads");
        let zai = config.providers.zai.expect("the section");
        assert_eq!(zai.models, ["glm-5.1", "glm-5.4", "glm-5.3"]);
        assert_eq!(zai.default_model.as_deref(), Some("glm-5.4"));
        assert!(read().contains("default_model = \"glm-5.4\""));
    });
}

#[test]
fn the_moonshot_section_takes_a_list_it_never_had() {
    in_temp_home(|| {
        install("[providers.moonshot]\nenabled = true\ndefault_model = \"kimi-k2.5\"\n");
        let added = persist_discovered_models(&built_in("moonshot", &["kimi-k3", "kimi-k2.5"]));
        assert_eq!(added, 2);
        let config = Config::load().expect("the written config still loads");
        let moonshot = config.providers.moonshot.expect("the section");
        assert_eq!(moonshot.models, ["kimi-k3", "kimi-k2.5"]);
        assert!(read().contains("default_model = \"kimi-k2.5\""));
    });
}

#[test]
fn a_legacy_zhipu_section_is_updated_in_place() {
    in_temp_home(|| {
        install("[providers.zhipu]\nenabled = true\nmodels = [\"glm-5.1\"]\n");
        let added = persist_discovered_models(&built_in("zai", &["glm-5.3", "glm-5.1"]));
        assert_eq!(added, 1);
        let after = read();
        assert!(after.contains("[providers.zhipu]"), "same section: {after}");
        assert!(
            !after.contains("[providers.zai]"),
            "one provider, not a second section beside the old name: {after}"
        );
        assert!(after.contains("\"glm-5.3\""), "{after}");
    });
}

#[test]
fn a_builtin_outside_the_saved_set_is_left_alone() {
    in_temp_home(|| {
        let original = "[providers.openai]\nenabled = true\nmodels = [\"gpt-old\"]\n\n[providers.minimax]\nenabled = true\nmodels = [\"MiniMax-M2\"]\n";
        assert_eq!(install(original), original);
        for id in ["openai", "github", "minimax", "xiaomi", "qwen"] {
            assert_eq!(
                persist_discovered_models(&built_in(id, &["brand-new"])),
                0,
                "{id} is not saved on fetch"
            );
        }
        assert_eq!(read(), original);
        assert_eq!(backups(), 0);
    });
}

#[test]
fn a_saved_list_of_another_shape_is_not_overwritten() {
    in_temp_home(|| {
        let original = install("[providers.custom.lm-studio]\nmodels = \"one-string\"\n");
        assert_eq!(
            persist_discovered_models(&instance("lm-studio", &["fresh"])),
            0
        );
        assert_eq!(read(), original);
    });
}

#[test]
fn a_dotted_custom_key_is_not_followed() {
    in_temp_home(|| {
        let original = "[providers.custom]\n\n[providers.custom.\"qwen.5\"]\nbase_url = \"http://localhost:1234/v1\"\nmodels = [\"old\"]\n";
        assert_eq!(install(original), original);
        let id = instance_id();
        assert_eq!(persist_discovered_models(&instance(&id, &["fresh"])), 0);
        assert_eq!(
            read(),
            original,
            "a dotted key would be written as nested sections"
        );
    });
}

/// The save sits in the lane that puts the fetched rows on screen, after the
/// stale check and before a row can be picked, and only for this machine's
/// own picker.
#[test]
fn the_picker_saves_before_a_fetched_row_can_be_picked() {
    let lane = DASHBOARD_MODELS
        .split_once("fn poll_model_fetches(&mut self) -> bool {")
        .expect("the lane that drains a local fetch")
        .1;
    let stale = lane
        .find(".finish(generation, provider_index, outcome)")
        .expect("stale results are dropped first");
    let save = lane
        .find("opencrabs::ui_core::model_selector::persist_discovered_models(&outcome);")
        .expect("a fetched catalogue is saved");
    let rows = lane
        .find("models::replace_provider(")
        .expect("the fetched rows are merged after it");
    assert!(
        stale < save && save < rows,
        "the save follows the stale check and precedes the rows"
    );
    assert!(
        DASHBOARD_MODELS
            .contains("if self.screen == Screen::Models && self.crab.host_id().is_none() {"),
        "only this machine's own picker writes"
    );
}
