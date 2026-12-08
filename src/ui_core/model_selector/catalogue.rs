use super::state::{CUSTOM_PROVIDER_IDX, ProviderSelectorState};

/// Load default models from embedded config.toml.example for a provider.
pub fn load_default_models(provider_id: &str) -> Vec<String> {
    let config_content = include_str!("../../../config.toml.example");
    let mut models = Vec::new();

    if let Ok(config) = config_content.parse::<toml::Value>()
        && let Some(providers) = config.get("providers")
    {
        // Map provider id to config.toml.example section key
        // (config uses underscore: "claude_cli", but provider id uses hyphen: "claude-cli")
        let section_key = match provider_id {
            "claude-cli" => "claude_cli",
            "opencode-cli" => "opencode_cli",
            "codex-cli" => "codex_cli",
            "command-code-cli" => "command_code_cli",
            "codex" => "codex", // Codex OAuth
            "" => "custom",     // empty id = custom providers
            other => other,
        };

        if section_key == "custom" {
            // Custom providers: merge models from all custom sections
            if let Some(custom) = providers.get("custom")
                && let Some(custom_table) = custom.as_table()
            {
                for (_name, entry) in custom_table {
                    if let Some(models_arr) = entry.get("models").and_then(|m| m.as_array()) {
                        for model in models_arr {
                            if let Some(model_str) = model.as_str()
                                && !models.contains(&model_str.to_string())
                            {
                                models.push(model_str.to_string());
                            }
                        }
                    }
                }
            }
        } else if let Some(section) = providers.get(section_key)
            && let Some(models_arr) = section.get("models").and_then(|m| m.as_array())
        {
            for model in models_arr {
                if let Some(model_str) = model.as_str() {
                    models.push(model_str.to_string());
                }
            }
        }
    }

    tracing::debug!(
        "Loaded {} default models from config.toml.example for provider '{}'",
        models.len(),
        provider_id
    );
    models
}

/// One selectable pair in the picker's catalogue (#3311).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CatalogueRow {
    /// The provider id a switch names, e.g. `anthropic`.
    pub provider: String,
    /// The provider's display name, so a row can say who answers it.
    pub provider_name: String,
    /// The model id the provider answers to.
    pub model: String,
    /// Whether the pair is the one answering right now.
    pub current: bool,
}

/// The picker's catalogue, in display order (#3311).
///
/// This is the one source for both the window's picker and the catalogue a
/// host serves to a paired peer (`models/list`): a remote crab's picker and
/// this machine's must not be able to disagree about which models exist, or
/// the window would offer a pair the host cannot answer and hide one it can.
///
/// `current` marks the pair that answers right now; `edited` is the
/// onboarding wizard's unsaved provider settings, which only the wizard has.
pub fn catalogue_rows(
    current: Option<(&str, &str)>,
    edited: Option<&ProviderSelectorState>,
) -> Vec<CatalogueRow> {
    let mut catalogue = ProviderSelectorState::default();
    catalogue.load_custom_names();
    let order = edited.unwrap_or(&catalogue).provider_display_order();
    let mut out = Vec::new();
    for index in order {
        let selector =
            if let Some(edited) = edited.filter(|selector| selector.selected_provider == index) {
                edited.clone()
            } else {
                if index == CUSTOM_PROVIDER_IDX {
                    continue;
                }
                let mut saved = catalogue.clone();
                saved.selected_provider = index;
                saved.detect_existing_key();
                saved.reload_config_models();
                saved
            };
        if index == CUSTOM_PROVIDER_IDX && selector.custom_name.trim().is_empty() {
            continue;
        }
        out.extend(selector_rows(&selector, current));
    }
    out
}

/// One provider's rows from an immutable selector snapshot (#3311).
///
/// Keeping this separate makes the edited-provider behaviour testable
/// without reading a live HOME.
pub fn selector_rows(
    selector: &ProviderSelectorState,
    current: Option<(&str, &str)>,
) -> Vec<CatalogueRow> {
    let (provider, provider_name) = if selector.selected_provider >= CUSTOM_PROVIDER_IDX {
        (selector.custom_name.clone(), selector.custom_name.clone())
    } else {
        (
            selector.current_provider().id.to_string(),
            selector.current_provider().name.to_string(),
        )
    };
    selector
        .all_model_names()
        .into_iter()
        .map(|model| CatalogueRow {
            current: current
                .is_some_and(|(active, active_model)| active == provider && active_model == model),
            model: model.to_string(),
            provider: provider.clone(),
            provider_name: provider_name.clone(),
        })
        .collect()
}
