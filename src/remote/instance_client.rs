//! Client half of the instance rail: talk to another crab's A2A gateway.
//!
//! Three questions, three calls:
//!
//! - is it alive? `GET /a2a/health` (public, so a keyless remote still answers)
//! - what is it working on? `session/list` (this build) or `tasks/list` (a
//!   gateway that has tasks but no ledger listing yet)
//! - what does that conversation say? `session/transcript`
//!
//! Everything here is a thin shell over one JSON-RPC POST. The parsers are
//! pure and take a `serde_json::Value`, so the wire shapes are testable
//! without a socket, and a shape change fails a test instead of painting an
//! empty rail.
//!
//! Failure is typed on purpose: a remote that does not know `session/list`
//! must be distinguishable from one that is down, because the first falls back
//! to `tasks/list` and the second shows an error card. `anyhow` alone would
//! collapse both into a string nobody can branch on.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::a2a::types::SESSION_ID_METADATA_KEY;

/// How long a health probe waits. The strip polls every few seconds; a dead
/// LAN address (laptop moved networks) must not hold the sweep.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a data call waits. Listing sessions is a SQLite read on the other
/// side; a few seconds is generous and still bounded.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(8);
/// How long an upload waits. The cost is the peer's bandwidth for a file the
/// sender already refused above 20 MiB, not the host's work, so the clock is
/// generous on purpose: a slow tailnet link must not drop a screenshot that
/// would have arrived in another few seconds (#3319).
pub const UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a screen's read waits (#3394). Mission Control and the usage
/// ledger aggregate the host's whole ledger, several queries deep, which a
/// long-lived crab takes longer than [`CALL_TIMEOUT`] to answer.
pub const SCREEN_TIMEOUT: Duration = Duration::from_secs(30);

/// Where one remote instance lives and how to authenticate to it.
#[derive(Debug, Clone)]
pub struct Target<'a> {
    pub base_url: &'a str,
    pub token: Option<&'a str>,
}

impl<'a> Target<'a> {
    pub fn new(base_url: &'a str, token: Option<&'a str>) -> Self {
        Self { base_url, token }
    }

    fn url(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }
}

/// Why a call failed, in the three shapes a caller branches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The remote answered `-32601`: it runs a build without this method.
    MethodNotFound,
    /// The credential was refused (expired, revoked, wrong scopes).
    Unauthorized,
    /// The remote answered `-32005`: the approval request an answer named is
    /// not waiting any more (answered, given up, or never this session's).
    NotPending,
    /// Anything else: transport, 5xx, a malformed body.
    Other,
}

/// A typed call failure. Downcast with `anyhow::Error::downcast_ref`.
#[derive(Debug, Clone)]
pub struct CallError {
    pub failure: Failure,
    pub message: String,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CallError {}

/// The failure kind behind an error, when it is one of ours.
pub fn failure_of(err: &anyhow::Error) -> Option<Failure> {
    err.downcast_ref::<CallError>().map(|e| e.failure)
}

fn call_error(failure: Failure, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(CallError {
        failure,
        message: message.into(),
    })
}

/// One remote conversation, as the rail paints it.
///
/// Every field here is a field `session/list` sends; see
/// `a2a::handler::sessions::handle_list_sessions` for the emitter. A field
/// added on one side and not the other is how the rail ends up painting 1970.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteSession {
    pub id: String,
    pub title: String,
    /// Unix seconds, the same clock the local rail sorts by.
    pub updated_at: i64,
    pub created_at: i64,
    pub model: Option<String>,
    /// The session this one hangs off as a topic, `None` for a top-level chat
    /// (#3393). A host on an older build sends no `parentId`, which reads as
    /// `None` and paints the rail flat, as it always did.
    #[serde(default)]
    pub parent_id: Option<String>,
    /// Whether the host's favorites sidecar holds this row (#3409). A host
    /// on an older build sends no `pinned`, which reads as unpinned, the
    /// state its rows were always drawn in.
    #[serde(default)]
    pub pinned: bool,
    /// The project the host files this row under, `None` for none (#3409).
    #[serde(default)]
    pub project_id: Option<String>,
}

/// One row of a remote conversation.
///
/// These are the same columns a local row carries, because the panel paints a
/// remote conversation with the local transcript painter: it decides what a
/// turn is, how reasoning folds, and what the card's footer prints, all from
/// the rows themselves. A row that arrives without them is a row the painter
/// can only draw as bare text, which is why the first remote panel read like a
/// different product (Daniel, 21 Nov 2026).
///
/// Every field past `created_at` is optional and defaults to absent: a host on
/// an older build sends none of them, and `None` here means exactly what it
/// means on a local row, nothing measured, nothing to draw.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RemoteMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub created_at: i64,
    /// The reasoning behind the answer, when the host kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// How many calls the turn made, counted the way the live card counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<i64>,
    /// How long the turn took, for the card's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<i64>,
    /// The conversation's context window at the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctx_window: Option<i64>,
    /// The turn's own output rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_per_sec: Option<f64>,
    /// Prompt tokens the model saw on the turn's final call. `TurnMetrics`
    /// reads this as the turn's ctx, so without it the footer has no budget to
    /// print even when the host measured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<i64>,
    /// Whether the agent took this user row between tool calls instead of it
    /// starting a turn. The transcript uses it to keep one busy period in one
    /// card; without it a remote answer that continued after a tool call is
    /// drawn as a separate turn, and the conversation reads differently from
    /// the same conversation locally.
    #[serde(default)]
    pub continuation: bool,
    /// The reactions the row carries on the host (#3367), as `(picture,
    /// count)` in the order they were first used. Empty on a row nobody
    /// reacted to and on every row from a host that predates the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<(String, usize)>,
}

/// One A2A task the remote is holding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteTask {
    pub id: String,
    pub state: String,
    pub context_id: Option<String>,
    pub updated_at: i64,
}

/// One detached command running on a paired crab (#3323).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteBackgroundTask {
    pub id: String,
    /// The conversation the task belongs to, on the far side.
    pub session: String,
    pub label: String,
    /// The command as the far side ran it, already redacted there.
    pub command: Option<String>,
    /// `detached`, `claude`, `task` or `survivor`: the same words the local
    /// card prints, so the window can use them as they are.
    pub tag: String,
    pub elapsed_secs: u64,
    /// The far side's path for the output file. The window does not open it.
    pub output: Option<String>,
    /// Whether the far side owns the task and can therefore stop it.
    pub cancellable: bool,
}

/// The tail of a remote task's output (#3323).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteTaskOutput {
    /// The host's path, named so a human can find the file there.
    pub path: String,
    /// The last screenful of output, scrubbed on the host.
    pub text: String,
}

/// A task's current answer, for the send flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSnapshot {
    pub id: String,
    pub state: String,
    /// Every text part in the task's artifacts plus its status message,
    /// joined. Empty while the task is still working.
    pub text: String,
}

impl TaskSnapshot {
    /// The task has stopped moving: no more polling.
    pub fn settled(&self) -> bool {
        matches!(
            self.state.as_str(),
            "completed" | "failed" | "canceled" | "rejected"
        )
    }
}

/// The JSON-RPC envelope. One shape, every method.
pub fn rpc_body(method: &str, params: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    })
}

/// The one runtime every remote call shares.
///
/// `reqwest` needs a Tokio reactor, and the window is on gpui's executor, so a
/// runtime has to exist for these calls. The window used to build one per
/// call; measured 21 Nov, the switch to another crab paid that setup on every
/// probe and every fetch, and it paid it again for the client each time.
///
/// The client itself is the process-wide one (`utils::http::shared()`, #2843):
/// one CA load, one pool. What is shared here is the reactor that pool belongs
/// to, because sockets cannot outlive the runtime that made them. Two worker
/// threads is enough: these are a health probe and a JSON-RPC POST, and a
/// deeper pool would only queue against SQLite reads on the other side.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("remote-client")
            .build()
            .expect("a runtime for remote calls")
    });
    &RUNTIME
}

/// Run one remote future to completion on the shared runtime.
///
/// This is the door a non-async caller uses (the window's background tasks).
/// It must not be called from inside another Tokio runtime: that panics, and
/// the panic names it. Everything in the window is on gpui's executor, so the
/// rule holds there by construction.
pub fn block_on<T, F>(call: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    runtime().block_on(call)
}

/// `GET /a2a/health`, timed. `Ok(ms)` when it answered 2xx.
pub async fn probe(target: &Target<'_>) -> Result<u64> {
    let client = crate::utils::http::shared();
    let mut req = client.get(target.url("/a2a/health")).timeout(PROBE_TIMEOUT);
    if let Some(token) = target.token {
        req = req.bearer_auth(token);
    }
    let started = Instant::now();
    let resp = req.send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("health answered HTTP {}", resp.status());
    }
    Ok(started.elapsed().as_millis() as u64)
}

/// One JSON-RPC call, result unwrapped. Error codes become [`Failure`]s.
pub async fn call(
    target: &Target<'_>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    call_with_timeout(target, method, params, CALL_TIMEOUT).await
}

/// [`call`] with the clock named by the caller.
///
/// [`CALL_TIMEOUT`] is eight seconds: right for a question whose answer is a
/// list, wrong for one that carries a file, where the time spent is the peer's
/// upload bandwidth rather than the host's thinking (#3319).
pub async fn call_with_timeout(
    target: &Target<'_>,
    method: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value> {
    let client = crate::utils::http::shared();
    let mut req = client
        .post(target.url("/a2a/v1"))
        .timeout(timeout)
        .json(&rpc_body(method, params));
    if let Some(token) = target.token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await?;
    let status = resp.status();
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err(call_error(
            Failure::Unauthorized,
            format!("credential refused (HTTP {})", status.as_u16()),
        ));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| call_error(Failure::Other, format!("malformed response: {e}")))?;
    if let Some(err) = body.get("error") {
        let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        let message = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("remote error");
        // -32601 is JSON-RPC MethodNotFound; the gateway's own table agrees
        // (`error_codes::METHOD_NOT_FOUND`).
        // -32004 is `error_codes::INSUFFICIENT_SCOPE`: the gateway answers a
        // credential without the method's scope with HTTP 200 and this code,
        // not with a 403, so it is the pairing's refusal too.
        // -32005 is `error_codes::APPROVAL_NOT_PENDING`: the request an
        // approval answer named no longer waits (#3249).
        let failure = match code {
            -32601 => Failure::MethodNotFound,
            -32004 => Failure::Unauthorized,
            -32005 => Failure::NotPending,
            _ => Failure::Other,
        };
        return Err(call_error(failure, message.to_string()));
    }
    body.get("result")
        .cloned()
        .ok_or_else(|| call_error(Failure::Other, "response carried no result"))
}

/// The remote's conversations, newest first, as it reports them.
pub async fn list_sessions(target: &Target<'_>, limit: usize) -> Result<Vec<RemoteSession>> {
    let result = call(
        target,
        "session/list",
        serde_json::json!({ "limit": limit }),
    )
    .await?;
    parse_sessions(&result)
}

/// One remote conversation: its title, the A2A context it is bound to, and its
/// rows.
///
/// `context_id` is not decoration. `message/send` maps a task onto a session
/// through the context, so a send that omits it opens a new context, and a new
/// context is a new session on the far side: the reply lands in a conversation
/// the panel is not showing, which is exactly what "could not send the
/// message" looked like from the owner's chair (#3133).
#[derive(Debug, Clone, Default)]
pub struct RemoteTranscript {
    pub title: String,
    pub context_id: Option<String>,
    pub messages: Vec<RemoteMessage>,
}

/// One remote conversation's rows.
pub async fn transcript(
    target: &Target<'_>,
    session_id: &str,
    limit: usize,
) -> Result<RemoteTranscript> {
    let result = call(
        target,
        "session/transcript",
        serde_json::json!({ "sessionId": session_id, "limit": limit }),
    )
    .await?;
    parse_transcript(&result)
}

/// The remote's A2A tasks: the level-1 view of a crab whose build has no
/// `session/list`.
pub async fn list_tasks(target: &Target<'_>, limit: usize) -> Result<Vec<RemoteTask>> {
    let result = call(target, "tasks/list", serde_json::json!({ "limit": limit })).await?;
    parse_tasks(&result)
}

/// What the remote crab is running right now (#3323).
///
/// The roster, not the A2A turns: `tasks/list` answers with the conversations
/// the far side is answering, this answers with the detached COMMANDS it is
/// running, which is what a strip, a card and a rail want to show. Without a
/// session the answer is every conversation's roster, which is what the rail
/// wants; with one, only that conversation's.
pub async fn running_tasks(
    target: &Target<'_>,
    session: Option<&str>,
) -> Result<Vec<RemoteBackgroundTask>> {
    let params = match session {
        Some(session) => serde_json::json!({ "session": session }),
        None => serde_json::json!({}),
    };
    let result = call(target, "tasks/running", params).await?;
    parse_running_tasks(&result)
}

/// The tail of one remote task's output, scrubbed on the host (#3323).
///
/// The path is the HOST's: the window names it and never opens it, because
/// the file lives on the other machine. The text is what the command printed,
/// read and scrubbed there.
pub async fn task_output(
    target: &Target<'_>,
    session: &str,
    task: &str,
) -> Result<RemoteTaskOutput> {
    let result = call(
        target,
        "tasks/output",
        serde_json::json!({ "session": session, "task": task }),
    )
    .await?;
    parse_task_output(&result)
}

/// Start a task on the remote. Returns its id and the context it landed in;
/// the caller polls [`task`].
///
/// `context_id` is the conversation the task belongs to. Passing it is what
/// keeps a reply inside the session the panel is reading; omitting it makes the
/// host mint a context, and therefore a session, of its own (#3133). The answer
/// carries the context back so a client that had none (a session started on the
/// far side by hand) can adopt the one the host chose instead of forking again
/// on the next send.
///
/// `session_id` is the session on screen. It travels only when there is no
/// context: a session born on the host has none, and without the id the host
/// would open a new session for the send instead of binding a context to the
/// one the panel shows (#3375).
pub async fn send(
    target: &Target<'_>,
    text: &str,
    context_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<SentTask> {
    let params = send_params(text, context_id, session_id);
    let result = call(target, "message/send", params).await?;
    let id = result
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| call_error(Failure::Other, "send returned no task id"))?;
    Ok(SentTask {
        id,
        context_id: result
            .get("contextId")
            .and_then(|v| v.as_str())
            .map(str::to_string),
    })
}

/// What `message/send` answered: the task, and the conversation it joined.
#[derive(Debug, Clone)]
pub struct SentTask {
    pub id: String,
    pub context_id: Option<String>,
}

/// The `message/send` body, built where a test can read it.
///
/// The context is the whole reason this is its own function: it is the one
/// field that decides whether the message joins the conversation on screen or
/// opens a new one, and it is easy to drop without noticing, because a send
/// without it still succeeds (#3133).
///
/// The session id goes in message metadata only when there is no context
/// (#3375). A known context already decides the session on the host, and the
/// id must never be the thing that moves a bound conversation.
fn send_params(
    text: &str,
    context_id: Option<&str>,
    session_id: Option<&str>,
) -> serde_json::Value {
    let mut message = serde_json::json!({
        "role": "user",
        "parts": [{ "text": text }],
    });
    match (context_id, session_id) {
        (Some(ctx), _) => {
            message["contextId"] = serde_json::Value::String(ctx.to_string());
        }
        (None, Some(sid)) => {
            let mut metadata = serde_json::Map::new();
            metadata.insert(SESSION_ID_METADATA_KEY.to_string(), sid.into());
            message["metadata"] = serde_json::Value::Object(metadata);
        }
        (None, None) => {}
    }
    serde_json::json!({ "message": message })
}

/// Poll one task's state and answer.
pub async fn task(target: &Target<'_>, task_id: &str) -> Result<TaskSnapshot> {
    let result = call(target, "tasks/get", serde_json::json!({ "id": task_id })).await?;
    Ok(parse_task(&result))
}

/// Stop a task the remote is running: `tasks/cancel`.
///
/// The turn unwinds on the far side and the task settles as `canceled`; the
/// session keeps whatever the turn had written before the stop.
pub async fn cancel_task(target: &Target<'_>, task_id: &str) -> Result<()> {
    call(target, "tasks/cancel", serde_json::json!({ "id": task_id })).await?;
    Ok(())
}

// ─── Session writes, `a2a:manage` on the far side but for create ─────────
//
// The host serves these in `a2a::handler::session_writes` with camelCase
// params. `session/create` rides `a2a:send` (#3396); the rest need `manage`.
// A token without the scope is refused with `INSUFFICIENT_SCOPE` (-32004), which `call` turns
// into `Failure::Unauthorized`, so a caller can say "this pairing may only
// read" instead of showing a transport error.

/// `session/create`: a new conversation on the remote, titled `title` or the
/// host's default. Answers the new session's id.
pub async fn create_session(target: &Target<'_>, title: Option<&str>) -> Result<String> {
    let params = match title {
        Some(title) => serde_json::json!({ "title": title }),
        None => serde_json::json!({}),
    };
    let result = call(target, "session/create", params).await?;
    session_id_of(&result, "session/create")
}

/// `session/rename`: name a remote session as the human typed it.
pub async fn rename_session(target: &Target<'_>, session_id: &str, title: &str) -> Result<()> {
    call(
        target,
        "session/rename",
        serde_json::json!({ "sessionId": session_id, "title": title }),
    )
    .await?;
    Ok(())
}

/// `session/delete`: delete a remote session.
pub async fn delete_session(target: &Target<'_>, session_id: &str) -> Result<()> {
    call(
        target,
        "session/delete",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await?;
    Ok(())
}

/// `session/topic-create`: open a topic under `parent_id`. Answers its id.
pub async fn create_topic(target: &Target<'_>, parent_id: &str, title: &str) -> Result<String> {
    let result = call(
        target,
        "session/topic-create",
        serde_json::json!({ "parentId": parent_id, "title": title }),
    )
    .await?;
    session_id_of(&result, "session/topic-create")
}

/// `session/topic-attach`: make `session_id` a topic of `parent_id`.
pub async fn attach_topic(target: &Target<'_>, session_id: &str, parent_id: &str) -> Result<()> {
    call(
        target,
        "session/topic-attach",
        serde_json::json!({ "sessionId": session_id, "parentId": parent_id }),
    )
    .await?;
    Ok(())
}

/// `session/topics-set`: switch topics on or off for one session.
pub async fn set_topics(target: &Target<'_>, session_id: &str, enabled: bool) -> Result<()> {
    call(
        target,
        "session/topics-set",
        serde_json::json!({ "sessionId": session_id, "enabled": enabled }),
    )
    .await?;
    Ok(())
}

/// `session/topics-merge`: fold every topic of `session_id` back into it.
/// Answers how many came home.
pub async fn merge_topics(target: &Target<'_>, session_id: &str) -> Result<usize> {
    let result = call(
        target,
        "session/topics-merge",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await?;
    let merged = result
        .get("merged")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| call_error(Failure::Other, "session/topics-merge carried no count"))?;
    Ok(usize::try_from(merged).unwrap_or(usize::MAX))
}

/// `session/move`: put `session_id` under `parent_id`, out of whatever family
/// it sat in, or back at the top level with `None` (#3376).
pub async fn move_session(
    target: &Target<'_>,
    session_id: &str,
    parent_id: Option<&str>,
) -> Result<()> {
    call(
        target,
        "session/move",
        serde_json::json!({ "sessionId": session_id, "parentId": parent_id }),
    )
    .await?;
    Ok(())
}

/// `message/react`: toggle one picture on one of the host's rows (#3367).
/// Answers whether the reaction is there afterwards. `a2a:send` on the far
/// side: a reaction is the reader's own mark on a row, and it destroys
/// nothing.
pub async fn react(target: &Target<'_>, message_id: &str, emoji: &str) -> Result<bool> {
    let result = call(
        target,
        "message/react",
        serde_json::json!({ "messageId": message_id, "emoji": emoji }),
    )
    .await?;
    result
        .get("reacted")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| call_error(Failure::Other, "message/react carried no answer"))
}

/// `session/truncate-after`: drop every row after `message_id` in
/// `session_id` on the host, the pencil's cut (#3367). Answers how many rows
/// went. `a2a:manage` on the far side: it deletes the host's answers.
pub async fn truncate_after(
    target: &Target<'_>,
    session_id: &str,
    message_id: &str,
) -> Result<usize> {
    let result = call(
        target,
        "session/truncate-after",
        serde_json::json!({ "sessionId": session_id, "messageId": message_id }),
    )
    .await?;
    let deleted = result
        .get("deleted")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| call_error(Failure::Other, "session/truncate-after carried no count"))?;
    Ok(usize::try_from(deleted).unwrap_or(usize::MAX))
}

/// `session/icon`: set a remote session's icon, or clear it with `None`
/// (#3376). An `img:` value names a file in the HOST's store, so only a name
/// that already lives there means anything.
pub async fn set_icon(target: &Target<'_>, session_id: &str, icon: Option<&str>) -> Result<()> {
    call(
        target,
        "session/icon",
        serde_json::json!({ "sessionId": session_id, "icon": icon }),
    )
    .await?;
    Ok(())
}

/// `session/pin`: pin or unpin one of the host's sessions in its favorites
/// sidecar, the rail's Pin (#3409). `a2a:manage` on the far side.
pub async fn set_pin(target: &Target<'_>, session_id: &str, pinned: bool) -> Result<()> {
    call(
        target,
        "session/pin",
        serde_json::json!({ "sessionId": session_id, "pinned": pinned }),
    )
    .await?;
    Ok(())
}

/// `session/close`: close one of the host's topics, or reopen it, the chat
/// menu's Close topic (#3410). `a2a:manage` on the far side.
pub async fn set_closed(target: &Target<'_>, session_id: &str, closed: bool) -> Result<()> {
    call(
        target,
        "session/close",
        serde_json::json!({ "sessionId": session_id, "closed": closed }),
    )
    .await?;
    Ok(())
}

/// `session/topic-info`: one of the host's sessions as its info panel shows
/// it, read by the host's own reader (#3410). `None` for a session the host
/// does not have. `a2a:read`.
pub async fn topic_info(
    target: &Target<'_>,
    session: uuid::Uuid,
) -> Result<Option<crate::services::session::TopicInfo>> {
    let params = serde_json::json!({ "sessionId": session.to_string() });
    let result = call(target, "session/topic-info", params).await?;
    screen_field(result, "info", "session/topic-info")
}

/// `session/approval-answer`: answer the tool a remote turn waits on
/// (#3249). `a2a:manage` on the far side, like the session writes: a yes runs
/// a tool on that crab. A request that no longer waits answers
/// [`Failure::NotPending`]; a token without `manage` answers
/// [`Failure::Unauthorized`].
pub async fn answer_approval(
    target: &Target<'_>,
    session_id: uuid::Uuid,
    request_id: uuid::Uuid,
    decision: crate::services::remote_approval::Decision,
) -> Result<()> {
    call(
        target,
        "session/approval-answer",
        serde_json::json!({
            "sessionId": session_id,
            "requestId": request_id,
            "decision": decision,
        }),
    )
    .await?;
    Ok(())
}

/// The `sessionId` a write answered with.
fn session_id_of(result: &serde_json::Value, method: &str) -> Result<String> {
    result
        .get("sessionId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| call_error(Failure::Other, format!("{method} carried no sessionId")))
}

// ─── Live events: `GET /gui/events/ws`, falling back to SSE ──────────────

/// One session's live events, read off the remote while this value lives.
///
/// The reader runs on the shared runtime and hands every [`Event`] over a
/// plain channel, so a window drains it from its own thread without a
/// reactor. Dropping the watch closes the connection: the stop sender goes
/// with it and the reader's select ends on that.
///
/// The WebSocket route is tried first because a Cloudflare quick tunnel
/// buffers an SSE body until the response ends, which is a stream that
/// shows nothing until the turn is over. SSE is the fallback for a host
/// whose socket handshake fails (an older build, a proxy that strips the
/// upgrade).
pub struct EventWatch {
    session_id: uuid::Uuid,
    events: std::sync::mpsc::Receiver<crate::remote::events::Event>,
    _stop: tokio::sync::oneshot::Sender<()>,
}

impl EventWatch {
    /// The session this watch reads.
    pub fn session_id(&self) -> uuid::Uuid {
        self.session_id
    }

    /// Every event that arrived since the last drain, oldest first, and
    /// whether the stream is still open. A closed stream stays closed: the
    /// caller opens a new watch when it still wants the session.
    pub fn drain(&self) -> (Vec<crate::remote::events::Event>, bool) {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(event) => out.push(event),
                Err(std::sync::mpsc::TryRecvError::Empty) => return (out, true),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return (out, false),
            }
        }
    }
}

/// Open a watch on one remote session's live events.
pub fn watch_events(base_url: &str, token: Option<&str>, session_id: uuid::Uuid) -> EventWatch {
    let (tx, rx) = std::sync::mpsc::channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let base_url = base_url.trim_end_matches('/').to_string();
    let token = token.map(str::to_string);
    runtime().spawn(async move {
        tokio::select! {
            _ = stopped => {}
            _ = pump_events(base_url, token, session_id, tx) => {}
        }
    });
    EventWatch {
        session_id,
        events: rx,
        _stop: stop,
    }
}

/// The events route for one session, on `base_url`.
pub fn events_url(base_url: &str, route: &str, session_id: uuid::Uuid) -> String {
    format!(
        "{}/{}?session={session_id}",
        base_url.trim_end_matches('/'),
        route.trim_start_matches('/')
    )
}

/// `http(s)://` as `ws(s)://`. Anything else is left as it is and fails the
/// handshake, which sends the watch to SSE.
pub fn websocket_base(base_url: &str) -> String {
    if let Some(rest) = base_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base_url.to_string()
    }
}

/// One SSE line as an event: `data: {json}` and nothing else. Keep-alive
/// comments, blank separators and `event:` lines answer `None`.
pub fn parse_sse_line(line: &str) -> Option<crate::remote::events::Event> {
    let data = line.trim_end_matches(['\r', '\n']).strip_prefix("data:")?;
    serde_json::from_str(data.trim_start()).ok()
}

/// Whether an SSE line carries data, decodable or not.
pub fn is_sse_data(line: &str) -> bool {
    line.trim_start().starts_with("data:")
}

async fn pump_events(
    base_url: String,
    token: Option<String>,
    session_id: uuid::Uuid,
    tx: std::sync::mpsc::Sender<crate::remote::events::Event>,
) {
    // The socket client is the crate the Slack connector already brings, and
    // the TLS provider the window installs is gated on the same feature; a
    // build without it reads the SSE route only.
    #[cfg(feature = "slack")]
    match pump_socket(&base_url, token.as_deref(), session_id, &tx).await {
        // The socket opened; whatever ended it, SSE would not do better.
        Ok(()) => return,
        Err(e) => tracing::debug!("gui/events/ws: {e:#}; falling back to SSE"),
    }
    if let Err(e) = pump_sse(&base_url, token.as_deref(), session_id, &tx).await {
        tracing::info!("gui/events: {e:#}");
    }
}

/// Read the WebSocket route until it closes. `Err` only when the handshake
/// itself failed, which is the one case the SSE fallback is for.
#[cfg(feature = "slack")]
async fn pump_socket(
    base_url: &str,
    token: Option<&str>,
    session_id: uuid::Uuid,
    tx: &std::sync::mpsc::Sender<crate::remote::events::Event>,
) -> Result<()> {
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::HeaderValue;

    let url = events_url(&websocket_base(base_url), "gui/events/ws", session_id);
    let mut request = url.into_client_request()?;
    if let Some(token) = token {
        request.headers_mut().insert(
            "Authorization",
            HeaderValue::from_str(&format!("Bearer {token}"))?,
        );
    }
    let (mut socket, _) =
        tokio::time::timeout(CALL_TIMEOUT, tokio_tungstenite::connect_async(request)).await??;
    while let Some(frame) = socket.next().await {
        match frame {
            Ok(Message::Text(text)) => {
                match serde_json::from_str::<crate::remote::events::Event>(text.as_str()) {
                    Ok(event) => {
                        if tx.send(event).is_err() {
                            break;
                        }
                    }
                    Err(e) => tracing::warn!("gui/events/ws: a frame did not decode: {e}"),
                }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            // The crab writes every event as a text frame; a binary one is
            // not an event this client can read, and it says so (#3251).
            Ok(Message::Binary(bytes)) => tracing::warn!(
                "gui/events/ws: a {}-byte binary frame is not an event; not shown",
                bytes.len()
            ),
            // Ping, pong and raw frames are the socket's own keep-alive.
            Ok(_) => {}
        }
    }
    Ok(())
}

/// Read the SSE route until it ends.
async fn pump_sse(
    base_url: &str,
    token: Option<&str>,
    session_id: uuid::Uuid,
    tx: &std::sync::mpsc::Sender<crate::remote::events::Event>,
) -> Result<()> {
    use futures::StreamExt;

    let client = crate::utils::http::shared();
    let mut req = client
        .get(events_url(base_url, "gui/events", session_id))
        .header("Accept", "text/event-stream");
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("events answered HTTP {}", resp.status());
    }
    let mut body = resp.bytes_stream();
    // Bytes, not text, until a line is whole: a chunk can end inside a
    // multi-byte character, and decoding it there would mangle the event.
    let mut pending: Vec<u8> = Vec::new();
    while let Some(chunk) = body.next().await {
        pending.extend_from_slice(&chunk?);
        while let Some(end) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            match parse_sse_line(&line) {
                Some(event) => {
                    if tx.send(event).is_err() {
                        return Ok(());
                    }
                }
                // A keep-alive comment or a blank separator carries nothing;
                // a data line that does not decode is an event lost, and the
                // log says so instead of the panel going quiet (#3251).
                None if is_sse_data(&line) => {
                    tracing::warn!("gui/events: a data line did not decode as an event; not shown")
                }
                None => {}
            }
        }
    }
    Ok(())
}

// ─── Pure parsers: the wire shapes, tested without a socket ──────────────
//
// These read what `a2a::handler::sessions` actually writes, not a sketch of it.
// The host emits snake_case keys and RFC 3339 timestamps, which is the same
// shape the rest of the A2A surface uses; a camelCase fixture here would pass
// while every stamp in the window read 1970, and did.

/// A wire timestamp as unix seconds.
///
/// RFC 3339 is what the host writes. A bare integer is accepted as well so a
/// fixture, or an older peer, cannot silently become the epoch.
fn unix_seconds(value: Option<&serde_json::Value>) -> i64 {
    let Some(value) = value else {
        return 0;
    };
    if let Some(n) = value.as_i64() {
        return n;
    }
    value
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.timestamp())
        .unwrap_or(0)
}

/// A number the host may or may not have measured. `None` covers both "the
/// host is older and does not send this" and "the row measured nothing", which
/// the painter draws the same way: no segment.
fn opt_i64(value: Option<&serde_json::Value>) -> Option<i64> {
    value.and_then(|v| v.as_i64())
}

/// The same for a rate, which `tokens_per_sec` stores as a float.
fn opt_f64(value: Option<&serde_json::Value>) -> Option<f64> {
    value.and_then(|v| v.as_f64())
}

/// A text column the host may not send. An empty string is not "measured and
/// empty" for reasoning: a host that kept no reasoning sends nothing, so `""`
/// is treated as absent rather than as a fold header with no body.
fn opt_text(value: Option<&serde_json::Value>) -> Option<String> {
    value
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// One session's facts on the crab that owns it (#3313): where it works, the
/// branch checked out there, the context window its model was built for, and
/// the pair answering it.
///
/// Every field is the HOST's measurement. A window that reads them from its own
/// bridge names this machine, which is the bug the rail's footer had.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteFacts {
    pub working_directory: String,
    pub branch: Option<String>,
    pub context_window: Option<u32>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub token_count: Option<u64>,
}

impl RemoteFacts {
    /// Nothing measured, as a host on an older build answers.
    pub fn unknown() -> Self {
        Self::default()
    }
}

/// One session's facts, read from the crab that owns it.
pub async fn facts(target: &Target<'_>, session_id: &str) -> Result<RemoteFacts> {
    let result = call(
        target,
        "session/facts",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await?;
    parse_facts(&result)
}

pub fn parse_facts(value: &serde_json::Value) -> Result<RemoteFacts> {
    let working_directory = value
        .get("workingDirectory")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok(RemoteFacts {
        working_directory,
        branch: value
            .get("branch")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        context_window: value
            .get("contextWindow")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32),
        provider: value
            .get("provider")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        model: value
            .get("model")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        token_count: value.get("tokenCount").and_then(|v| v.as_u64()),
    })
}

/// The settings a peer's desktop table may paint, as a flat
/// `{section: {key: value}}` object (#3310). The host limits the set itself;
/// the client paints whatever arrives.
pub type RemoteSettings = serde_json::Map<String, serde_json::Value>;

/// Read the host's visible settings.
pub async fn config_get(target: &Target<'_>) -> Result<RemoteSettings> {
    let result = call(target, "config/get", serde_json::json!({})).await?;
    parse_config_get(&result)
}

pub fn parse_config_get(value: &serde_json::Value) -> Result<RemoteSettings> {
    value
        .get("config")
        .and_then(|v| v.as_object())
        .cloned()
        .ok_or_else(|| call_error(Failure::Other, "config/get carried no config object"))
}

/// Write one visible key. `string_mode` forces a TOML string (choice rows);
/// otherwise the host infers the type the way the local modal's typed input
/// does. Returns the value the file now holds, so the caller paints the
/// host's answer, never its own guess.
pub async fn config_set(
    target: &Target<'_>,
    section: &str,
    key: &str,
    value: &str,
    string_mode: bool,
) -> Result<serde_json::Value> {
    let result = call(
        target,
        "config/set",
        serde_json::json!({
            "section": section,
            "key": key,
            "value": value,
            "mode": if string_mode { Some("string") } else { None },
        }),
    )
    .await?;
    Ok(result
        .get("value")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// Remove one visible key so a default can be restored. Returns the value the
/// file now holds (`null` once removed).
pub async fn config_remove(
    target: &Target<'_>,
    section: &str,
    key: &str,
) -> Result<serde_json::Value> {
    let result = call(
        target,
        "config/remove",
        serde_json::json!({ "section": section, "key": key }),
    )
    .await?;
    Ok(result
        .get("value")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// One custom image icon's bytes as they crossed the wire (#3315). `stored`
/// is the original `img:` value the host stores, so the window can key its
/// picture cache on the same string the local path keys on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteIconImage {
    pub stored: String,
    pub data_base64: String,
}

/// The topic grouping a peer's rail organises by (#3315). The same four
/// stores the local loader fills, plus the image bytes a remote window
/// cannot read from its own disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteTopicState {
    pub topics: Vec<uuid::Uuid>,
    pub parents: Vec<(uuid::Uuid, uuid::Uuid)>,
    pub closed: Vec<uuid::Uuid>,
    pub icons: Vec<(uuid::Uuid, String)>,
    pub images: Vec<RemoteIconImage>,
}

/// The host's channel chip answer (#3316): which channels carry credentials
/// there, and who is serving them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteChannelStatus {
    pub channels: Vec<String>,
    pub ownership: crate::ui_core::channel_status::Ownership,
}

impl RemoteChannelStatus {
    /// The line the chip draws for this host, through the shared model so a
    /// paired crab's chip reads exactly like a local one.
    pub fn line(&self) -> Option<String> {
        let borrowed: Vec<&str> = self.channels.iter().map(String::as_str).collect();
        crate::ui_core::channel_status::status_line(&borrowed, &self.ownership)
    }
}

/// Read the host's channel chip state.
pub async fn channel_status(target: &Target<'_>) -> Result<RemoteChannelStatus> {
    let result = call(target, "channel/status", serde_json::json!({})).await?;
    parse_channel_status(&result)
}

/// `mission/snapshot`: the host's Mission Control, read by the host's own
/// loader and answered as the same struct the window paints (#3394).
/// `a2a:manage`: the panels carry crons, spend and RSI.
pub async fn mission_snapshot(
    target: &Target<'_>,
    window: crate::brain::mission_control::TimeWindow,
) -> Result<crate::brain::mission_control::snapshot::Snapshot> {
    let result = call_with_timeout(
        target,
        "mission/snapshot",
        serde_json::json!({ "window": window }),
        SCREEN_TIMEOUT,
    )
    .await?;
    screen_field(result, "snapshot", "mission/snapshot")
}

/// `mission/decide`: apply or reject one of the host's RSI proposals, run by
/// the host's own `decide` on its registry and files; answers the tool's
/// message (#3401). `a2a:manage`: an apply installs code on the host.
pub async fn mission_decide(
    target: &Target<'_>,
    id: &str,
    kind: crate::brain::mission_control::McInboxKind,
    decision: crate::brain::mission_control::decide::Decision,
) -> Result<String> {
    let result = call(
        target,
        "mission/decide",
        serde_json::json!({ "id": id, "kind": kind, "decision": decision }),
    )
    .await?;
    screen_field(result, "message", "mission/decide")
}

/// `usage/view`: the host's usage ledger for `period`, built by the host's
/// own loader and answered as the view the window paints (#3394).
/// `a2a:manage`: it is the host's spend.
pub async fn usage_view(
    target: &Target<'_>,
    period: crate::ui_core::usage::data::Period,
) -> Result<crate::ui_core::usage::view_model::UsageViewModel> {
    let result = call_with_timeout(
        target,
        "usage/view",
        serde_json::json!({ "period": period }),
        SCREEN_TIMEOUT,
    )
    .await?;
    screen_field(result, "view", "usage/view")
}

/// `skills/list`: the host's skills, read by the host's own loader and
/// answered as the rows the window's skills screen paints (#3399).
/// `a2a:read`: prompt templates, a look.
pub async fn skills_list(target: &Target<'_>) -> Result<Vec<crate::brain::skills::Skill>> {
    let result = call(target, "skills/list", serde_json::json!({})).await?;
    screen_field(result, "skills", "skills/list")
}

/// `projects/list` or `projects/update`: one organizer action run by the
/// host's own executor, answered as the snapshot the window paints (#3400).
/// A `Refresh` is the read; every other action is a write. Both are
/// `a2a:manage`.
pub async fn projects(
    target: &Target<'_>,
    action: &crate::services::project_screen::ProjectAction,
) -> Result<crate::services::project_screen::ProjectsData> {
    let (method, params) = match action {
        crate::services::project_screen::ProjectAction::Refresh { detail } => {
            ("projects/list", serde_json::json!({ "detail": detail }))
        }
        write => ("projects/update", serde_json::json!({ "action": write })),
    };
    let result = call_with_timeout(target, method, params, SCREEN_TIMEOUT).await?;
    screen_field(result, "projects", method)
}

/// `session/files`: the files one of the host's sessions tracked, listed by
/// the host's own reader, for the window's Files card (#3367). `a2a:read`.
pub async fn session_files(
    target: &Target<'_>,
    session: uuid::Uuid,
) -> Result<Vec<crate::services::session_files::TrackedFile>> {
    let params = serde_json::json!({ "session": session.to_string() });
    let result = call_with_timeout(target, "session/files", params, SCREEN_TIMEOUT).await?;
    screen_field(result, "files", "session/files")
}

/// One screen's payload out of a result object, as the type the screen reads.
fn screen_field<T: serde::de::DeserializeOwned>(
    mut result: serde_json::Value,
    field: &str,
    method: &str,
) -> Result<T> {
    let value = result
        .get_mut(field)
        .map(serde_json::Value::take)
        .ok_or_else(|| call_error(Failure::Other, format!("{method} carried no {field}")))?;
    serde_json::from_value(value).map_err(|e| {
        call_error(
            Failure::Other,
            format!("{method} answered a {field} this build cannot read: {e}"),
        )
    })
}

/// Hand one file to the host and get back the path IT wrote.
///
/// The sender reads the bytes (it has them: the marker came from its own disk),
/// base64s them, and gets the host's path back so the marker can be rewritten
/// before the message travels. A file over the ceiling is refused here, before
/// the encode, with the size named (#3319).
pub async fn upload_blob(
    target: &Target<'_>,
    name: &str,
    bytes: &[u8],
) -> Result<std::path::PathBuf> {
    use base64::Engine as _;
    if bytes.len() > crate::ui_core::attachments::MAX_UPLOAD_BYTES {
        anyhow::bail!(
            "{} is {} bytes; the wire carries {}",
            name,
            bytes.len(),
            crate::ui_core::attachments::MAX_UPLOAD_BYTES
        );
    }
    let params = serde_json::json!({
        "name": name,
        "contentBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
    });
    let result = call_with_timeout(target, "blob/upload", params, UPLOAD_TIMEOUT).await?;
    let path = result
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| call_error(Failure::Other, "blob/upload answered no path".to_string()))?;
    Ok(std::path::PathBuf::from(path))
}

/// Pull one file's bytes off the host (#3321).
///
/// The caller names a path the host itself wrote into a row (`blob/fetch`
/// refuses anything else), so this is the download half of `blob/upload`: the
/// window asks for exactly what the transcript already showed it.
pub async fn fetch_blob(
    target: &Target<'_>,
    session: uuid::Uuid,
    path: &str,
) -> Result<(u64, Vec<u8>)> {
    use base64::Engine as _;
    let params = serde_json::json!({ "session": session.to_string(), "path": path });
    let result = call_with_timeout(target, "blob/fetch", params, UPLOAD_TIMEOUT).await?;
    let encoded = result
        .get("contentBase64")
        .and_then(|v| v.as_str())
        .ok_or_else(|| call_error(Failure::Other, "blob/fetch answered no bytes".to_string()))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|e| {
            call_error(
                Failure::Other,
                format!("blob/fetch sent broken base64: {e}"),
            )
        })?;
    let size = result
        .get("size")
        .and_then(|v| v.as_u64())
        .unwrap_or(bytes.len() as u64);
    Ok((size, bytes))
}

/// The host's plan for one session (#3321), already parsed on that side.
///
/// `None` when the host has no plan (a session that never got one), which is
/// the strip's empty state rather than an error. The document arrives
/// normalized: the host ran it through the same loader its own window uses, so
/// the client only has to deserialize it.
pub async fn session_plan(
    target: &Target<'_>,
    session: uuid::Uuid,
) -> Result<Option<serde_json::Value>> {
    let params = serde_json::json!({ "session": session.to_string() });
    let result = call(target, "session/plan", params).await?;
    match result.get("plan") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(plan) => Ok(Some(plan.clone())),
    }
}

/// Ask the host to hear one take with its own chain (#3322).
///
/// The take is recorded on the window (the microphone is here) and the STT
/// chain is there (the keys are there). The answer carries both halves the
/// sender needs: the words, and the path the HOST wrote the clip to, so the
/// marker in the message names a file the crab can open.
pub async fn voice_transcribe(
    target: &Target<'_>,
    name: &str,
    bytes: &[u8],
) -> Result<(std::path::PathBuf, String)> {
    use base64::Engine as _;
    if bytes.len() > crate::ui_core::attachments::MAX_UPLOAD_BYTES {
        anyhow::bail!(
            "{} is {} bytes; the wire carries {}",
            name,
            bytes.len(),
            crate::ui_core::attachments::MAX_UPLOAD_BYTES
        );
    }
    let params = serde_json::json!({
        "name": name,
        "contentBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
    });
    let result = call_with_timeout(target, "voice/transcribe", params, UPLOAD_TIMEOUT).await?;
    let path = result.get("path").and_then(|v| v.as_str()).ok_or_else(|| {
        call_error(
            Failure::Other,
            "voice/transcribe answered no path".to_string(),
        )
    })?;
    let text = result.get("text").and_then(|v| v.as_str()).ok_or_else(|| {
        call_error(
            Failure::Other,
            "voice/transcribe answered no words".to_string(),
        )
    })?;
    Ok((std::path::PathBuf::from(path), text.to_string()))
}

/// Ask the host to read its own last answer aloud (#3322).
///
/// The host synthesizes with the voices it is configured with, appends the
/// clip to its own row (so the transcript keeps a player across restarts) and
/// hands the bytes back. The clip never travels as a path the window would
/// have to fetch afterwards: one call, one set of bytes, no second permission
/// question about a file the window just made the host create.
pub async fn voice_speak(
    target: &Target<'_>,
    session: uuid::Uuid,
) -> Result<(std::path::PathBuf, Vec<u8>)> {
    use base64::Engine as _;
    let params = serde_json::json!({ "session": session.to_string() });
    let result = call_with_timeout(target, "voice/speak", params, UPLOAD_TIMEOUT).await?;
    let path = result
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| call_error(Failure::Other, "voice/speak answered no path".to_string()))?;
    let encoded = result
        .get("contentBase64")
        .and_then(|v| v.as_str())
        .ok_or_else(|| call_error(Failure::Other, "voice/speak answered no bytes".to_string()))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|e| {
            call_error(
                Failure::Other,
                format!("voice/speak sent broken base64: {e}"),
            )
        })?;
    Ok((std::path::PathBuf::from(path), bytes))
}

/// A host that answers without the fields is a host with nothing configured,
/// which draws no chip: the honest fallback, not an error card.
pub fn parse_channel_status(value: &serde_json::Value) -> Result<RemoteChannelStatus> {
    let channels = value
        .get("channels")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let ownership = value
        .get("ownership")
        .and_then(|v| v.as_str())
        .map(crate::ui_core::channel_status::from_wire)
        .unwrap_or(crate::ui_core::channel_status::Ownership::Unowned);
    Ok(RemoteChannelStatus {
        channels,
        ownership,
    })
}

/// Read the host's topic grouping, closed set and icons.
pub async fn topic_state(target: &Target<'_>) -> Result<RemoteTopicState> {
    let result = call(target, "session/topics", serde_json::json!({})).await?;
    parse_topic_state(&result)
}

pub fn parse_topic_state(value: &serde_json::Value) -> Result<RemoteTopicState> {
    let ids = |field: &str| -> Vec<uuid::Uuid> {
        value
            .get(field)
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|v| v.as_str())
                    .filter_map(|s| uuid::Uuid::parse_str(s).ok())
                    .collect()
            })
            .unwrap_or_default()
    };
    let pairs = |field: &str, first: &str, second: &str| -> Vec<(uuid::Uuid, uuid::Uuid)> {
        value
            .get(field)
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        Some((
                            uuid::Uuid::parse_str(row.get(first)?.as_str()?).ok()?,
                            uuid::Uuid::parse_str(row.get(second)?.as_str()?).ok()?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let icons: Vec<(uuid::Uuid, String)> = value
        .get("icons")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some((
                        uuid::Uuid::parse_str(row.get("sessionId")?.as_str()?).ok()?,
                        row.get("icon")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let images: Vec<RemoteIconImage> = value
        .get("images")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(RemoteIconImage {
                        stored: row.get("stored")?.as_str()?.to_string(),
                        data_base64: row.get("dataBase64")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(RemoteTopicState {
        topics: ids("topics"),
        parents: pairs("parents", "topic", "parent"),
        closed: ids("closed"),
        icons,
        images,
    })
}

/// One rail card's preview line, exactly as the host's own preview builder
/// flattened it (#3335).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePreview {
    /// The session the line belongs to.
    pub session: uuid::Uuid,
    /// The rendered `You: …` / `Crabs: …` line the card draws under the title.
    pub preview: String,
}

/// Read the preview line for these rail rows from the host.
///
/// The ids come from the peer's own `session/list` answer, so they are the
/// host's rows; asking this machine's ledger for them is what left the cards
/// blank before the method existed (#3316). One call per rail refresh, never
/// one per card: the local read is batched for the same reason.
pub async fn session_previews(
    target: &Target<'_>,
    ids: &[uuid::Uuid],
) -> Result<Vec<RemotePreview>> {
    let params = serde_json::json!({
        "ids": ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
    });
    let result = call(target, "session/previews", params).await?;
    Ok(parse_previews(&result))
}

/// The pure half of [`session_previews`].
///
/// A row that does not parse is dropped, never fatal: one malformed entry must
/// not blank every other card on the rail, and a host that answers with no
/// `previews` array at all is a host whose rows simply have no line yet.
pub fn parse_previews(value: &serde_json::Value) -> Vec<RemotePreview> {
    value
        .get("previews")
        .and_then(|v| v.as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(RemotePreview {
                        session: uuid::Uuid::parse_str(row.get("sessionId")?.as_str()?).ok()?,
                        preview: row.get("preview")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One row of a peer's model catalogue (#3311). Shaped like the local
/// picker's row, so the window paints both from the same fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteModelRow {
    pub provider: String,
    pub provider_name: String,
    pub model: String,
    pub current: bool,
}

/// A peer's catalogue plus the pair answering the session it was asked for
/// (#3311).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteModels {
    pub provider: String,
    pub model: String,
    pub rows: Vec<RemoteModelRow>,
}

/// Read the host's catalogue. `session_id` only decides which row is marked
/// current; the list is the host's own.
pub async fn models_list(target: &Target<'_>, session_id: Option<&str>) -> Result<RemoteModels> {
    let params = match session_id {
        Some(session_id) => serde_json::json!({ "sessionId": session_id }),
        None => serde_json::json!({}),
    };
    let result = call(target, "models/list", params).await?;
    parse_models_list(&result)
}

pub fn parse_models_list(value: &serde_json::Value) -> Result<RemoteModels> {
    let list = value
        .get("rows")
        .and_then(|v| v.as_array())
        .ok_or_else(|| call_error(Failure::Other, "models/list carried no rows array"))?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    Ok(RemoteModels {
        provider: text("provider"),
        model: text("model"),
        rows: list
            .iter()
            .map(|row| RemoteModelRow {
                provider: row
                    .get("provider")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                provider_name: row
                    .get("providerName")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                model: row
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                current: row
                    .get("current")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
            })
            .collect(),
    })
}

/// Switch the host's session to one pair and answer what it reports now
/// (#3311). `all` is the picker's explicit all-sessions scope.
pub async fn models_switch(
    target: &Target<'_>,
    session_id: &str,
    provider: &str,
    model: &str,
    all: bool,
) -> Result<RemoteModels> {
    let result = call(
        target,
        "models/switch",
        serde_json::json!({
            "sessionId": session_id,
            "provider": provider,
            "model": model,
            "all": all,
        }),
    )
    .await?;
    Ok(RemoteModels {
        provider: result
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or(provider)
            .to_string(),
        model: result
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or(model)
            .to_string(),
        rows: Vec::new(),
    })
}

/// One provider's freshly fetched models, as the host answered them (#3311).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RemoteDiscovery {
    pub provider: String,
    pub provider_name: String,
    pub models: Vec<String>,
    pub error: Option<String>,
}

/// Ask the host to refresh its catalogue from its own providers, and answer
/// the rows plus what each provider said (#3311).
pub async fn models_discover(
    target: &Target<'_>,
    session_id: Option<&str>,
) -> Result<(RemoteModels, Vec<RemoteDiscovery>)> {
    let params = match session_id {
        Some(session_id) => serde_json::json!({ "sessionId": session_id }),
        None => serde_json::json!({}),
    };
    let result = call(target, "models/discover", params).await?;
    let models = parse_models_list(&result)?;
    let discovered = result
        .get("discovered")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .map(|entry| RemoteDiscovery {
                    provider: entry
                        .get("provider")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    provider_name: entry
                        .get("providerName")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    models: entry
                        .get("models")
                        .and_then(|v| v.as_array())
                        .map(|models| {
                            models
                                .iter()
                                .filter_map(|m| m.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                    error: entry
                        .get("error")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((models, discovered))
}

/// One subdirectory of a peer's tree (#3312). `path` is the host's spelling:
/// it is carried as text and never resolved on this side, because the two
/// machines may not agree on what a path looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteDirEntry {
    pub name: String,
    pub path: String,
}

/// A directory read on the host, plus whether it has a level above it
/// (#3312). The picker paints its `..` row from `parent` rather than from a
/// path suffix: how a host spells its own parent is the host's business.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteDirectory {
    pub dir: String,
    pub parent: bool,
    pub entries: Vec<RemoteDirEntry>,
}

/// Read a directory on the host. `dir` empty means "seed from the session",
/// which is what the picker does when it opens on a conversation.
pub async fn cwd_list(
    target: &Target<'_>,
    dir: Option<&str>,
    show_hidden: bool,
    session_id: Option<&str>,
) -> Result<RemoteDirectory> {
    let mut params = serde_json::json!({ "showHidden": show_hidden });
    if let Some(dir) = dir.filter(|dir| !dir.is_empty()) {
        params["dir"] = serde_json::json!(dir);
    }
    if let Some(session_id) = session_id {
        params["sessionId"] = serde_json::json!(session_id);
    }
    let result = call(target, "cwd/list", params).await?;
    parse_cwd_list(&result)
}

pub fn parse_cwd_list(value: &serde_json::Value) -> Result<RemoteDirectory> {
    let list = value
        .get("entries")
        .and_then(|v| v.as_array())
        .ok_or_else(|| call_error(Failure::Other, "cwd/list carried no entries array"))?;
    Ok(RemoteDirectory {
        dir: value
            .get("dir")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        parent: value
            .get("parent")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        entries: list
            .iter()
            .map(|entry| RemoteDirEntry {
                name: entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                path: entry
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect(),
    })
}

/// Move one session's working directory on the host, and answer the path the
/// host settled on (#3312).
pub async fn cwd_set(target: &Target<'_>, session_id: &str, path: &str) -> Result<String> {
    let result = call(
        target,
        "cwd/set",
        serde_json::json!({ "sessionId": session_id, "path": path }),
    )
    .await?;
    Ok(result
        .get("workingDirectory")
        .and_then(|v| v.as_str())
        .unwrap_or(path)
        .to_string())
}

pub fn parse_sessions(value: &serde_json::Value) -> Result<Vec<RemoteSession>> {
    let list = value
        .get("sessions")
        .and_then(|v| v.as_array())
        .ok_or_else(|| call_error(Failure::Other, "session/list carried no sessions array"))?;
    Ok(list
        .iter()
        .map(|s| RemoteSession {
            id: s
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            title: s
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("untitled")
                .to_string(),
            updated_at: unix_seconds(s.get("updatedAt")),
            created_at: unix_seconds(s.get("createdAt")),
            model: s.get("model").and_then(|v| v.as_str()).map(str::to_string),
            parent_id: s
                .get("parentId")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            pinned: s.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false),
            project_id: s
                .get("projectId")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        })
        .collect())
}

pub fn parse_transcript(value: &serde_json::Value) -> Result<RemoteTranscript> {
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("remote conversation")
        .to_string();
    let list = value
        .get("messages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            call_error(
                Failure::Other,
                "session/transcript carried no messages array",
            )
        })?;
    let messages = list
        .iter()
        .map(|m| RemoteMessage {
            id: m
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            role: m
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("assistant")
                .to_string(),
            content: m
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            created_at: unix_seconds(m.get("createdAt")),
            thinking: opt_text(m.get("thinking")),
            tool_calls: opt_i64(m.get("toolCalls")),
            duration_secs: opt_i64(m.get("durationSecs")),
            ctx_window: opt_i64(m.get("ctxWindow")),
            tokens_per_sec: opt_f64(m.get("tokensPerSec")),
            input_tokens: opt_i64(m.get("inputTokens")),
            continuation: m
                .get("continuation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            reactions: parse_reactions(m.get("reactions")),
        })
        .collect();
    Ok(RemoteTranscript {
        title,
        // A peer that predates the field answers without it, and then the
        // panel sends the way it always did: one fresh session per message is
        // worse than nothing, but it is what that build can do. A build with
        // the field answers with the context and every send stays in place.
        context_id: value
            .get("contextId")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        messages,
    })
}

/// A row's `reactions` list, `[{"emoji": .., "count": ..}]` (#3367). An
/// entry without a picture is skipped; a missing count is one reaction.
fn parse_reactions(value: Option<&serde_json::Value>) -> Vec<(String, usize)> {
    value
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|r| {
                    let emoji = r.get("emoji")?.as_str()?.to_string();
                    let count = r
                        .get("count")
                        .and_then(|c| c.as_u64())
                        .and_then(|c| usize::try_from(c).ok())
                        .unwrap_or(1);
                    Some((emoji, count))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_tasks(value: &serde_json::Value) -> Result<Vec<RemoteTask>> {
    let list = value
        .get("tasks")
        .and_then(|v| v.as_array())
        .ok_or_else(|| call_error(Failure::Other, "tasks/list carried no tasks array"))?;
    Ok(list
        .iter()
        .map(|t| RemoteTask {
            id: t
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            state: t
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            context_id: t
                .get("contextId")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            updated_at: unix_seconds(t.get("timestamp")),
        })
        .collect())
}

pub fn parse_running_tasks(value: &serde_json::Value) -> Result<Vec<RemoteBackgroundTask>> {
    let list = value
        .get("tasks")
        .and_then(|v| v.as_array())
        .ok_or_else(|| call_error(Failure::Other, "tasks/running carried no tasks array"))?;
    Ok(list
        .iter()
        .map(|t| RemoteBackgroundTask {
            id: t
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            session: t
                .get("session")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            label: t
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            command: t
                .get("command")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            tag: t
                .get("tag")
                .and_then(|v| v.as_str())
                .unwrap_or("detached")
                .to_string(),
            elapsed_secs: t.get("elapsedSecs").and_then(|v| v.as_u64()).unwrap_or(0),
            output: t.get("output").and_then(|v| v.as_str()).map(str::to_string),
            cancellable: t
                .get("cancellable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
        .collect())
}

pub fn parse_task_output(value: &serde_json::Value) -> Result<RemoteTaskOutput> {
    let path = value
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| call_error(Failure::Other, "tasks/output carried no path"))?
        .to_string();
    let text = value
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok(RemoteTaskOutput { path, text })
}

pub fn parse_task(value: &serde_json::Value) -> TaskSnapshot {
    let state = value
        .get("status")
        .and_then(|s| s.get("state"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let mut text = String::new();
    if let Some(message) = value
        .get("status")
        .and_then(|s| s.get("message"))
        .and_then(|m| m.get("parts"))
        .and_then(|p| p.as_array())
    {
        for part in message {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
        }
    }
    if let Some(artifacts) = value.get("artifacts").and_then(|a| a.as_array()) {
        for artifact in artifacts {
            if let Some(parts) = artifact.get("parts").and_then(|p| p.as_array()) {
                for part in parts {
                    if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(t);
                    }
                }
            }
        }
    }
    TaskSnapshot {
        id: value
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        state,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_is_jsonrpc_2() {
        let body = rpc_body("session/list", serde_json::json!({"limit": 5}));
        assert_eq!(body["jsonrpc"], "2.0");
        assert_eq!(body["method"], "session/list");
        assert_eq!(body["params"]["limit"], 5);
    }

    /// The fixture is the host's own output, copied from
    /// `handle_list_sessions`: snake_case keys, RFC 3339 stamps. A camelCase
    /// fixture here is what let the rail paint 1970 for a whole afternoon
    /// while every test stayed green.
    #[test]
    fn sessions_parse_the_shape_the_host_writes() {
        let value = serde_json::json!({
            "sessions": [
                {
                    "id": "a",
                    "title": "plan the rail",
                    "model": "deepseek-v4.1-flash",
                    "provider": "opencrabs",
                    "updatedAt": "2026-11-20T14:03:11.512+00:00",
                    "createdAt": "2026-11-20T12:00:00+00:00",
                    "archived": false,
                    "workingDirectory": "/home/loonix/x",
                    "tokenCount": 42
                },
                {"id": "b"}
            ]
        });
        let rows = parse_sessions(&value).expect("array present");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "plan the rail");
        assert_eq!(
            rows[0].updated_at, 1_795_183_391,
            "an RFC 3339 stamp is unix seconds, not the epoch"
        );
        assert_eq!(rows[0].created_at, 1_795_176_000);
        assert_eq!(rows[1].title, "untitled", "a missing title has a name");
        assert_eq!(rows[1].updated_at, 0);
    }

    /// The parsers above read what the handler writes. Nothing in the type
    /// system ties the two together, and the last time they drifted the window
    /// painted every stamp as 1970 with every test green. This reads the
    /// handler's source and fails the moment a key it emits is renamed.
    #[test]
    fn the_host_and_the_parser_agree_on_the_keys() {
        let host = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/a2a/handler/sessions.rs"
        ))
        .expect("the handler's source is in the tree");
        for key in [
            "\"updatedAt\"",
            "\"createdAt\"",
            "\"contextId\"",
            "\"timestamp\"",
            "\"title\"",
            "\"parentId\"",
        ] {
            assert!(
                host.contains(key),
                "session/list, session/transcript or tasks/list stopped emitting {key}; \
                 the parser in this file reads it, so one of the two has to move"
            );
        }
    }

    /// A topic's row names its parent (#3393); a top-level chat says null,
    /// and a host on an older build says nothing at all, which reads as no
    /// parent so the rail stays flat instead of refusing the list.
    #[test]
    fn sessions_parse_the_parent_a_row_names() {
        let value = serde_json::json!({
            "sessions": [
                {"id": "topic", "parentId": "chat"},
                {"id": "chat", "parentId": null},
                {"id": "old-host"}
            ]
        });
        let rows = parse_sessions(&value).expect("array present");
        assert_eq!(rows[0].parent_id.as_deref(), Some("chat"));
        assert_eq!(rows[1].parent_id, None, "null is a top-level chat");
        assert_eq!(rows[2].parent_id, None, "an older host sends no parent");
    }

    #[test]
    fn a_bare_integer_stamp_still_reads_as_seconds() {
        let value = serde_json::json!({
            "sessions": [{"id": "a", "updatedAt": 1_700_000_000}]
        });
        let rows = parse_sessions(&value).unwrap();
        assert_eq!(rows[0].updated_at, 1_700_000_000);
    }

    #[test]
    fn a_missing_sessions_array_is_an_error_not_an_empty_rail() {
        let err = parse_sessions(&serde_json::json!({"nope": 1})).unwrap_err();
        assert_eq!(failure_of(&err), Some(Failure::Other));
    }

    #[test]
    fn transcript_keeps_order_and_roles() {
        // `handle_transcript`'s payload, verbatim: snake_case, RFC 3339, and a
        // `sequence` the panel does not draw but the host does send.
        let value = serde_json::json!({
            "sessionId": "3f1a2b3c-0000-4000-8000-000000000000",
            "title": "remote chat",
            "messages": [
                {"id": "1", "role": "user", "content": "oi",
                 "sequence": 1, "createdAt": "2026-11-20T14:00:00+00:00"},
                {"id": "2", "role": "assistant", "content": "ola",
                 "sequence": 2, "createdAt": "2026-11-20T14:01:00+00:00"}
            ]
        });
        let read = parse_transcript(&value).unwrap();
        let rows = &read.messages;
        assert_eq!(read.title, "remote chat");
        assert_eq!(rows[0].role, "user");
        assert_eq!(rows[1].content, "ola");
        assert_eq!(rows[1].created_at, 1_795_183_260);
    }

    /// The context is what makes a reply land in the conversation on screen.
    ///
    /// `message/send` binds a task to a session through `context_id`, and a
    /// send without one makes the host mint a fresh context, which is a fresh
    /// session: the owner's words went somewhere the panel was not showing and
    /// the composer read as broken (#3133). The transcript is where the client
    /// learns the context, so the transcript is where the test looks for it.
    #[test]
    fn a_transcript_carries_the_context_a_send_needs() {
        let value = serde_json::json!({
            "sessionId": "3f1a2b3c-0000-4000-8000-000000000000",
            "title": "remote chat",
            "contextId": "ctx-42",
            "messages": [],
        });
        let read = parse_transcript(&value).unwrap();
        assert_eq!(read.context_id.as_deref(), Some("ctx-42"));
    }

    /// A peer that predates the field answers without a context, and the
    /// client must not invent one: a made-up context would write into a
    /// stranger's conversation instead of forking its own.
    #[test]
    fn a_transcript_without_a_context_stays_without_one() {
        let value = serde_json::json!({
            "sessionId": "3f1a2b3c-0000-4000-8000-000000000000",
            "title": "remote chat",
            "messages": [],
        });
        assert_eq!(parse_transcript(&value).unwrap().context_id, None);
    }

    /// The body a send puts on the wire. Asserted here because a send that
    /// drops the context still returns a task id, so no error would ever point
    /// at it.
    #[test]
    fn a_send_asks_for_the_conversation_it_was_given() {
        let body = send_params("oi", Some("ctx-42"), None);
        assert_eq!(body["message"]["contextId"], "ctx-42");
        assert_eq!(body["message"]["parts"][0]["text"], "oi");
        // And a send with no context says nothing rather than guessing.
        let bare = send_params("oi", None, None);
        assert!(bare["message"].get("contextId").is_none());
        assert!(bare["message"].get("metadata").is_none());
    }

    /// A session born on the host has no context, so a send into it used to
    /// make the host mint a fresh context and a fresh session (#3375). The
    /// client names the session in message metadata instead, and the host
    /// binds the new context to it.
    #[test]
    fn a_send_without_a_context_names_the_session_on_screen() {
        let sid = "3f1a2b3c-0000-4000-8000-000000000000";
        let body = send_params("yo", None, Some(sid));
        assert!(body["message"].get("contextId").is_none());
        assert_eq!(body["message"]["metadata"]["opencrabs.sessionId"], sid);
        // A known context already decides the session: the id is not sent,
        // so it can never pull a bound conversation somewhere else.
        let bound = send_params("yo", Some("ctx-42"), Some(sid));
        assert_eq!(bound["message"]["contextId"], "ctx-42");
        assert!(bound["message"].get("metadata").is_none());
    }

    /// The panel paints with the local transcript painter, and that painter
    /// reads a turn's reasoning, its tool count, its clock and its ctx budget
    /// off the row. A payload that carries only role+content is a conversation
    /// the painter can only draw as flat text, which is exactly how a remote
    /// session came to look like a different product (Daniel, 21 Nov 2026).
    /// This fixture is `handle_transcript`'s current output, key for key.
    #[test]
    fn a_transcript_row_carries_what_the_painter_reads() {
        let value = serde_json::json!({
            "sessionId": "3f1a2b3c-0000-4000-8000-000000000000",
            "title": "remote chat",
            "messages": [{
                "id": "2", "role": "assistant", "content": "ola",
                "sequence": 2, "createdAt": "2026-11-20T14:01:00+00:00",
                "thinking": "pensei nisto",
                "toolCalls": 3,
                "durationSecs": 7,
                "ctxWindow": 200000,
                "tokensPerSec": 42.5,
                "inputTokens": 74000,
                "continuation": true
            }]
        });
        let read = parse_transcript(&value).unwrap();
        let row = &read.messages[0];
        assert_eq!(row.thinking.as_deref(), Some("pensei nisto"));
        assert_eq!(row.tool_calls, Some(3));
        assert_eq!(row.duration_secs, Some(7));
        assert_eq!(row.ctx_window, Some(200_000));
        assert_eq!(row.tokens_per_sec, Some(42.5));
        assert_eq!(row.input_tokens, Some(74_000));
        assert!(row.continuation);
    }

    /// A host on an older build sends none of those keys. That is not an error:
    /// the row simply measured nothing this client can draw, and every field
    /// defaults to absent so the conversation still opens.
    #[test]
    fn a_host_without_those_columns_still_parses() {
        let value = serde_json::json!({
            "sessionId": "3f1a2b3c-0000-4000-8000-000000000000",
            "title": "old host",
            "messages": [{"id": "1", "role": "user", "content": "oi",
                          "sequence": 1, "createdAt": "2026-11-20T14:00:00+00:00"}]
        });
        let read = parse_transcript(&value).unwrap();
        let row = &read.messages[0];
        assert_eq!(row.thinking, None);
        assert_eq!(row.tool_calls, None);
        assert_eq!(row.ctx_window, None);
        assert_eq!(row.tokens_per_sec, None);
        assert_eq!(row.input_tokens, None);
        assert!(!row.continuation);
    }

    #[test]
    fn tasks_parse_the_shape_the_host_writes() {
        // `handle_list_tasks` emits snake_case and a `timestamp` string. The
        // camelCase version this test used to assert is the A2A *task* schema
        // from `tasks/get`, which is a different method with a different shape.
        let value = serde_json::json!({
            "tasks": [{
                "id": "t1",
                "contextId": "c1",
                "state": "Working",
                "timestamp": "2026-11-20T14:00:00+00:00"
            }]
        });
        let tasks = parse_tasks(&value).unwrap();
        assert_eq!(tasks[0].context_id.as_deref(), Some("c1"));
        assert_eq!(tasks[0].state, "Working");
        assert_eq!(tasks[0].updated_at, 1_795_183_200);
    }

    #[test]
    fn a_task_answer_joins_status_message_and_artifacts() {
        let value = serde_json::json!({
            "id": "t1",
            "status": {
                "state": "completed",
                "message": {"parts": [{"text": "done"}]}
            },
            "artifacts": [{"parts": [{"text": "the answer"}]}]
        });
        let snap = parse_task(&value);
        assert_eq!(snap.state, "completed");
        assert!(snap.settled());
        assert_eq!(snap.text, "done\nthe answer");
    }

    #[test]
    fn a_working_task_is_not_settled() {
        let snap = parse_task(&serde_json::json!({
            "id": "t1",
            "status": {"state": "working"}
        }));
        assert!(!snap.settled());
        assert!(snap.text.is_empty());
    }

    #[test]
    fn targets_join_urls_without_double_slashes() {
        let t = Target::new("http://192.168.1.7:8080/", None);
        assert_eq!(t.url("/a2a/health"), "http://192.168.1.7:8080/a2a/health");
        assert_eq!(t.url("a2a/v1"), "http://192.168.1.7:8080/a2a/v1");
    }
}
