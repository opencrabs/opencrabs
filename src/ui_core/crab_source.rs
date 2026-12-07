//! Which crab the window is talking to, and the one door it asks through
//! (#3245, part of #3210).
//!
//! A crab is this machine's own ledger or another machine's gateway. The
//! window used to answer that question in every call site: the rail opened
//! the database, the remote panel built an A2A target, and the two never met.
//! [`CrabSource`] is the switch between them, and nothing more:
//!
//! - [`CrabSource::Local`] delegates to `services` over the database at a
//!   path, the same calls the terminal and the window already make.
//! - [`CrabSource::Remote`] delegates to `remote::instance_client`, the A2A
//!   client the gateway's own methods were written for.
//!
//! It has no models of its own. Sessions come back as `db::models::Session`
//! and transcript rows as `db::models::Message`, whichever crab answered, so
//! a remote row goes through the same painter as a local one. The two
//! conversions from the wire types live here, once, because both arms have
//! to agree on them and a second copy is how they drift.
//!
//! What a remote does not serve (favorites, the closed set, topic parents
//! and icons, previews) is not on this switch: there is no A2A method for it
//! yet, and an arm that answered "nothing" would draw a remote crab's topics
//! as flat sessions without saying why. Those reads stay on the local path
//! until a slice puts them on the wire.

use std::path::PathBuf;

use anyhow::{Result, anyhow};
use uuid::Uuid;

use crate::db::Database;
use crate::db::models::{Message, Session};
use crate::db::repository::{SessionListOptions, SessionRepository};
use crate::remote::instance_client::{
    self, EventWatch, RemoteMessage, RemoteSession, SentTask, Target, TaskSnapshot,
};
use crate::services::{MessageService, ServiceContext, SessionService};

/// The largest page either arm returns. `session/list` and
/// `session/transcript` clamp to the same bound on the host
/// (`a2a::handler::sessions`), so a local read of the same page answers the
/// same rows.
pub const MAX_PAGE: usize = 200;

/// The crab a window reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrabSource {
    /// This machine: the ledger at a path.
    Local(LocalCrab),
    /// Another machine, through its A2A gateway.
    Remote(RemoteCrab),
}

/// This machine's crab. The path is opened per call with
/// `Database::connect`, which runs pragmas and never migrations, so a read
/// cannot race the daemon that owns the schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCrab {
    pub db_path: PathBuf,
}

/// A paired crab: its identity, where it answers, and the bearer it took at
/// pairing.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteCrab {
    /// The host id it announced at pairing. A new address is accepted only
    /// when it answers with the same one.
    pub host_id: String,
    pub base_url: String,
    pub token: Option<String>,
}

// The token is a credential: a log line that prints a crab must not print it.
impl std::fmt::Debug for RemoteCrab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteCrab")
            .field("host_id", &self.host_id)
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// One conversation as either crab answers it.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    /// The session's title, `None` when it has none.
    pub title: Option<String>,
    /// The A2A context the session is bound to. A remote send carries it so
    /// the message joins this conversation instead of opening a new one
    /// (#3133).
    pub context_id: Option<String>,
    /// The newest rows, oldest first.
    pub messages: Vec<Message>,
}

/// The rail's topic state, as either crab answers it (#3317, #3315).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopicState {
    /// Sessions with topics switched on.
    pub topics: Vec<Uuid>,
    /// (topic, parent) pairs.
    pub parents: Vec<(Uuid, Uuid)>,
}

impl CrabSource {
    /// This machine's crab, over the ledger at `db_path`.
    pub fn local(db_path: PathBuf) -> Self {
        Self::Local(LocalCrab { db_path })
    }

    /// A paired crab.
    pub fn remote(host_id: String, base_url: String, token: Option<String>) -> Self {
        Self::Remote(RemoteCrab {
            host_id,
            base_url,
            token,
        })
    }

    /// The remote crab, when this is one. Turns, stops and live events are
    /// only on this side: the local turn runs in the window's own agent, not
    /// through a service call.
    pub fn as_remote(&self) -> Option<&RemoteCrab> {
        match self {
            Self::Local(_) => None,
            Self::Remote(remote) => Some(remote),
        }
    }

    /// The remote crab, or an error that says this call needs one. For a
    /// job handed to [`Self::run`], which receives the source by value.
    pub fn require_remote(&self) -> Result<&RemoteCrab> {
        self.as_remote()
            .ok_or_else(|| anyhow!("this call goes to a paired crab, and the window holds its own"))
    }

    /// The paired crab's host id, `None` for this machine. What a window
    /// compares to tell whether a swap changed anything.
    pub fn host_id(&self) -> Option<&str> {
        self.as_remote().map(|r| r.host_id.as_str())
    }

    /// Drive one call to completion on the calling thread, which must not be
    /// inside a Tokio runtime.
    ///
    /// A local call runs on a current-thread runtime built for it, as the
    /// window's loaders always did. A remote call runs on the remote client's
    /// shared runtime instead: its connection pool belongs to that runtime,
    /// and a socket cannot outlive the runtime that opened it.
    pub fn block_on<T>(&self, call: impl std::future::Future<Output = Result<T>>) -> Result<T> {
        match self {
            Self::Remote(_) => instance_client::block_on(call),
            Self::Local(_) => tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| anyhow!("tokio runtime failed: {e}"))?
                .block_on(call),
        }
    }

    /// Run one call on a thread of its own and hand back the result, for a
    /// caller that is not on a Tokio runtime (the window's executors are
    /// not). The thread has a 4 MB stack, the rule every database path in the
    /// window follows; the call is driven by [`Self::block_on`].
    pub async fn run<T, F, Fut>(self, name: &'static str, job: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(CrabSource) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T>>,
    {
        let (tx, rx) = futures::channel::oneshot::channel::<Result<T>>();
        std::thread::Builder::new()
            .name(name.to_string())
            .stack_size(4 * 1024 * 1024)
            .spawn(move || {
                let call = job(self.clone());
                let _ = tx.send(self.block_on(call));
            })
            .map_err(|e| anyhow!("{name} thread failed to spawn: {e}"))?;
        rx.await
            .map_err(|_| anyhow!("{name} thread dropped its result"))?
    }

    /// The crab's conversations, most recently updated first, sub-agent
    /// sessions and archived rows left out: the page `session/list` serves.
    pub async fn list_sessions(&self, limit: usize) -> Result<Vec<Session>> {
        let limit = limit.clamp(1, MAX_PAGE);
        match self {
            Self::Local(local) => {
                local
                    .sessions()
                    .await?
                    .list_sessions(SessionListOptions {
                        limit: Some(limit),
                        ..Default::default()
                    })
                    .await
            }
            Self::Remote(remote) => Ok(instance_client::list_sessions(&remote.target(), limit)
                .await?
                .iter()
                .filter_map(session_from_remote)
                .collect()),
        }
    }

    /// One conversation's newest `limit` rows, oldest first, with its title
    /// and A2A context. A session that does not exist is an error on both
    /// arms, not an empty transcript.
    pub async fn transcript(&self, session_id: Uuid, limit: usize) -> Result<Transcript> {
        let limit = limit.clamp(1, MAX_PAGE);
        match self {
            Self::Local(local) => {
                let context = local.context().await?;
                let pool = context.pool();
                let session = SessionService::new(context.clone())
                    .get_session(session_id)
                    .await?
                    .ok_or_else(|| anyhow!("Session not found: {session_id}"))?;
                let mut messages = MessageService::new(context)
                    .list_messages_for_session(session_id)
                    .await?;
                if messages.len() > limit {
                    messages.drain(0..messages.len() - limit);
                }
                let context_id =
                    crate::a2a::persistence::lookup_context_for_session(&pool, session_id).await;
                Ok(Transcript {
                    title: session.title.filter(|t| !t.is_empty()),
                    context_id,
                    messages,
                })
            }
            Self::Remote(remote) => {
                let read =
                    instance_client::transcript(&remote.target(), &session_id.to_string(), limit)
                        .await?;
                Ok(Transcript {
                    title: Some(read.title).filter(|t| !t.is_empty()),
                    context_id: read.context_id,
                    messages: read
                        .messages
                        .iter()
                        .enumerate()
                        .map(|(i, m)| message_from_remote(session_id, i, m))
                        .collect(),
                })
            }
        }
    }

    /// Name a session or topic as the human typed it.
    pub async fn rename_session(&self, id: Uuid, title: &str) -> Result<()> {
        match self {
            Self::Local(local) => local.sessions().await?.rename_session(id, title).await,
            Self::Remote(remote) => {
                instance_client::rename_session(&remote.target(), &id.to_string(), title).await
            }
        }
    }

    /// Delete a session.
    pub async fn delete_session(&self, id: Uuid) -> Result<()> {
        match self {
            Self::Local(local) => local.sessions().await?.delete_session(id).await,
            Self::Remote(remote) => {
                instance_client::delete_session(&remote.target(), &id.to_string()).await
            }
        }
    }

    /// Open a topic under `parent` and answer its id.
    pub async fn create_topic(&self, parent: Uuid, title: &str) -> Result<Uuid> {
        match self {
            Self::Local(local) => local.sessions().await?.create_topic(parent, title).await,
            Self::Remote(remote) => {
                let id =
                    instance_client::create_topic(&remote.target(), &parent.to_string(), title)
                        .await?;
                Uuid::parse_str(&id)
                    .map_err(|_| anyhow!("the crab answered a topic id that is no UUID"))
            }
        }
    }

    /// Make `child` a topic of `parent`, transcript untouched.
    pub async fn attach_topic(&self, child: Uuid, parent: Uuid) -> Result<()> {
        match self {
            Self::Local(local) => Ok(local.sessions().await?.attach_topic(child, parent).await?),
            Self::Remote(remote) => {
                instance_client::attach_topic(
                    &remote.target(),
                    &child.to_string(),
                    &parent.to_string(),
                )
                .await
            }
        }
    }

    /// Switch topics on or off for one session.
    pub async fn set_topics_enabled(&self, id: Uuid, enabled: bool) -> Result<()> {
        match self {
            Self::Local(local) => {
                local
                    .sessions()
                    .await?
                    .set_topics_enabled(id, enabled)
                    .await
            }
            Self::Remote(remote) => {
                instance_client::set_topics(&remote.target(), &id.to_string(), enabled).await
            }
        }
    }

    /// Fold every topic of `parent` back into it. Answers how many came home.
    pub async fn merge_topics(&self, parent: Uuid) -> Result<usize> {
        match self {
            Self::Local(local) => local.sessions().await?.merge_topics(parent).await,
            Self::Remote(remote) => {
                instance_client::merge_topics(&remote.target(), &parent.to_string()).await
            }
        }
    }

    /// Which sessions have topics switched on, and which session each topic
    /// belongs to: the tree the rail groups by.
    ///
    /// Both arms answer from the crab the window is pointed at. The local arm
    /// reads the same repository the rail always read; the remote arm asks the
    /// host over `session/topics`, so a paired window draws the host's tree and
    /// not this machine's (#3317). An id the wire carries that is not a UUID is
    /// dropped on the way in: the rail cannot open it, so drawing it would be a
    /// lie.
    pub async fn topic_state(&self) -> Result<TopicState> {
        match self {
            Self::Local(local) => {
                let service = local.sessions().await?;
                let repo = SessionRepository::new(service.pool());
                Ok(TopicState {
                    topics: repo.topic_enabled_ids().await?,
                    parents: repo.topic_parents().await?,
                })
            }
            Self::Remote(remote) => {
                let wire = instance_client::topics(&remote.target()).await?;
                let mut topics = Vec::with_capacity(wire.topics.len());
                for id in &wire.topics {
                    if let Ok(id) = Uuid::parse_str(id) {
                        topics.push(id);
                    }
                }
                let mut parents = Vec::with_capacity(wire.parents.len());
                for (child, parent) in &wire.parents {
                    if let (Ok(child), Ok(parent)) =
                        (Uuid::parse_str(child), Uuid::parse_str(parent))
                    {
                        parents.push((child, parent));
                    }
                }
                Ok(TopicState { topics, parents })
            }
        }
    }
}

impl LocalCrab {
    async fn context(&self) -> Result<ServiceContext> {
        let db = Database::connect(&self.db_path).await?;
        Ok(ServiceContext::new(db.pool().clone()))
    }

    async fn sessions(&self) -> Result<SessionService> {
        Ok(SessionService::new(self.context().await?))
    }
}

impl RemoteCrab {
    /// The client's view of this crab, borrowed for one call.
    fn target(&self) -> Target<'_> {
        Target::new(&self.base_url, self.token.as_deref())
    }

    /// Start a turn: `message/send` with the conversation's context, so the
    /// reply lands in the session on screen (#3133).
    pub async fn send_turn(&self, text: &str, context_id: Option<&str>) -> Result<SentTask> {
        instance_client::send(&self.target(), text, context_id).await
    }

    /// Where a running turn is: `tasks/get`.
    pub async fn turn_state(&self, task_id: &str) -> Result<TaskSnapshot> {
        instance_client::task(&self.target(), task_id).await
    }

    /// Stop a running turn: `tasks/cancel`.
    pub async fn stop_turn(&self, task_id: &str) -> Result<()> {
        instance_client::cancel_task(&self.target(), task_id).await
    }

    /// Answer the tool a turn of `session_id` waits on:
    /// `session/approval-answer` (#3249).
    pub async fn answer_approval(
        &self,
        session_id: Uuid,
        request_id: Uuid,
        decision: crate::services::remote_approval::Decision,
    ) -> Result<()> {
        instance_client::answer_approval(&self.target(), session_id, request_id, decision).await
    }

    /// Watch one session's live events while the returned value lives.
    pub fn watch(&self, session_id: Uuid) -> EventWatch {
        instance_client::watch_events(&self.base_url, self.token.as_deref(), session_id)
    }
}

/// A `session/list` row as the `Session` the rail paints.
///
/// The wire carries what the rail draws (id, title, stamps, model); every
/// other column is the fresh-row default, which a painter reads as "not
/// measured". A row whose id is not a UUID is dropped: the rail keys its
/// handlers by id, and there is no id to key it by.
pub fn session_from_remote(remote: &RemoteSession) -> Option<Session> {
    let id = Uuid::parse_str(&remote.id).ok()?;
    let mut session = Session::new(
        Some(remote.title.clone()).filter(|t| !t.is_empty()),
        remote.model.clone(),
        None,
    );
    session.id = id;
    session.created_at = chrono::DateTime::from_timestamp(remote.created_at, 0)
        .unwrap_or(chrono::DateTime::<chrono::Utc>::UNIX_EPOCH);
    session.updated_at = chrono::DateTime::from_timestamp(remote.updated_at, 0)
        .unwrap_or(chrono::DateTime::<chrono::Utc>::UNIX_EPOCH);
    Some(session)
}

/// A `session/transcript` row as the `Message` the transcript paints.
///
/// Every column the painter reads travels with the row (the reasoning it
/// folds, the calls the card counts, the clock, the ctx budget, the rate,
/// and whether the row continues the turn above it), which is what keeps a
/// remote answer looking like a local one. A row id that is not a UUID falls
/// back to its position, unique inside the session and stable across a
/// re-read, because the transcript keys its handlers by it.
pub fn message_from_remote(session_id: Uuid, index: usize, remote: &RemoteMessage) -> Message {
    let id = Uuid::parse_str(&remote.id).unwrap_or_else(|_| Uuid::from_u128((index as u128) + 1));
    let sequence = i32::try_from(index).unwrap_or(i32::MAX);
    let mut row = Message::new(
        session_id,
        remote.role.clone(),
        remote.content.clone(),
        sequence,
    );
    row.id = id;
    row.created_at =
        chrono::DateTime::from_timestamp(remote.created_at, 0).unwrap_or_else(chrono::Utc::now);
    row.thinking = remote.thinking.clone();
    row.tool_calls = remote.tool_calls;
    row.duration_secs = remote.duration_secs;
    row.ctx_window = remote.ctx_window;
    row.tokens_per_sec = remote.tokens_per_sec;
    row.input_tokens = remote.input_tokens;
    row.continuation = remote.continuation;
    row
}
