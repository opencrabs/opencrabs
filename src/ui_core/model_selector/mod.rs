//! Provider discovery and model selection shared by every frontend.

mod catalogue;
mod discovery;
mod fetch;
mod order;
mod persist;
mod state;

pub use catalogue::{CatalogueRow, catalogue_rows, load_default_models, selector_rows};
pub use discovery::discovery_requests;
pub use fetch::{fetch, fetch_provider_models};
#[cfg(test)]
pub(crate) use fetch::{merge_minimax_baseline, opencode_models_url, xiaomi_baseline_models};
pub use order::sort_newest_first;
pub use persist::persist_discovered_models;
pub use state::{
    CUSTOM_INSTANCES_START, CUSTOM_PROVIDER_IDX, CodexDeviceFlowStatus, EXISTING_KEY_SENTINEL,
    FetchLifecycle, FetchOutcome, FetchRequest, PROVIDERS, ProviderInfo, ProviderSelectorState,
    index_of_provider, normalize_filter_query, single_model_choice,
};
