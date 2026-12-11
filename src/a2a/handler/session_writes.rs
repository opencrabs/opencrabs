//! Write-side JSON-RPC methods on a crab's sessions: `session/create`,
//! `session/rename`, `session/delete`, `session/topic-create`,
//! `session/topic-attach`, `session/topics-set`, `session/topics-merge`,
//! `session/move`, `session/icon`, `session/pin` and `session/close`, and the
//! writes a paired window's rows
//! make on a session's messages: `session/truncate-after` and
//! `message/react` (#3367).
//!
//! All of them but `session/create` and `message/react` are `a2a:manage`,
//! `session/truncate-after` included (it deletes the host's answers), an
//! elevated scope: a paired client holds it only when the operator typed
//! `--scopes ...,manage`, and the scope gate in `a2a::server` refuses them
//! before dispatch otherwise.
//! `session/create` is `a2a:send` (#3396): a send without a context already
//! opens a session, so naming it first grants a sender nothing new.
//! `message/react` is `a2a:send` too (#3367): a reaction is the reader's own
//! mark on a row, the same class of write as the message itself, and it
//! destroys nothing (a second toggle takes it back). Reading
//! stays behind `a2a:read` ([`super::sessions`]).
//!
//! Every method here is a thin door onto [`SessionService`], the same calls
//! the terminal and the window make for the same action, so a write over A2A
//! leaves the ledger exactly as the local action would. No method writes a
//! repository by hand.
//!
//! A session that does not exist answers `TASK_NOT_FOUND`, the code
//! `session/transcript` already uses for it, so a client tells "no such
//! session" apart from a failed write.

use crate::a2a::types::*;
use crate::brain::agent::service::AgentService;
use crate::db::repository::AttachTopicError;
use crate::services::{MessageService, ServiceContext, SessionService};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

/// The title a session created without one gets, the TUI's and the window's.
const NEW_SESSION_TITLE: &str = "New Chat";

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct CreateParams {
    /// Defaults to [`NEW_SESSION_TITLE`] when absent or blank.
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RenameParams {
    session_id: String,
    title: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionParams {
    session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TopicCreateParams {
    parent_id: String,
    title: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TopicAttachParams {
    session_id: String,
    parent_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TopicsSetParams {
    session_id: String,
    enabled: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TruncateParams {
    session_id: String,
    message_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReactParams {
    message_id: String,
    emoji: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveParams {
    session_id: String,
    /// `null` or absent moves the session back to the top level.
    #[serde(default)]
    parent_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinParams {
    session_id: String,
    pinned: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CloseParams {
    session_id: String,
    closed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IconParams {
    session_id: String,
    /// `null` or absent clears the icon back to the default mark.
    #[serde(default)]
    icon: Option<String>,
}

/// The longest icon value the host stores for a peer. Every form the picker
/// writes (an emoji, a `topic:` mark, an `img:` file name) is a few dozen
/// bytes; the cap only keeps a peer from parking a blob in a column the rail
/// reads on every refresh.
const ICON_MAX_BYTES: usize = 256;

/// Decode `params`, or the `INVALID_PARAMS` answer that says why not.
// The error is the finished answer, as in `stream.rs`: boxing it would only
// move the allocation to the one path that is already failing.
#[allow(clippy::result_large_err)]
fn parse<T: DeserializeOwned>(
    id: &serde_json::Value,
    params: serde_json::Value,
) -> Result<T, JsonRpcResponse> {
    serde_json::from_value(params).map_err(|e| {
        JsonRpcResponse::error(
            id.clone(),
            error_codes::INVALID_PARAMS,
            format!("Invalid params: {e}"),
        )
    })
}

/// A UUID field, or the `INVALID_PARAMS` answer naming the field.
#[allow(clippy::result_large_err)]
fn uuid_field(id: &serde_json::Value, field: &str, raw: &str) -> Result<Uuid, JsonRpcResponse> {
    Uuid::parse_str(raw).map_err(|_| {
        JsonRpcResponse::error(
            id.clone(),
            error_codes::INVALID_PARAMS,
            format!("{field} must be a UUID"),
        )
    })
}

/// A title as the human typed it, trimmed. Blank is refused: a session with
/// an empty name is a row nobody can find on the rail.
#[allow(clippy::result_large_err)]
fn title_field(id: &serde_json::Value, raw: &str) -> Result<String, JsonRpcResponse> {
    let title = raw.trim();
    if title.is_empty() {
        return Err(JsonRpcResponse::error(
            id.clone(),
            error_codes::INVALID_PARAMS,
            "title must not be blank".to_string(),
        ));
    }
    Ok(title.to_string())
}

/// Check the session exists before writing to it. A write on a missing id
/// would otherwise succeed against zero rows and tell the client nothing.
#[allow(clippy::result_large_err)]
async fn require_session(
    id: &serde_json::Value,
    sessions: &SessionService,
    session_id: Uuid,
) -> Result<(), JsonRpcResponse> {
    match sessions.get_session(session_id).await {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(JsonRpcResponse::error(
            id.clone(),
            error_codes::TASK_NOT_FOUND,
            format!("Session not found: {session_id}"),
        )),
        Err(e) => Err(JsonRpcResponse::error(
            id.clone(),
            error_codes::INTERNAL_ERROR,
            format!("Could not read session: {e:#}"),
        )),
    }
}

fn failed(id: serde_json::Value, what: &str, e: impl std::fmt::Display) -> JsonRpcResponse {
    JsonRpcResponse::error(
        id,
        error_codes::INTERNAL_ERROR,
        format!("Could not {what}: {e:#}"),
    )
}

/// `session/create`: open a new conversation on this crab.
///
/// The same row the TUI's new-session key writes: titled "New Chat" unless
/// the caller names it, on the provider and model the crab is running now
/// (a blank session that later answers with another model than the one the
/// rail showed is the drift this avoids), in the directory the crab was
/// launched from. The caller cannot pick the model or the directory: those
/// change what the crab runs and where, which is more than managing its
/// ledger.
pub async fn handle_create(
    id: serde_json::Value,
    params: serde_json::Value,
    agent_service: &AgentService,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    // `params` may be absent on the wire; serde reads that as `null`.
    let params = if params.is_null() {
        serde_json::json!({})
    } else {
        params
    };
    let p: CreateParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let title = p
        .title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| NEW_SESSION_TITLE.to_string());
    let working_directory = crate::utils::cwd::launch_cwd()
        .to_string_lossy()
        .to_string();

    let created = SessionService::new(service_context)
        .create_session_with_provider(
            Some(title),
            Some(agent_service.provider_name()),
            Some(agent_service.provider_model()),
            Some(working_directory),
        )
        .await;
    match created {
        Ok(session) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "sessionId": session.id.to_string(),
                "title": session.title.unwrap_or_default(),
            }),
        ),
        Err(e) => failed(id, "create session", e),
    }
}

/// `session/rename`: name a session, as `/rename` does. The name is the
/// human's, so no automatic retitle may overwrite it afterwards, and the row
/// keeps its place on the rail.
pub async fn handle_rename(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: RenameParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let title = match title_field(&id, &p.title) {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context);
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match sessions
        .update_session_title(session_id, Some(title.clone()))
        .await
    {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "sessionId": session_id.to_string(), "title": title }),
        ),
        Err(e) => failed(id, "rename session", e),
    }
}

/// `session/delete`: delete a conversation, as the TUI's `d` key does. The
/// messages and files go; the row is archived, not dropped, so the usage
/// ledger keeps its history.
pub async fn handle_delete(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: SessionParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context);
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match sessions.delete_session(session_id).await {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "sessionId": session_id.to_string(), "deleted": true }),
        ),
        Err(e) => failed(id, "delete session", e),
    }
}

/// `session/topic-create`: open a topic under a session and answer its id.
/// A parent that is itself a topic is refused by the ledger (topics nest one
/// level), and the refusal comes back as the error.
pub async fn handle_topic_create(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: TopicCreateParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let parent = match uuid_field(&id, "parentId", &p.parent_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let title = match title_field(&id, &p.title) {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context);
    // Checked first: the repository inserts the topic row before it links
    // it, so a missing parent would leave an orphan behind.
    if let Err(resp) = require_session(&id, &sessions, parent).await {
        return resp;
    }
    match sessions.create_topic(parent, &title).await {
        Ok(topic) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "sessionId": topic.to_string(),
                "parentId": parent.to_string(),
                "title": title,
            }),
        ),
        Err(e) => failed(id, "create topic", e),
    }
}

/// `session/topic-attach`: make an existing session a topic of another,
/// transcript untouched. A guard refusal answers `INVALID_PARAMS` with its
/// plain sentence, so the client can say why.
pub async fn handle_topic_attach(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: TopicAttachParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let child = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let parent = match uuid_field(&id, "parentId", &p.parent_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    match SessionService::new(service_context)
        .attach_topic(child, parent)
        .await
    {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "sessionId": child.to_string(),
                "parentId": parent.to_string(),
            }),
        ),
        Err(AttachTopicError::NotFound) => JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            format!("Session not found: {child} or {parent}"),
        ),
        Err(AttachTopicError::Db(e)) => failed(id, "attach topic", e),
        Err(refused) => {
            JsonRpcResponse::error(id, error_codes::INVALID_PARAMS, refused.to_string())
        }
    }
}

/// `session/topics-set`: turn topics on or off for one session. Only the
/// flag moves; folding existing topics home is `session/topics-merge`.
pub async fn handle_topics_set(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: TopicsSetParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context);
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match sessions.set_topics_enabled(session_id, p.enabled).await {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "sessionId": session_id.to_string(), "enabled": p.enabled }),
        ),
        Err(e) => failed(id, "set topics", e),
    }
}

/// `session/topics-merge`: fold every topic of a session back into it and
/// switch topics off, in one transaction. Answers how many came home.
pub async fn handle_topics_merge(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: SessionParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context);
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match sessions.merge_topics(session_id).await {
        Ok(merged) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "sessionId": session_id.to_string(), "merged": merged }),
        ),
        Err(e) => failed(id, "merge topics", e),
    }
}

/// `session/move`: put a session under another parent, or back at the top
/// level with `parentId: null` (#3376). Unlike `session/topic-attach` a topic
/// of another group is taken out of it, which is what the rail's move means;
/// the guards that keep topics one level deep still refuse, with their plain
/// sentence as `INVALID_PARAMS`.
pub async fn handle_move(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: MoveParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let child = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let parent = match p.parent_id.as_deref() {
        None => None,
        Some(raw) => match uuid_field(&id, "parentId", raw) {
            Ok(u) => Some(u),
            Err(resp) => return resp,
        },
    };
    let sessions = SessionService::new(service_context);
    // Checked first: a move to the top level is a plain UPDATE, which would
    // succeed against zero rows and answer a missing id as moved.
    if let Err(resp) = require_session(&id, &sessions, child).await {
        return resp;
    }
    match sessions.move_topic(child, parent).await {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "sessionId": child.to_string(),
                "parentId": parent.map(|p| p.to_string()),
            }),
        ),
        Err(AttachTopicError::NotFound) => JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            format!(
                "Session not found: {}",
                parent.map_or_else(|| child.to_string(), |p| p.to_string())
            ),
        ),
        Err(AttachTopicError::Db(e)) => failed(id, "move session", e),
        Err(refused) => {
            JsonRpcResponse::error(id, error_codes::INVALID_PARAMS, refused.to_string())
        }
    }
}

/// An icon value a peer may store, or the `INVALID_PARAMS` answer that says
/// why not. An `img:` value must name a bare file in this host's store: the
/// host reads those files back out for `session/topics`, so a value that
/// walks out of the store is refused before it is ever written, by the same
/// rule the paint and the read use ([`crate::ui_core::icon_store`]).
#[allow(clippy::result_large_err)]
fn icon_field(id: &serde_json::Value, raw: &str) -> Result<String, JsonRpcResponse> {
    let refuse = |why: &str| {
        JsonRpcResponse::error(id.clone(), error_codes::INVALID_PARAMS, why.to_string())
    };
    let icon = raw.trim();
    if icon.is_empty() {
        return Err(refuse("icon must not be blank; send null to clear it"));
    }
    if icon.len() > ICON_MAX_BYTES {
        return Err(refuse("icon is too long"));
    }
    // The shared rule refuses separators and `..`; a write also insists the
    // name is one plain path component, so a drive prefix (`C:x.png`) cannot
    // make the join leave the store on a host that reads it that way.
    if let Some(name) = icon.strip_prefix(crate::ui_core::icon_store::IMG_PREFIX)
        && (crate::ui_core::icon_store::stored_image_path(icon).is_none()
            || !matches!(
                std::path::Path::new(name).components().collect::<Vec<_>>()[..],
                [std::path::Component::Normal(_)]
            ))
    {
        return Err(refuse(
            "an img: icon must name a bare file in the icon store",
        ));
    }
    Ok(icon.to_string())
}

/// `session/icon`: set a session's icon, root or topic, or clear it with
/// `icon: null` (#3376). The same column the rename dialog's picker writes.
pub async fn handle_icon(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: IconParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let icon = match p.icon.as_deref() {
        None => None,
        Some(raw) => match icon_field(&id, raw) {
            Ok(icon) => Some(icon),
            Err(resp) => return resp,
        },
    };
    let sessions = SessionService::new(service_context);
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match sessions.set_session_icon(session_id, icon.as_deref()).await {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "sessionId": session_id.to_string(), "icon": icon }),
        ),
        Err(e) => failed(id, "set icon", e),
    }
}

/// `session/pin`: pin or unpin one session, the rail's Pin on a paired
/// window (#3409). The same `SessionService::set_favorite` the window's own
/// Pin runs, so the pin lands in the sidecar this host's rail and sessions
/// dialog read. A pin never touches the row itself: the session keeps its
/// place by recency.
pub async fn handle_pin(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: PinParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context);
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match sessions.set_favorite(session_id, p.pinned).await {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "sessionId": session_id.to_string(), "pinned": p.pinned }),
        ),
        Err(e) => failed(id, "pin session", e),
    }
}

/// `session/close`: close a topic, or reopen it with `closed: false`, the
/// chat menu's Close topic on a paired window (#3410). The same
/// `SessionService::set_closed` the window's own Close topic runs, so the
/// host's strip dims the topic and its send guard refuses new turns exactly as
/// a local close does.
pub async fn handle_close(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: CloseParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context);
    // Checked first: the write is a plain UPDATE, which would succeed against
    // zero rows and answer a missing id as closed.
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match sessions.set_closed(session_id, p.closed).await {
        Ok(()) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "sessionId": session_id.to_string(), "closed": p.closed }),
        ),
        Err(e) => failed(id, "close topic", e),
    }
}

/// `message/react`: toggle one picture on one of this host's rows, the row
/// menu's React on a paired window (#3367). Answers whether the reaction is
/// there afterwards, through the same `MessageService::toggle_reaction` the
/// window's own menu runs. A row that does not exist is `TASK_NOT_FOUND`, a
/// picture name that is no name is `INVALID_PARAMS`, and neither writes.
pub async fn handle_react(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: ReactParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let message_id = match uuid_field(&id, "messageId", &p.message_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    if crate::services::message::reaction_name(&p.emoji).is_none() {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            format!(
                "emoji must be a picture name of 1 to {} bytes",
                crate::services::message::REACTION_NAME_MAX
            ),
        );
    }
    match MessageService::new(service_context)
        .toggle_reaction(message_id, &p.emoji)
        .await
    {
        Ok(Some(reacted)) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "messageId": message_id.to_string(), "reacted": reacted }),
        ),
        Ok(None) => JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            format!("Message not found: {message_id}"),
        ),
        Err(e) => failed(id, "toggle the reaction", e),
    }
}

/// `session/truncate-after`: drop every row after `messageId` in
/// `sessionId`, the cut an edited message makes before its rewrite is sent
/// (#2826, #3367). The edited row stays. Answers how many rows went, through
/// the same `MessageService::truncate_after_message` the window's own switch
/// runs. A missing session, or a row that is not one of its own, is
/// `TASK_NOT_FOUND`, and nothing goes.
pub async fn handle_truncate_after(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: TruncateParams = match parse(&id, params) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let session_id = match uuid_field(&id, "sessionId", &p.session_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let message_id = match uuid_field(&id, "messageId", &p.message_id) {
        Ok(u) => u,
        Err(resp) => return resp,
    };
    let sessions = SessionService::new(service_context.clone());
    if let Err(resp) = require_session(&id, &sessions, session_id).await {
        return resp;
    }
    match MessageService::new(service_context)
        .truncate_after_message(session_id, message_id)
        .await
    {
        Ok(Some(deleted)) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "sessionId": session_id.to_string(),
                "messageId": message_id.to_string(),
                "deleted": deleted,
            }),
        ),
        Ok(None) => JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            format!("Message not found in session {session_id}: {message_id}"),
        ),
        Err(e) => failed(id, "truncate the session", e),
    }
}
