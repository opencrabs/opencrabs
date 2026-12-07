//! `channel/status`: what a paired window's chip asks its crab (#3316).
//!
//! The chip exists to explain silence: which channels are configured on the
//! machine that carries their credentials, and who is serving them. Both facts
//! belong to the host, so they travel. The classification itself is
//! `ui_core::channel_status`, the same module the window reads for its own
//! crab, so the two answers cannot drift apart.
//!
//! Read-only and `a2a:read`: the names of channels are not credentials, and
//! the answer never carries a token.

use crate::a2a::types::*;
use crate::config::Config;
use crate::ui_core::channel_status;
use std::path::Path;

/// The answer, from the three facts it is built out of: the config, the locks
/// directory and the profile stamped in it.
///
/// Split out of the handler so a test can hand it a temp directory and a
/// config it built, instead of reading whatever this machine happens to carry.
pub fn channel_status_answer(config: &Config, locks: &Path, profile: &str) -> serde_json::Value {
    let names: Vec<&str> = channel_status::configured_channels_from(config)
        .iter()
        .map(|channel| channel.name())
        .collect();
    let ownership = channel_status::ownership_at(locks, profile);
    serde_json::json!({
        "channels": names,
        "ownership": channel_status::wire_name(ownership),
    })
}

/// `channel/status`: the host's own answer, no params.
pub fn handle_channel_status(req_id: serde_json::Value) -> JsonRpcResponse {
    let config = Config::current();
    let locks = crate::config::profile::base_opencrabs_dir().join("locks");
    let profile = crate::config::profile::active_profile().unwrap_or_else(|| "default".to_string());
    JsonRpcResponse::success(req_id, channel_status_answer(&config, &locks, &profile))
}
