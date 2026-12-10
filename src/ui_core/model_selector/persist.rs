//! Keep a provider's saved model list current with what its endpoint serves.
//!
//! A picker fetches a live catalogue, but a pick only holds when the saved
//! config lists the model (#3353): a switch rebuilds the provider from the
//! file on disk, so a model that exists only in the fetch result is shown and
//! then replaced by the turn guard. A confirmed fetch appends what it found to
//! the provider's own `models` array here.
//!
//! Additive only. Nothing is removed, `default_model` is never touched, and a
//! section missing from the file is never created: an absent section would
//! come up enabled without the user ever declaring it.

use super::state::{CUSTOM_INSTANCES_START, FetchOutcome};
use crate::config::{Config, normalize_toml_key};

/// Built-in providers whose fetched catalogue is saved, each with the config
/// sections that may hold it. A later name is a legacy spelling of the same
/// section.
///
/// Only providers whose fetch result is the live list merged with the user's
/// saved models, and nothing else. A provider that substitutes a curated list
/// when the request fails would have that list written to the file as if the
/// endpoint had served it. A provider that returns a bare endpoint list is
/// not listed here unless the owner asks: an open picker would then copy the
/// whole catalogue into the file on first open.
const CATALOGUE_SECTIONS: &[(&str, &[&str])] = &[
    ("moonshot", &["providers.moonshot"]),
    ("zai", &["providers.zai", "providers.zhipu"]),
];

/// Append the models a live fetch found to the provider's saved list.
///
/// Returns how many models were added to `config.toml`. Nothing is written
/// when the fetch failed or came back empty, when the provider has no section
/// on disk, or when the saved list already has every fetched model.
pub fn persist_discovered_models(outcome: &FetchOutcome) -> usize {
    if outcome.error.is_some() || outcome.models.is_empty() {
        return 0;
    }
    let custom = outcome.provider_index >= CUSTOM_INSTANCES_START;
    let Some((section, saved)) = saved_catalogue(&outcome.provider_id, custom) else {
        return 0;
    };
    let merged = append_missing(&saved, &outcome.models);
    let added = merged.len() - saved.len();
    if added == 0 {
        return 0;
    }
    match Config::write_array(&section, "models", &merged) {
        Ok(()) => {
            tracing::info!("Saved {added} fetched model(s) into [{section}].models");
            added
        }
        Err(error) => {
            tracing::warn!("Could not save fetched models into [{section}].models: {error}");
            0
        }
    }
}

/// The config section holding the provider's `models` array, with the models
/// it saves today.
///
/// Read from the file rather than from the loaded config, so the section is
/// named exactly as the file spells it and a section the loader fills in on
/// its own is never taken for one the user wrote.
fn saved_catalogue(provider_id: &str, custom: bool) -> Option<(String, Vec<String>)> {
    let text = std::fs::read_to_string(Config::system_config_path()?).ok()?;
    let doc = text.parse::<toml::Value>().ok()?;
    let providers = doc.get("providers")?.as_table()?;
    if custom {
        // The picker names an instance by its normalized key, and the file may
        // spell that key another way. A dotted key would be read as nested
        // sections by the writer, so it is left alone.
        let wanted = normalize_toml_key(provider_id);
        if provider_id.contains('.') || wanted.is_empty() {
            return None;
        }
        let customs = providers.get("custom")?.as_table()?;
        let mut matches: Vec<(&str, &toml::value::Table)> = customs
            .iter()
            .filter_map(|(key, entry)| {
                if key.contains('.') {
                    return None;
                }
                let table = entry.as_table()?;
                (normalize_toml_key(key) == wanted).then_some((key.as_str(), table))
            })
            .collect();
        // Two spellings that normalize alike are one instance to the loader,
        // which keeps the last in key order. Same rule here, spelled out, so
        // it does not lean on how the document orders its keys.
        matches.sort_by_key(|(key, _)| *key);
        let (key, table) = *matches.last()?;
        return Some((format!("providers.custom.{key}"), saved_models(table)?));
    }
    let sections = CATALOGUE_SECTIONS
        .iter()
        .find(|(id, _)| *id == provider_id)
        .map(|(_, sections)| *sections)?;
    sections.iter().find_map(|section| {
        let leaf = section.strip_prefix("providers.")?;
        let table = providers.get(leaf)?.as_table()?;
        Some(((*section).to_string(), saved_models(table)?))
    })
}

/// The models a provider section lists. A section without the key saves none
/// yet. A key that is not an array of strings is not understood, so it is left
/// for the user to fix rather than overwritten.
fn saved_models(section: &toml::value::Table) -> Option<Vec<String>> {
    let Some(models) = section.get("models") else {
        return Some(Vec::new());
    };
    models
        .as_array()?
        .iter()
        .map(|model| model.as_str().map(str::to_string))
        .collect()
}

/// The saved list plus every fetched model it lacks, in fetch order. Two ids
/// that differ only in case are two ids: model names are opaque strings and an
/// endpoint may serve both.
fn append_missing(saved: &[String], fetched: &[String]) -> Vec<String> {
    let mut merged = saved.to_vec();
    for model in fetched {
        let model = model.trim();
        if !model.is_empty() && !merged.iter().any(|known| known == model) {
            merged.push(model.to_string());
        }
    }
    merged
}
