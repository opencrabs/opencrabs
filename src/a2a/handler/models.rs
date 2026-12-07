//! `models/list` and `models/switch`: the paired peer's view of the models
//! this host can answer, and the switch that changes them (#3311).
//!
//! A window with a remote crab open built its picker from `agent_bridge`, which
//! is THIS machine's agent: it listed this box's providers and, worse, a pick
//! switched a session on this box while the window showed the other one. The
//! catalogue is a fact of the host that owns the session, so it travels.
//!
//! `models/list` answers the same `catalogue_rows` the local picker paints, so
//! the two surfaces cannot drift: a pair the host cannot answer can never
//! appear in a peer's picker, and one it can is never missing. It carries no
//! credential — a name and a model id are all a row needs.
//!
//! `models/switch` writes through `channels::commands::switch_model`, the very
//! function the host's own `/models` calls, so a peer's pick passes the same
//! declared-provider check and the same catalogue-spelling repair (#2289)
//! instead of persisting a pair the host's turn guard would silently replace.
//! It answers the pair the host now reports, so the picker paints the result
//! rather than its own guess.
//!
//! `models/list` is `a2a:read`; `models/switch` is `a2a:manage`, like every
//! other write.

use crate::a2a::types::*;
use crate::brain::agent::service::AgentService;
use serde::Deserialize;
use std::sync::Arc;

/// `models/list` params. The session names whose pair is marked current; the
/// catalogue itself does not depend on it, so a peer without a session still
/// gets the full list.
#[derive(Deserialize, Default)]
struct ListParams {
    #[serde(default, rename = "sessionId")]
    session_id: Option<String>,
}

/// `models/switch` params: the pair to apply and the session it applies to.
/// `all` is the picker's explicit all-sessions scope, never implied.
#[derive(Deserialize)]
struct SwitchParams {
    #[serde(rename = "sessionId")]
    session_id: String,
    provider: String,
    model: String,
    #[serde(default)]
    all: bool,
}

/// The pair answering a session, or the host's default when no session was
/// named.
fn current_pair(agent_service: &AgentService, session_id: Option<uuid::Uuid>) -> (String, String) {
    match session_id {
        Some(session_id) => agent_service.provider_pair_for_session(session_id),
        None => (
            agent_service.provider_name(),
            agent_service.provider_model(),
        ),
    }
}

/// `models/list` — every pair this host offers, with the current one marked.
pub fn handle_models_list(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: Arc<AgentService>,
) -> JsonRpcResponse {
    let p: ListParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let session_id = match p.session_id.as_deref().map(uuid::Uuid::parse_str) {
        Some(Ok(session_id)) => Some(session_id),
        Some(Err(_)) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "sessionId must be a UUID".to_string(),
            );
        }
        None => None,
    };
    let (provider, model) = current_pair(&agent_service, session_id);
    let rows = crate::ui_core::model_selector::catalogue_rows(
        Some((provider.as_str(), model.as_str())),
        None,
    );
    JsonRpcResponse::success(
        id,
        serde_json::json!({
            "provider": provider,
            "model": model,
            "rows": rows
                .into_iter()
                .map(|row| serde_json::json!({
                    "provider": row.provider,
                    "providerName": row.provider_name,
                    "model": row.model,
                    "current": row.current,
                }))
                .collect::<Vec<_>>(),
        }),
    )
}

/// `models/switch` — apply one pair, then answer what the host reports.
pub async fn handle_models_switch(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: Arc<AgentService>,
) -> JsonRpcResponse {
    let p: SwitchParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let session_id = match uuid::Uuid::parse_str(&p.session_id) {
        Ok(session_id) => session_id,
        Err(_) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "sessionId must be a UUID".to_string(),
            );
        }
    };
    // Declared in THIS host's config, the same rule the typed switch applies
    // (#939): a provider name with no section fails later with a confusing
    // error, so it is refused here with the one that names the fix.
    let config = match crate::config::Config::load() {
        Ok(config) => config,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not read config: {e}"),
            );
        }
    };
    if !config.providers.is_declared(&p.provider) {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            format!(
                "Unknown provider '{}': it must be a configured provider section on this host",
                p.provider
            ),
        );
    }
    if p.all {
        // The all-sessions write is the picker's explicit scope and the window
        // counts before it asks; a peer that says `all` has already asked.
        let msg = crate::channels::commands::direct_model_switch(
            &agent_service,
            session_id,
            &format!("{}/{} all", p.provider, p.model),
        )
        .await;
        if msg.starts_with('⚠') {
            return JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, msg);
        }
        let (provider, model) = current_pair(&agent_service, Some(session_id));
        return JsonRpcResponse::success(
            id,
            serde_json::json!({ "provider": provider, "model": model, "message": msg }),
        );
    }
    match crate::channels::commands::switch_model(
        &agent_service,
        &p.model,
        Some(session_id),
        Some(&p.provider),
    )
    .await
    {
        Ok(msg) => {
            let (provider, model) = current_pair(&agent_service, Some(session_id));
            JsonRpcResponse::success(
                id,
                serde_json::json!({ "provider": provider, "model": model, "message": msg }),
            )
        }
        Err(e) => JsonRpcResponse::error(id, error_codes::INTERNAL_ERROR, e),
    }
}

/// `models/discover` — refresh the host's catalogue from its providers' own
/// listing endpoints, then answer the same shape `models/list` does (#3311).
///
/// The picker discovers on open, over the host's keys. A peer cannot do that
/// from its own machine: the keys and the endpoints are the host's, so the
/// fetch happens here, where the local picker's fetch happens. Both surfaces
/// run the same `ui_core::model_selector` code, so a peer cannot be shown a
/// list the host's own window would not build.
///
/// `a2a:read`: the calls are the providers' model listings, which bill
/// nothing and write nothing. A peer still cannot make the host spend
/// generation quota: there is no prompt on this path.
pub async fn handle_models_discover(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: Arc<AgentService>,
) -> JsonRpcResponse {
    let p: ListParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let session_id = match p.session_id.as_deref().map(uuid::Uuid::parse_str) {
        Some(Ok(session_id)) => Some(session_id),
        Some(Err(_)) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "sessionId must be a UUID".to_string(),
            );
        }
        None => None,
    };
    let (provider, model) = current_pair(&agent_service, session_id);
    let mut catalogue = crate::ui_core::model_selector::ProviderSelectorState::default();
    catalogue.load_custom_names();
    let requests =
        crate::ui_core::model_selector::discovery_requests(&catalogue, provider.as_str(), None);
    let mut discovered = Vec::new();
    for request in requests {
        let outcome = crate::ui_core::model_selector::fetch(request).await;
        discovered.push(serde_json::json!({
            "provider": outcome.provider_id,
            "providerName": outcome.provider_name,
            "models": outcome.models,
            "error": outcome.error,
        }));
    }
    // The saved catalogue is the baseline the peer paints while the fetches
    // land; the rows ride along so a peer that only wants the answer needs no
    // second call.
    let rows = crate::ui_core::model_selector::catalogue_rows(
        Some((provider.as_str(), model.as_str())),
        None,
    );
    JsonRpcResponse::success(
        id,
        serde_json::json!({
            "provider": provider,
            "model": model,
            "rows": rows
                .into_iter()
                .map(|row| serde_json::json!({
                    "provider": row.provider,
                    "providerName": row.provider_name,
                    "model": row.model,
                    "current": row.current,
                }))
                .collect::<Vec<_>>(),
            "discovered": discovered,
        }),
    )
}
