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
//! What a remote does not serve is not on this switch: there is no A2A
//! method for it yet, and an arm that answered "nothing" would draw a remote
//! crab's rows wrong without saying why. Those reads stay on the local path
//! until a slice puts them on the wire.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow};
use uuid::Uuid;

use crate::db::Database;
use crate::db::models::{Message, Session};
use crate::db::repository::SessionListOptions;
use crate::remote::instance_client::{
    self, EventWatch, RemoteMessage, RemoteSession, SentTask, Target, TaskSnapshot,
};
use crate::services::{MessageService, ServiceContext, SessionService};
use crate::ui_core::directory_list;

/// The largest page either arm returns. `session/list` and
/// `session/transcript` clamp to the same bound on the host
/// (`a2a::handler::sessions`), so a local read of the same page answers the
/// same rows.
pub const MAX_PAGE: usize = 200;

/// The title a session opened without one gets, on this machine and on the
/// host's `session/create` alike.
pub const NEW_SESSION_TITLE: &str = "New Chat";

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

/// The rail's page as either crab answers it (#3393, #3409): the rows, the
/// parent of every listed topic keyed by the topic, and which listed rows the
/// crab has pinned.
#[derive(Debug, Clone, Default)]
pub struct RailPage {
    pub sessions: Vec<Session>,
    pub parents: HashMap<Uuid, Uuid>,
    pub pinned: HashSet<Uuid>,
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
    /// The reactions those rows carry, keyed by row id (#3367): the chips the
    /// transcript draws under them. Rows nobody reacted to are absent.
    pub reactions: HashMap<Uuid, Vec<(String, usize)>>,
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

    /// The rail's page: [`Self::list_sessions`] plus the parent of every
    /// listed topic (#3393), keyed by the topic's id, and the listed rows the
    /// crab has pinned (#3409).
    ///
    /// The rail hangs a topic off its parent (#2701), so the parent has to come
    /// with the page from either crab. The local arm reads `topic_parents()`,
    /// the source the local rail loads, and keeps the pairs whose topic is on
    /// the page; the remote arm reads the `parentId` each `session/list` row
    /// carries, which the host reads from that same source. A host on an older
    /// build sends no parent, and the map is empty: a flat rail, as before.
    ///
    /// The pins come the same way: the local arm reads the favorites sidecar
    /// the local rail loads, the remote arm the `pinned` each row carries,
    /// which the host reads from its own sidecar. An older host sends no pin,
    /// and its rows are drawn unpinned, as they always were.
    pub async fn list_rail(&self, limit: usize) -> Result<RailPage> {
        match self {
            Self::Local(local) => {
                let sessions = self.list_sessions(limit).await?;
                let context = local.context().await?;
                let pairs = crate::db::repository::SessionRepository::new(context.pool())
                    .topic_parents()
                    .await?;
                let favorites = SessionService::new(context).session_favorites().await?;
                let listed: HashSet<Uuid> = sessions.iter().map(|s| s.id).collect();
                let parents: HashMap<Uuid, Uuid> = pairs
                    .into_iter()
                    .filter(|(child, _)| listed.contains(child))
                    .collect();
                let pinned: HashSet<Uuid> = favorites
                    .iter()
                    .filter_map(|id| Uuid::parse_str(id).ok())
                    .filter(|id| listed.contains(id))
                    .collect();
                Ok(RailPage {
                    sessions,
                    parents,
                    pinned,
                })
            }
            Self::Remote(remote) => {
                let rows =
                    instance_client::list_sessions(&remote.target(), limit.clamp(1, MAX_PAGE))
                        .await?;
                let mut page = RailPage {
                    sessions: Vec::with_capacity(rows.len()),
                    ..RailPage::default()
                };
                for row in &rows {
                    let Some(session) = session_from_remote(row) else {
                        continue;
                    };
                    if let Some(parent) = row
                        .parent_id
                        .as_deref()
                        .and_then(|p| Uuid::parse_str(p).ok())
                    {
                        page.parents.insert(session.id, parent);
                    }
                    if row.pinned {
                        page.pinned.insert(session.id);
                    }
                    page.sessions.push(session);
                }
                Ok(page)
            }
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
                let rows = MessageService::new(context);
                let mut messages = rows.list_messages_for_session(session_id).await?;
                if messages.len() > limit {
                    messages.drain(0..messages.len() - limit);
                }
                let context_id =
                    crate::a2a::persistence::lookup_context_for_session(&pool, session_id).await;
                let ids: Vec<Uuid> = messages.iter().map(|m| m.id).collect();
                Ok(Transcript {
                    title: session.title.filter(|t| !t.is_empty()),
                    context_id,
                    messages,
                    reactions: reactions_or_none(rows.reactions_for(&ids).await),
                })
            }
            Self::Remote(remote) => {
                let read =
                    instance_client::transcript(&remote.target(), &session_id.to_string(), limit)
                        .await?;
                let messages: Vec<Message> = read
                    .messages
                    .iter()
                    .enumerate()
                    .map(|(i, m)| message_from_remote(session_id, i, m))
                    .collect();
                // Keyed by the id the row was given here, so a chip finds the
                // row it is drawn under.
                let reactions = messages
                    .iter()
                    .zip(&read.messages)
                    .filter(|(_, wire)| !wire.reactions.is_empty())
                    .map(|(row, wire)| (row.id, wire.reactions.clone()))
                    .collect();
                Ok(Transcript {
                    title: Some(read.title).filter(|t| !t.is_empty()),
                    context_id: read.context_id,
                    messages,
                    reactions,
                })
            }
        }
    }

    /// One session's facts, measured where the session lives (#3313).
    ///
    /// The local arm reads the row's working directory and resolves the branch
    /// from `.git/HEAD`, the same cheap read the TUI does per frame. It cannot
    /// name a context window (that is the agent builder's, not the ledger's),
    /// and `None` says exactly that rather than inventing a number.
    pub async fn facts(
        &self,
        session_id: Uuid,
    ) -> Result<crate::remote::instance_client::RemoteFacts> {
        match self {
            Self::Local(local) => {
                let context = local.context().await?;
                let row = SessionService::new(context.clone())
                    .get_session(session_id)
                    .await?
                    .ok_or_else(|| anyhow!("Session not found: {session_id}"))?;
                let cwd = row
                    .working_directory
                    .clone()
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(crate::utils::cwd::launch_cwd);
                Ok(crate::remote::instance_client::RemoteFacts {
                    working_directory: cwd.display().to_string(),
                    branch: crate::utils::git_branch::current_branch(&cwd),
                    context_window: None,
                    provider: row.provider_name.clone(),
                    model: row.model.clone(),
                    // `Session::token_count` is a bare count, not an Option: a
                    // session that never measured it holds 0, which is "no
                    // number" rather than "zero tokens used", so it stays None.
                    token_count: (row.token_count > 0).then_some(row.token_count as u64),
                })
            }
            Self::Remote(remote) => {
                instance_client::facts(&remote.target(), &session_id.to_string()).await
            }
        }
    }

    /// The settings table's values for the crab on screen (#3310).
    ///
    /// Both arms answer the same flat `{section: {key: value}}` shape, limited
    /// to the keys the desktop table draws: the local arm serialises the
    /// loaded config, the remote arm asks the host, so the modal paints one
    /// shape whatever crab it is showing.
    pub async fn settings(&self) -> Result<serde_json::Map<String, serde_json::Value>> {
        match self {
            Self::Local(_) => {
                let visible = crate::config::Config::load()?.remote_visible();
                visible
                    .as_object()
                    .cloned()
                    .ok_or_else(|| anyhow!("the visible config is not a JSON object"))
            }
            Self::Remote(remote) => instance_client::config_get(&remote.target()).await,
        }
    }

    /// Write one visible setting on the crab on screen, and answer the value
    /// its file now holds (#3310).
    ///
    /// The local arm is the same locked, revalidating write the modal has
    /// always made; the remote arm is the same method the host serves to any
    /// paired peer, scope-gated there. `string_mode` forces a TOML string for
    /// choice rows, where an unquoted value like `2026` would land as a
    /// number and stop deserialising.
    pub async fn settings_set(
        &self,
        section: &str,
        key: &str,
        value: &str,
        string_mode: bool,
    ) -> Result<serde_json::Value> {
        match self {
            Self::Local(_) => {
                if !crate::config::Config::remote_settable(section, key) {
                    anyhow::bail!("{section}.{key} is not a setting the desktop table owns");
                }
                if string_mode {
                    crate::config::Config::write_key_string(section, key, value)?;
                } else {
                    crate::config::Config::write_key(section, key, value)?;
                }
                Ok(crate::config::Config::read_visible_key(section, key)
                    .unwrap_or(serde_json::Value::Null))
            }
            Self::Remote(remote) => {
                instance_client::config_set(&remote.target(), section, key, value, string_mode)
                    .await
            }
        }
    }

    /// Drop one visible setting so its default returns, on the crab on
    /// screen (#3310). Answers the value the file now holds (`null`).
    pub async fn settings_remove(&self, section: &str, key: &str) -> Result<serde_json::Value> {
        match self {
            Self::Local(_) => {
                if !crate::config::Config::remote_settable(section, key) {
                    anyhow::bail!("{section}.{key} is not a setting the desktop table owns");
                }
                crate::config::Config::remove_key(section, key)?;
                Ok(serde_json::Value::Null)
            }
            Self::Remote(remote) => {
                instance_client::config_remove(&remote.target(), section, key).await
            }
        }
    }

    /// The models the crab on screen can answer, plus the pair answering
    /// `session` (#3311).
    ///
    /// The remote arm asks the host, and the host's answer is the catalogue:
    /// that is the whole point of the method, since this machine's list used
    /// to stand in for the other machine's. The local arm cannot ask an agent
    /// (this type deliberately owns no agent), so the caller passes the pair
    /// it reads from `agent_bridge`, exactly as the local picker always has;
    /// `current` is ignored on the remote arm rather than trusted.
    pub async fn models(
        &self,
        session: Option<Uuid>,
        current: Option<(String, String)>,
    ) -> Result<instance_client::RemoteModels> {
        match self {
            Self::Local(_) => {
                let pair = current
                    .as_ref()
                    .map(|(provider, model)| (provider.as_str(), model.as_str()));
                let rows = crate::ui_core::model_selector::catalogue_rows(pair, None);
                Ok(instance_client::RemoteModels {
                    provider: current
                        .as_ref()
                        .map(|(provider, _)| provider.clone())
                        .unwrap_or_default(),
                    model: current
                        .as_ref()
                        .map(|(_, model)| model.clone())
                        .unwrap_or_default(),
                    rows: rows
                        .into_iter()
                        .map(|row| instance_client::RemoteModelRow {
                            provider: row.provider,
                            provider_name: row.provider_name,
                            model: row.model,
                            current: row.current,
                        })
                        .collect(),
                })
            }
            Self::Remote(remote) => {
                instance_client::models_list(
                    &remote.target(),
                    session.map(|id| id.to_string()).as_deref(),
                )
                .await
            }
        }
    }

    /// Switch a paired crab's session to one pair and answer what the host
    /// reports (#3311). `all` is the picker's explicit all-sessions scope.
    ///
    /// The local arm refuses: this machine's switch belongs to its agent
    /// bridge, which also publishes the turn event that repaints the footer
    /// and the composer. A door that silently did nothing on the local side
    /// would be the same bug this method exists to fix, pointed the other way.
    pub async fn models_switch(
        &self,
        session: Uuid,
        provider: &str,
        model: &str,
        all: bool,
    ) -> Result<instance_client::RemoteModels> {
        match self {
            Self::Local(_) => Err(anyhow!(
                "a local model switch runs through the window's agent bridge, which publishes the event that repaints it"
            )),
            Self::Remote(remote) => {
                instance_client::models_switch(
                    &remote.target(),
                    &session.to_string(),
                    provider,
                    model,
                    all,
                )
                .await
            }
        }
    }

    /// Ask a paired crab to refresh its catalogue from its own providers
    /// (#3311). Answers the refreshed rows plus what each provider said.
    ///
    /// The local arm refuses for the same reason [`Self::models_switch`] does:
    /// this machine's discovery already has a lane in the window, with its own
    /// generation guard, and a second path would race it.
    pub async fn models_discover(
        &self,
        session: Option<Uuid>,
    ) -> Result<(
        instance_client::RemoteModels,
        Vec<instance_client::RemoteDiscovery>,
    )> {
        match self {
            Self::Local(_) => Err(anyhow!(
                "local model discovery runs through the window's own fetch lane"
            )),
            Self::Remote(remote) => {
                instance_client::models_discover(
                    &remote.target(),
                    session.map(|id| id.to_string()).as_deref(),
                )
                .await
            }
        }
    }

    /// Read one directory of the crab on screen (#3312).
    ///
    /// The same question the `/cd` picker has always asked, asked of the
    /// machine that can answer it. The local arm runs the shared listing
    /// directly, with no wire and no await, because this machine's disk is
    /// right here; the remote arm asks the host through `cwd/list`. Both answer
    /// the same shape, so one picker paints both and a peer cannot be shown a
    /// tree this window would not build.
    ///
    /// An empty `dir` seeds from `session`, exactly as the picker seeds from
    /// the focused pane: the seed is resolved on the host, where the session's
    /// working directory actually lives.
    pub async fn cwd_list(
        &self,
        dir: Option<&std::path::Path>,
        show_hidden: bool,
        session: Option<Uuid>,
    ) -> Result<instance_client::RemoteDirectory> {
        match self {
            Self::Local(_) => {
                let seed = match dir {
                    Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
                    _ => std::env::current_dir().unwrap_or_default(),
                };
                let listing =
                    directory_list::list_directories(&seed, show_hidden).ok_or_else(|| {
                        anyhow!("Not a directory on this machine: {}", seed.display())
                    })?;
                Ok(instance_client::RemoteDirectory {
                    dir: listing.dir.to_string_lossy().to_string(),
                    parent: listing.parent,
                    entries: listing
                        .entries
                        .into_iter()
                        .map(|(name, path)| instance_client::RemoteDirEntry {
                            name,
                            path: path.to_string_lossy().to_string(),
                        })
                        .collect(),
                })
            }
            Self::Remote(remote) => {
                instance_client::cwd_list(
                    &remote.target(),
                    dir.map(|dir| dir.to_string_lossy().to_string()).as_deref(),
                    show_hidden,
                    session.map(|id| id.to_string()).as_deref(),
                )
                .await
            }
        }
    }

    /// Move a session's working directory on the crab on screen (#3312), and
    /// answer the path it settled on.
    ///
    /// The local arm refuses for the same reason [`Self::models_switch`] does:
    /// this machine's `/cd` runs through the window's agent bridge, whose
    /// applier also owns the notice and the frame that follows the move. A
    /// second path here would apply the change twice or not at all.
    pub async fn cwd_set(&self, session: Uuid, path: &std::path::Path) -> Result<String> {
        match self {
            Self::Local(_) => Err(anyhow!(
                "a local /cd runs through the window's agent bridge, which applies it and repaints"
            )),
            Self::Remote(remote) => {
                instance_client::cwd_set(
                    &remote.target(),
                    &session.to_string(),
                    &path.to_string_lossy(),
                )
                .await
            }
        }
    }

    /// The topic grouping the rail organises by: topics, parents, the closed
    /// set and every icon (#3315).
    ///
    /// The local arm reads the ledger the same way `sessions::load_topics` and
    /// its siblings do, minus the images: this machine's icon files are read
    /// at paint time by `refresh_icon_images`, exactly as before. The remote
    /// arm takes the whole state over the wire, images included, because the
    /// window cannot read the host's icon store from its own disk.
    pub async fn topic_state(&self) -> Result<instance_client::RemoteTopicState> {
        match self {
            Self::Local(local) => {
                // One context, the same one `sessions()` builds, so the local
                // arm reads the ledger the local loader reads (#3315).
                let context = local.context().await?;
                let repo = crate::db::repository::SessionRepository::new(context.pool());
                let (topics, parents, closed, icons) = (
                    repo.topic_enabled_ids().await,
                    repo.topic_parents().await,
                    repo.closed_ids().await,
                    repo.topic_icons().await,
                );
                Ok(instance_client::RemoteTopicState {
                    topics: topics?,
                    parents: parents?,
                    closed: closed?,
                    icons: icons?,
                    images: Vec::new(),
                })
            }
            Self::Remote(remote) => instance_client::topic_state(&remote.target()).await,
        }
    }

    /// The one-line preview under each rail row (#3335).
    ///
    /// Both arms go through the host's own preview builder, which is the point
    /// of the method: the local arm reads `messages` the way the rail always
    /// did, and the remote arm asks the peer's `session/previews`, which runs
    /// that same builder over there. Before it existed the window skipped the
    /// read on a paired crab, because running this machine's query over the
    /// host's ids can only answer nothing (#3316).
    ///
    /// Keys are the ids the caller asked for that have a line; a session with
    /// no conversation rows simply is not in the map, which is also the local
    /// behaviour.
    pub async fn previews(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>> {
        match self {
            Self::Local(local) => {
                let context = local.context().await?;
                let repo = crate::db::repository::MessageRepository::new(context.pool());
                let previews = repo.last_messages_for(ids).await?;
                Ok(previews
                    .into_iter()
                    .map(|(id, p)| {
                        (
                            id,
                            crate::ui_core::session_preview::preview_line(&p.role, &p.text),
                        )
                    })
                    .collect())
            }
            Self::Remote(remote) => Ok(instance_client::session_previews(&remote.target(), ids)
                .await?
                .into_iter()
                .map(|p| (p.session, p.preview))
                .collect()),
        }
    }

    /// Make one attachment's bytes readable by the crab on screen, and answer
    /// the path the body should name (#3319).
    ///
    /// Local arm: the file is already here, so the path stands. Remote arm: the
    /// bytes travel (`blob/upload`) and the answer is the path the HOST wrote,
    /// because a marker naming this machine's disk is a path the host cannot
    /// open. A file over the ceiling is refused before it is read.
    ///
    /// The remote arm drives itself on the remote runtime ([`Self::run`]): the
    /// read and the post both need a Tokio reactor, and the window awaits this
    /// on gpui's executor, which has none. Awaited bare, it panicked and took
    /// the window down on the first photo attached to a remote chat (#3378).
    pub async fn upload_attachment(&self, path: &Path) -> Result<PathBuf> {
        match self {
            Self::Local(_) => Ok(path.to_path_buf()),
            Self::Remote(_) => {
                let path = path.to_path_buf();
                self.clone()
                    .run("remote-upload", move |crab| async move {
                        let remote = crab.require_remote()?;
                        let bytes = tokio::fs::read(&path).await.with_context(|| {
                            format!("{} could not be read for the host", path.display())
                        })?;
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "attachment.bin".to_string());
                        instance_client::upload_blob(&remote.target(), &name, &bytes).await
                    })
                    .await
            }
        }
    }

    /// Bring one of the host's files here as a copy, so this machine can draw
    /// it (#3321).
    ///
    /// A preview needs a path: the image decoder, the video poster probe and
    /// the document parser all take one, and none of them can read a socket.
    /// The local arm is the identity (the file is already here); the remote arm
    /// asks `blob/fetch`, which the host answers only for a path its own rows
    /// name, and writes what comes back under `remote_cache/<host>/`. Refusals
    /// surface with the host's own reason, because "not named", "too large" and
    /// "not there" are three different fixes.
    pub async fn fetch_attachment(&self, session: uuid::Uuid, path: &Path) -> Result<PathBuf> {
        match self {
            Self::Local(_) => Ok(path.to_path_buf()),
            Self::Remote(remote) => {
                let source = path.to_string_lossy().to_string();
                let (_, bytes) =
                    instance_client::fetch_blob(&remote.target(), session, &source).await?;
                let cached = crate::ui_core::remote_cache::store(
                    &crate::config::opencrabs_home(),
                    remote.target().base_url,
                    path,
                    &bytes,
                )
                .with_context(|| format!("{source} could not be cached here"))?;
                Ok(cached)
            }
        }
    }

    /// The host's plan for one session, already parsed on that side (#3321).
    ///
    /// The local arm resolves this machine's plan file; the remote arm reads
    /// `session/plan`, because the path depends on a project binding that only
    /// the host's database knows.
    pub async fn plan_document(&self, session: uuid::Uuid) -> Result<Option<serde_json::Value>> {
        match self {
            Self::Local(_) => {
                // The same resolution the window's own `spawn_plan_path` runs,
                // including the legacy flat dir, so a plan written by an older
                // binary still opens.
                let path = crate::utils::plan_files::plan_json_read_path(session).await;
                let plan = crate::utils::plan_files::load_plan_from_path(&path);
                // A plan that is not there is None, not a JSON null: the
                // window asks "is there a plan" and null would read as a
                // plan with no content in it.
                Ok(match plan {
                    Some(plan) => Some(serde_json::to_value(plan)?),
                    None => None,
                })
            }
            Self::Remote(remote) => instance_client::session_plan(&remote.target(), session).await,
        }
    }

    /// Hear one recorded take with the crab on screen (#3322).
    ///
    /// The microphone is on this machine and the STT chain is on the other
    /// one: `providers.stt` and the key behind it belong to the host, and a
    /// window that heard the take itself was transcribing with whichever
    /// engine this box happened to have (nothing, on a laptop). The answer is
    /// the words plus the path the HOST wrote the clip to, because a marker
    /// naming this machine's `voice/` folder is a path the host cannot open.
    ///
    /// The local arm refuses: this machine's own transcription lives in
    /// `voice_input`, which owns the microphone and the clip folder, and a
    /// second path through the same engine would be two answers to one take.
    pub async fn hear_take(&self, name: &str, wav: Vec<u8>) -> Result<(PathBuf, String)> {
        match self {
            Self::Local(_) => Err(anyhow!(
                "this machine transcribes its own takes in the window, not through the crab"
            )),
            Self::Remote(remote) => {
                instance_client::voice_transcribe(&remote.target(), name, &wav).await
            }
        }
    }

    /// Have the crab on screen read its own last answer aloud (#3322).
    ///
    /// The host synthesizes with the voices it is configured with, appends the
    /// clip to its own row and answers the bytes; they are cached here under
    /// `remote_cache/<host>/` so the player has a path it can open, exactly
    /// like a fetched preview.
    ///
    /// The local arm refuses for the same reason the model switch does: this
    /// machine's spoken reply runs in the window's agent bridge, which owns the
    /// row and the card that says one is coming.
    pub async fn speak_answer(&self, session: uuid::Uuid) -> Result<PathBuf> {
        match self {
            Self::Local(_) => Err(anyhow!(
                "a local spoken reply runs through the window's agent bridge, which owns its row"
            )),
            Self::Remote(remote) => {
                let (host_path, bytes) =
                    instance_client::voice_speak(&remote.target(), session).await?;
                let cached = crate::ui_core::remote_cache::store(
                    &crate::config::opencrabs_home(),
                    remote.target().base_url,
                    &host_path,
                    &bytes,
                )
                .with_context(|| format!("{} could not be cached here", host_path.display()))?;
                Ok(cached)
            }
        }
    }

    /// Who serves the configured channels, as the machine on screen reports it
    /// (#3316).
    ///
    /// The local arm reads this machine's locks; the remote arm asks the host,
    /// because a chip that described this machine while another crab is on
    /// screen was the bug.
    pub async fn channel_status(&self) -> Result<instance_client::RemoteChannelStatus> {
        match self {
            Self::Local(_) => {
                let locks = crate::config::profile::base_opencrabs_dir().join("locks");
                let profile = crate::config::profile::active_profile().unwrap_or("default");
                let config = crate::config::Config::current();
                let channels: Vec<String> =
                    crate::ui_core::channel_status::configured_channels_from(&config)
                        .iter()
                        .map(|channel| channel.name().to_string())
                        .collect();
                let ownership = crate::ui_core::channel_status::ownership_at(&locks, profile);
                Ok(instance_client::RemoteChannelStatus {
                    channels,
                    ownership,
                })
            }
            Self::Remote(remote) => instance_client::channel_status(&remote.target()).await,
        }
    }

    /// The crab's Mission Control: inbox, activity, schedule and analytics
    /// for `window` (#3394).
    ///
    /// One loader, two places it runs: the local arm reads this machine's
    /// ledger with `mission_control::snapshot::load_at`, the remote arm asks
    /// the host's `mission/snapshot`, which runs the same reads on the host's
    /// own pool. A pairing without `a2a:manage` is refused by the host's scope
    /// gate, and the error says so ([`refusal_line`]).
    pub async fn mission_control(
        &self,
        window: crate::brain::mission_control::TimeWindow,
    ) -> Result<crate::brain::mission_control::snapshot::Snapshot> {
        match self {
            Self::Local(local) => {
                crate::brain::mission_control::snapshot::load_at(&local.db_path, window).await
            }
            Self::Remote(remote) => {
                instance_client::mission_snapshot(&remote.target(), window).await
            }
        }
    }

    /// Apply or reject one proposal in the crab's Mission Control inbox, and
    /// answer the tool's message (#3401).
    ///
    /// One decision, two places it runs: the local arm runs
    /// `mission_control::decide::decide` on this machine's files with the
    /// running agent's `registry`, which the caller passes because this type
    /// owns no agent (the [`Self::models`] rule); the remote arm asks the
    /// host's `mission/decide`, which runs that same decision on the host's
    /// own registry and files, and ignores `registry`. `a2a:manage` on the
    /// host.
    pub async fn decide_proposal(
        &self,
        registry: Option<std::sync::Arc<crate::brain::tools::ToolRegistry>>,
        id: &str,
        kind: crate::brain::mission_control::McInboxKind,
        decision: crate::brain::mission_control::decide::Decision,
    ) -> Result<String> {
        match self {
            Self::Local(_) => {
                let registry = registry.ok_or_else(|| {
                    anyhow!("the agent is not running, so no proposal can be installed live")
                })?;
                crate::brain::mission_control::decide::decide(registry, id, &kind, decision)
                    .map_err(|e| anyhow!(e))
            }
            Self::Remote(remote) => {
                instance_client::mission_decide(&remote.target(), id, kind, decision).await
            }
        }
    }

    /// The crab's usage ledger for `period`, built as the view the screen
    /// paints (#3394).
    ///
    /// The local arm runs `usage::loader::usage_view` on this machine's
    /// ledger; the remote arm asks the host's `usage/view`, which runs that
    /// same loader on its own pool. Behind `a2a:manage` on the host, like
    /// [`Self::mission_control`]: it is the owner's spend.
    pub async fn usage(
        &self,
        period: crate::ui_core::usage::data::Period,
    ) -> Result<crate::ui_core::usage::view_model::UsageViewModel> {
        match self {
            Self::Local(local) => {
                crate::ui_core::usage::loader::usage_view(&local.db_path, period).await
            }
            Self::Remote(remote) => instance_client::usage_view(&remote.target(), period).await,
        }
    }

    /// The files one of the crab's sessions tracked, for the rail's Files
    /// card (#3367).
    ///
    /// One reader, two places it runs: the local arm opens this machine's
    /// ledger with `services::session_files::list_at`, the remote arm asks
    /// the host's `session/files`, which runs that same reader on the host's
    /// own pool. A path and a size per row; `a2a:read` on the host.
    pub async fn session_files(
        &self,
        session_id: Uuid,
    ) -> Result<Vec<crate::services::session_files::TrackedFile>> {
        match self {
            Self::Local(local) => {
                crate::services::session_files::list_at(&local.db_path, session_id).await
            }
            Self::Remote(remote) => {
                instance_client::session_files(&remote.target(), session_id).await
            }
        }
    }

    /// The crab's skills, in its loader's order (#3399).
    ///
    /// One loader, two places it runs: the local arm reads this machine's
    /// skill directories with `brain::skills::load_all_skills`, the remote
    /// arm asks the host's `skills/list`, which runs that same loader on the
    /// host. `a2a:read` on the host: a pick is run through the crab's send.
    pub async fn skills(&self) -> Result<Vec<crate::brain::skills::Skill>> {
        match self {
            Self::Local(_) => Ok(crate::brain::skills::load_all_skills()),
            Self::Remote(remote) => instance_client::skills_list(&remote.target()).await,
        }
    }

    /// One project organizer action on the crab, and the organizer read
    /// back (#3400).
    ///
    /// One executor, two places it runs: the local arm opens this machine's
    /// ledger with `services::project_screen::run_at`, the remote arm asks
    /// the host's `projects/list` (a `Refresh`) or `projects/update` (every
    /// write), which run that same executor on the host's own pool. Both are
    /// `a2a:manage` on the host, and a refusal says so ([`refusal_line`]).
    pub async fn projects(
        &self,
        action: crate::services::project_screen::ProjectAction,
    ) -> Result<crate::services::project_screen::ProjectsData> {
        match self {
            Self::Local(local) => {
                crate::services::project_screen::run_at(&local.db_path, action).await
            }
            Self::Remote(remote) => instance_client::projects(&remote.target(), &action).await,
        }
    }

    /// What the crab on screen is running right now (#3323).
    ///
    /// The local arm refuses with a sentence instead of answering: the local
    /// surfaces already read the background manager directly, and a window
    /// that had one source for both would be a source that could drift.
    pub async fn background_tasks(
        &self,
        session: Option<Uuid>,
    ) -> Result<Vec<instance_client::RemoteBackgroundTask>> {
        match self {
            Self::Local(_) => Err(anyhow!(
                "the tasks of this machine are read from its own manager"
            )),
            Self::Remote(remote) => {
                let session = session.map(|id| id.to_string());
                instance_client::running_tasks(&remote.target(), session.as_deref()).await
            }
        }
    }

    /// The tail of one remote task's output (#3323).
    pub async fn task_output(
        &self,
        session: Uuid,
        task: Uuid,
    ) -> Result<instance_client::RemoteTaskOutput> {
        match self {
            Self::Local(_) => Err(anyhow!(
                "the output of this machine's tasks is read from its own files"
            )),
            Self::Remote(remote) => {
                instance_client::task_output(
                    &remote.target(),
                    &session.to_string(),
                    &task.to_string(),
                )
                .await
            }
        }
    }

    /// Toggle one picture on one stored row, the row menu's React (#3367).
    /// Answers whether the reaction is there afterwards.
    ///
    /// Both arms run `MessageService::toggle_reaction`: this machine's over
    /// its ledger, a paired crab's on the host behind `message/react`, which
    /// a `read,send` pairing may call. A row that does not exist is an error
    /// on both arms.
    pub async fn toggle_reaction(&self, message_id: Uuid, emoji: &str) -> Result<bool> {
        match self {
            Self::Local(local) => MessageService::new(local.context().await?)
                .toggle_reaction(message_id, emoji)
                .await?
                .ok_or_else(|| anyhow!("Message not found: {message_id}")),
            Self::Remote(remote) => {
                instance_client::react(&remote.target(), &message_id.to_string(), emoji).await
            }
        }
    }

    /// Drop every row after `message_id` in `session_id`, the cut an edited
    /// message makes before its rewrite is sent (#2826, #3367). The edited
    /// row stays. Answers how many rows went.
    ///
    /// Both arms run `MessageService::truncate_after_message`: this
    /// machine's over its ledger, a paired crab's on the host behind
    /// `session/truncate-after`, which needs `a2a:manage`. A row that is not
    /// one of that session's is an error on both arms, and nothing goes.
    pub async fn truncate_after(&self, session_id: Uuid, message_id: Uuid) -> Result<usize> {
        match self {
            Self::Local(local) => MessageService::new(local.context().await?)
                .truncate_after_message(session_id, message_id)
                .await?
                .ok_or_else(|| anyhow!("Message not found in session {session_id}: {message_id}")),
            Self::Remote(remote) => {
                instance_client::truncate_after(
                    &remote.target(),
                    &session_id.to_string(),
                    &message_id.to_string(),
                )
                .await
            }
        }
    }

    /// Open an empty conversation and answer its id: the window's New
    /// (#3396). Titled `title`, or "New Chat" when it names none, the title
    /// both crabs give a fresh session.
    ///
    /// A paired crab is asked with `session/create`, which a `read,send`
    /// pairing may call: the session exists on the host before the first
    /// message, so the window opens it and the send names it.
    pub async fn create_session(&self, title: Option<&str>) -> Result<Uuid> {
        match self {
            Self::Local(local) => {
                let title = title
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .unwrap_or(NEW_SESSION_TITLE);
                Ok(local
                    .sessions()
                    .await?
                    .create_session(Some(title.to_string()))
                    .await?
                    .id)
            }
            Self::Remote(remote) => {
                let id = instance_client::create_session(&remote.target(), title).await?;
                Uuid::parse_str(&id)
                    .map_err(|_| anyhow!("the crab answered a session id that is no UUID"))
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

    /// Move `child` under `parent`, or back to the top level with `None`
    /// (#3376): the rail menu's "Move to top level".
    pub async fn move_topic(&self, child: Uuid, parent: Option<Uuid>) -> Result<()> {
        match self {
            Self::Local(local) => Ok(local.sessions().await?.move_topic(child, parent).await?),
            Self::Remote(remote) => {
                let parent = parent.map(|p| p.to_string());
                instance_client::move_session(
                    &remote.target(),
                    &child.to_string(),
                    parent.as_deref(),
                )
                .await
            }
        }
    }

    /// Set a session's icon, or clear it with `None` (#3376): the rename and
    /// new-topic prompts' picker.
    pub async fn set_session_icon(&self, id: Uuid, icon: Option<&str>) -> Result<()> {
        match self {
            Self::Local(local) => local.sessions().await?.set_session_icon(id, icon).await,
            Self::Remote(remote) => {
                instance_client::set_icon(&remote.target(), &id.to_string(), icon).await
            }
        }
    }

    /// Pin or unpin one session, the rail's Pin (#3409).
    ///
    /// Both arms run `SessionService::set_favorite`: this machine's over its
    /// own sidecar, a paired crab's on the host behind `session/pin`, which
    /// needs `a2a:manage`. A pin made here on a paired crab's row is the
    /// host's, so it shows on the host's own rail too.
    pub async fn set_favorite(&self, id: Uuid, pinned: bool) -> Result<()> {
        match self {
            Self::Local(local) => local.sessions().await?.set_favorite(id, pinned).await,
            Self::Remote(remote) => {
                instance_client::set_pin(&remote.target(), &id.to_string(), pinned).await
            }
        }
    }

    /// One session's info panel, `None` when the crab has no such session
    /// (#3410): the chat menu's View info.
    ///
    /// Both arms run `SessionService::topic_info`: this machine's over its
    /// ledger, a paired crab's on the host behind `session/topic-info`, which
    /// `a2a:read` opens, like the topic grouping the strip already reads.
    pub async fn topic_info(
        &self,
        id: Uuid,
    ) -> Result<Option<crate::services::session::TopicInfo>> {
        match self {
            Self::Local(local) => local.sessions().await?.topic_info(id).await,
            Self::Remote(remote) => instance_client::topic_info(&remote.target(), id).await,
        }
    }

    /// Close a topic, or reopen it with `false` (#3410): the chat menu's
    /// Close topic.
    ///
    /// Both arms run `SessionService::set_closed`: this machine's over its
    /// ledger, a paired crab's on the host behind `session/close`, which needs
    /// `a2a:manage`. The closed set is read back through [`Self::topic_state`].
    pub async fn set_closed(&self, id: Uuid, closed: bool) -> Result<()> {
        match self {
            Self::Local(local) => local.sessions().await?.set_closed(id, closed).await,
            Self::Remote(remote) => {
                instance_client::set_closed(&remote.target(), &id.to_string(), closed).await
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
    /// reply lands in the session on screen (#3133). A session born on the
    /// host has no context yet, so its id rides along for the host to bind
    /// one to it (#3375).
    pub async fn send_turn(
        &self,
        text: &str,
        context_id: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<SentTask> {
        instance_client::send(&self.target(), text, context_id, session_id).await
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

/// A reaction read that failed is no chips, said in the log (#2825): the
/// sidecar table can be one migration behind a reader, and a decoration on a
/// row must never cost the rows.
fn reactions_or_none(
    read: Result<HashMap<Uuid, Vec<(String, usize)>>>,
) -> HashMap<Uuid, Vec<(String, usize)>> {
    read.unwrap_or_else(|e| {
        tracing::warn!("reactions load: {e:#}");
        HashMap::new()
    })
}

/// The line a screen prints when the crab on screen would not serve it
/// (#3394).
///
/// A screen read from a paired crab fails three ways that mean different
/// things to the reader: the pairing lacks the scope (the host's own refusal,
/// kept verbatim, with the way out), the host runs a build without the method,
/// or the read itself broke. Printed as-is by the screen, so a refusal never
/// reads as an empty panel.
pub fn refusal_line(what: &str, err: &anyhow::Error) -> String {
    match instance_client::failure_of(err) {
        Some(instance_client::Failure::Unauthorized) => format!(
            "the crab refused {what}: {err}. It shows its owner data only to a pairing with \
             a2a:manage; pair again with a code that includes it \
             (opencrabs connect --scopes read,send,manage)."
        ),
        Some(instance_client::Failure::MethodNotFound) => format!(
            "the crab does not serve {what}: it runs a version without it. Update the crab \
             to read it from here."
        ),
        _ => format!("{what} could not be read: {err:#}"),
    }
}

/// A `session/list` row as the `Session` the rail paints.
///
/// The wire carries what the rail draws (id, title, stamps, model) and the
/// project the host files the row under (#3409); every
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
    // The host's project (#3409); an id that is no UUID is no project.
    session.project_id = remote
        .project_id
        .as_deref()
        .and_then(|p| Uuid::parse_str(p).ok());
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
