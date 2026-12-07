//! `cwd/list` and `cwd/set`: the paired peer's view of the host's folders, and
//! the apply that moves a session into one (#3312).
//!
//! The window's `/cd` picker read `agent_bridge` and `std::fs` on THIS machine,
//! so with a crab from another box on screen it browsed the wrong tree: it
//! offered `/home/me/projects` to a session whose files live on the host, and
//! `/cd some-path` reported "not a directory" for a folder that exists over
//! there. A directory is a fact of the machine holding the disk, so the listing
//! and the check both travel, answered by the same
//! [`crate::ui_core::directory_list`] the host's own picker uses.
//!
//! `cwd/set` writes through `AgentService::apply_operator_cd`, the one applier
//! both surfaces already share (the terminal's `/cd` and the window's text
//! command). Going through it rather than touching the row directly is what
//! keeps the isolation ruling from #2007/#2469 intact over the wire: a peer's
//! `/cd` moves exactly one session's cwd and its persisted row, and nothing
//! else on the host.
//!
//! `cwd/list` is `a2a:read`; `cwd/set` is `a2a:manage`, like every write.
//!
//! ## What this discloses
//!
//! A directory listing names folders. That is more than `session/facts` gives
//! away and less than a transcript does, and it is why the browse methods sit
//! under the read scope rather than the open `tasks/list` surface: a credential
//! minted for sending messages cannot walk a host's disk. The listing never
//! follows symlinks out, never reads file contents, and never lists files, only
//! directories.

use crate::a2a::types::*;
use crate::brain::agent::service::AgentService;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;

/// `cwd/list` params. `dir` is the directory to read; without it the host seeds
/// from `sessionId`'s working directory, exactly as the window's picker seeds
/// from the focused pane.
#[derive(Deserialize, Default)]
struct ListParams {
    #[serde(default)]
    dir: Option<String>,
    #[serde(default, rename = "showHidden")]
    show_hidden: bool,
    #[serde(default, rename = "sessionId")]
    session_id: Option<String>,
}

/// `cwd/set` params: the directory to move one session into.
#[derive(Deserialize)]
struct SetParams {
    #[serde(rename = "sessionId")]
    session_id: String,
    path: String,
}

/// Parse a session id the way every session-bound method does: absent is fine
/// for a read, a malformed one is a parameter error rather than a silent
/// fallback to the host's launch directory.
fn parse_session(raw: Option<&str>) -> Result<Option<uuid::Uuid>, String> {
    match raw {
        None => Ok(None),
        Some(text) => uuid::Uuid::parse_str(text)
            .map(Some)
            .map_err(|_| "sessionId must be a UUID".to_string()),
    }
}

/// The directory a listing starts from, resolved ON THE HOST.
///
/// `~` is expanded here, not by the caller: a peer's home directory and the
/// host's are different places, and the window has no way to know the second
/// one. This is also why the seed is asked for rather than assumed: the host's
/// launch directory is meaningless to a peer that is browsing the session's
/// tree.
fn seed_dir(
    agent_service: &AgentService,
    dir: Option<&str>,
    session: Option<uuid::Uuid>,
) -> PathBuf {
    if let Some(dir) = dir {
        return crate::brain::tools::error::expand_tilde(dir);
    }
    match session {
        Some(session) => agent_service.get_working_directory_for_session(session),
        None => agent_service.get_working_directory(),
    }
}

/// `cwd/list` — read one of the host's directories.
pub fn handle_cwd_list(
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
    let session = match parse_session(p.session_id.as_deref()) {
        Ok(session) => session,
        Err(e) => return JsonRpcResponse::error(id, error_codes::INVALID_PARAMS, e),
    };
    let dir = seed_dir(&agent_service, p.dir.as_deref(), session);
    match crate::ui_core::directory_list::list_directories(&dir, p.show_hidden) {
        Some(listing) => {
            JsonRpcResponse::success(id, crate::ui_core::directory_list::listing_json(&listing))
        }
        // Named rather than empty: "no subdirectories" and "I cannot open this"
        // are different answers, and a picker that conflates them tells the
        // human the folder is empty when the host refused it.
        None => JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            format!("Not a directory on this host: {}", dir.display()),
        ),
    }
}

/// `cwd/set` — move one session's working directory on the host.
pub async fn handle_cwd_set(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: Arc<AgentService>,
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
    let expanded = crate::brain::tools::error::expand_tilde(&p.path);
    if !expanded.is_dir() {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            format!("Not a directory on this host: {}", expanded.display()),
        );
    }
    // The host's own applier, so the canonical form, the per-session handle and
    // the persisted row all move together (#2007). The answer is what the host
    // settled on, which is what the peer's footer and picker then paint.
    let applied = agent_service.apply_operator_cd(session_id, &expanded).await;
    JsonRpcResponse::success(
        id,
        serde_json::json!({ "workingDirectory": applied.to_string_lossy() }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a2a::test_helpers::helpers::placeholder_agent_service;

    /// A path that is not a directory answers with a message that names it,
    /// not with an empty list: the picker's two "nothing here" states have to
    /// stay distinguishable over the wire (#3312).
    #[tokio::test]
    async fn a_missing_directory_is_refused_by_name() {
        let agent = placeholder_agent_service().await;
        let response = handle_cwd_list(
            serde_json::json!(1),
            serde_json::json!({ "dir": "/definitely/not/here-3312" }),
            agent,
        );
        let err = response.error.expect("an unreadable dir is an error");
        assert_eq!(err.code, error_codes::INVALID_PARAMS);
        assert!(
            err.message.contains("definitely/not/here-3312"),
            "the message names the path the peer asked for: {err:?}"
        );
    }

    /// The host's own directory answers with rows, and the parent flag rides
    /// along so the peer can paint its `..` row without guessing (#3312).
    #[tokio::test]
    async fn a_real_directory_answers_with_its_entries() {
        let agent = placeholder_agent_service().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(tmp.path().join("inside")).expect("inside");
        std::fs::create_dir(tmp.path().join(".hidden")).expect("hidden");
        std::fs::write(tmp.path().join("a-file"), "x").expect("file");
        let response = handle_cwd_list(
            serde_json::json!(2),
            serde_json::json!({ "dir": tmp.path().to_string_lossy() }),
            agent,
        );
        assert!(
            response.error.is_none(),
            "a real dir answers: {:?}",
            response.error
        );
        let result = response.result.expect("result");
        assert_eq!(result["parent"], serde_json::json!(true));
        let names: Vec<&str> = result["entries"]
            .as_array()
            .expect("entries array")
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert!(
            names.contains(&"inside"),
            "the directory is listed: {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.starts_with('.')),
            "dotfiles stay hidden until asked: {names:?}"
        );
        assert!(
            !names.contains(&"a-file"),
            "a file is never a row, so a peer cannot browse contents: {names:?}"
        );
    }

    /// A session id that is not a UUID is a parameter error rather than a
    /// silent fallback to the host's launch directory: listing a tree the peer
    /// did not ask about is the exact confusion #3312 is about.
    #[tokio::test]
    async fn a_bad_session_id_is_a_parameter_error() {
        let agent = placeholder_agent_service().await;
        let response = handle_cwd_list(
            serde_json::json!(3),
            serde_json::json!({ "sessionId": "not-a-uuid" }),
            agent,
        );
        let err = response.error.expect("a bad uuid is refused");
        assert_eq!(err.code, error_codes::INVALID_PARAMS);
        assert!(err.message.contains("UUID"), "got: {err:?}");
    }

    /// `cwd/set` refuses a path the host cannot cd into, and says so with the
    /// path named, before any session row is touched (#3312).
    #[tokio::test]
    async fn set_refuses_a_directory_the_host_does_not_have() {
        let agent = placeholder_agent_service().await;
        let session = uuid::Uuid::new_v4().to_string();
        let response = handle_cwd_set(
            serde_json::json!(4),
            serde_json::json!({ "sessionId": session, "path": "/nope-3312" }),
            agent,
        )
        .await;
        let err = response.error.expect("a missing dir is refused");
        assert_eq!(err.code, error_codes::INVALID_PARAMS);
        assert!(err.message.contains("/nope-3312"), "got: {err:?}");
    }
}
