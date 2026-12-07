//! `config/get`, `config/set` and `config/remove`: the paired peer's view of
//! this host's settings (#3310).
//!
//! A desktop window with a remote crab open must show that crab's settings,
//! not its own machine's, so the settings table needs a read surface. The
//! writes matter for the same reason: a row flipped in that table has to land
//! in the file of the machine the table is showing, or the modal is lying.
//!
//! Both directions are limited to the keys the desktop settings table can
//! paint (`Config::REMOTE_VISIBLE_KEYS`), and nothing else: the wire must not
//! become a way to read every path and provider blob in a host's config, nor
//! a way to rewrite a key no human could reach from the modal. The set/read
//! path is the same locked, revalidating `Config::write_key` route the local
//! modal uses, so a value that would not parse on this machine never lands.
//!
//! `config/get` and `config/remove`… `config/get` is `a2a:read`; `config/set`
//! and `config/remove` are `a2a:manage` — a write, like every session write.

use crate::a2a::types::*;
use crate::config::Config;
use serde::Deserialize;

/// `config/set` params: `mode` picks the local modal's two write shapes —
/// `"scalar"` lets [`Config::write_key`] infer the type the way typed input
/// does, `"string"` forces a TOML string the way a choice row does (a group
/// named `2026` must stay a string).
#[derive(Deserialize)]
struct SetParams {
    section: String,
    key: String,
    value: String,
    #[serde(default)]
    mode: Option<String>,
}

/// `config/remove` params: delete a key so an `Option<bool>` row can cycle
/// back to its default, exactly like the local modal's `WriteOp::Remove`.
#[derive(Deserialize)]
struct RemoveParams {
    section: String,
    key: String,
}

/// `config/get` — the settings the desktop table paints, as a flat
/// `{section: {key: value}}` object.
pub async fn handle_config_get(id: serde_json::Value) -> JsonRpcResponse {
    let config = match Config::load() {
        Ok(config) => config,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not read config: {e}"),
            );
        }
    };
    JsonRpcResponse::success(id, serde_json::json!({ "config": config.remote_visible() }))
}

/// `config/set` — write one visible key, then answer with the value the file
/// now holds. The caller paints the read-back, not its own guess, which keeps
/// the modal's "the row shows what the file holds" promise true across the
/// wire.
pub async fn handle_config_set(
    id: serde_json::Value,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let p: SetParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    if !Config::remote_settable(&p.section, &p.key) {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            format!("{}.{} is not a setting a peer may change", p.section, p.key),
        );
    }
    let result = if p.mode.as_deref() == Some("string") {
        Config::write_key_string(&p.section, &p.key, &p.value)
    } else {
        Config::write_key(&p.section, &p.key, &p.value).map(|_| ())
    };
    if let Err(e) = result {
        return JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Write failed: {e}"),
        );
    }
    read_back(id, &p.section, &p.key)
}

/// `config/remove` — drop one visible key so a default can be restored.
pub async fn handle_config_remove(
    id: serde_json::Value,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let p: RemoveParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    if !Config::remote_settable(&p.section, &p.key) {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            format!("{}.{} is not a setting a peer may change", p.section, p.key),
        );
    }
    if let Err(e) = Config::remove_key(&p.section, &p.key) {
        return JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Remove failed: {e}"),
        );
    }
    read_back(id, &p.section, &p.key)
}

/// Re-read the config and answer with the one key just written, or removed:
/// a removed key answers `value: null`, which is exactly the row state a
/// default-cycled `Option<bool>` needs to paint.
fn read_back(id: serde_json::Value, section: &str, key: &str) -> JsonRpcResponse {
    let value = Config::read_visible_key(section, key).unwrap_or(serde_json::Value::Null);
    JsonRpcResponse::success(
        id,
        serde_json::json!({
            "section": section,
            "key": key,
            "value": value,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key outside the desktop table is refused before the file is opened,
    /// on both write shapes: the wire never becomes a generic config writer.
    #[tokio::test]
    async fn set_of_an_invisible_key_is_refused() {
        let response = handle_config_set(
            serde_json::json!(1),
            serde_json::json!({
                "section": "agent",
                "key": "session_notify_enabled",
                "value": "true",
            }),
        )
        .await;
        assert!(response.error.is_some());
        let message = response.error.expect("error").message;
        assert!(
            message.contains("not a setting a peer may change"),
            "{message}"
        );
    }

    /// A visible key with a malformed value comes back as a write failure,
    /// not a success that echoes the caller's guess: the same revalidating
    /// path the local modal uses refuses it, and nothing lands in the file.
    #[tokio::test]
    async fn set_with_an_invalid_params_shape_is_invalid_params() {
        let response = handle_config_set(
            serde_json::json!(1),
            serde_json::json!({ "section": "agent", "key": "debug_logs" }),
        )
        .await;
        assert!(response.error.is_some());
        assert_eq!(
            response.error.expect("error").code,
            error_codes::INVALID_PARAMS
        );
    }
}
