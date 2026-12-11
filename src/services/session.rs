//! Session Service
//!
//! Provides business logic for session management operations.

use crate::db::{
    models::{Session, TitleSource},
    repository::{
        AttachTopicError, HintDismissalRepository, SessionFavoritesRepository, SessionListOptions,
        SessionRepository, UsageLedgerRepository,
    },
};
use crate::services::ServiceContext;
use anyhow::{Context, Result};
use chrono::Utc;
use uuid::Uuid;

/// What the topic info panel shows (#2304): read once per open, never edited.
/// One shape for both crabs (#3410): the window reads it from its own ledger
/// and a host answers it for a paired window over `session/topic-info`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopicInfo {
    pub id: Uuid,
    /// The parent's title, `None` for a session that is not a topic or a
    /// parent with no title.
    pub parent_title: Option<String>,
    /// Unix seconds.
    pub created_at: i64,
    pub messages: i64,
}

/// Service for managing sessions
#[derive(Clone)]
pub struct SessionService {
    context: ServiceContext,
}

impl SessionService {
    /// Create a new session service
    pub fn new(context: ServiceContext) -> Self {
        Self { context }
    }

    /// Access the underlying database pool
    pub fn pool(&self) -> crate::db::Pool {
        self.context.pool()
    }

    /// Create a new session
    pub async fn create_session(&self, title: Option<String>) -> Result<Session> {
        self.create_session_with_provider(title, None, None, None)
            .await
    }

    /// Create a new session with explicit provider and model
    pub async fn create_session_with_provider(
        &self,
        title: Option<String>,
        provider_name: Option<String>,
        model: Option<String>,
        working_directory: Option<String>,
    ) -> Result<Session> {
        let repo = SessionRepository::new(self.context.pool());

        let session = Session {
            id: Uuid::new_v4(),
            title,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            archived_at: None,
            model,
            provider_name,
            token_count: 0,
            total_cost: 0.0,
            working_directory,
            auto_title_attempted: false,
            project_id: None,
            channel_chat_key: None,
            // A fresh row carries a placeholder, so the first turn may title it.
            title_source: crate::db::TitleSource::Template,
        };

        repo.create(&session)
            .await
            .context("Failed to create session")?;

        tracing::info!("Created new session: {}", session.id);
        Ok(session)
    }

    /// Atomically insert a channel session keyed on its stable `[chat:<id>]`
    /// identity (#1721). If another writer (another process sharing this
    /// database) already created a live session for the same chat key, that
    /// winner is returned so the caller's message routes into it instead of
    /// forking the chat into two parallel sessions.
    pub async fn insert_or_resolve_channel_session(
        &self,
        title: Option<String>,
        provider_name: Option<String>,
        model: Option<String>,
        working_directory: Option<String>,
        chat_key: &str,
    ) -> Result<Session> {
        self.insert_or_resolve_channel_session_reported(
            title,
            provider_name,
            model,
            working_directory,
            chat_key,
        )
        .await
        .map(|(session, _)| session)
    }

    /// Same as [`Self::insert_or_resolve_channel_session`], also reporting
    /// whether this call created the row (#2183). A caller that logs
    /// "created new channel session" needs to know which it was: the insert
    /// resolves an existing row for the same chat key, so the word "created"
    /// was printed on every message of a long-lived chat.
    pub async fn insert_or_resolve_channel_session_reported(
        &self,
        title: Option<String>,
        provider_name: Option<String>,
        model: Option<String>,
        working_directory: Option<String>,
        chat_key: &str,
    ) -> Result<(Session, bool)> {
        let repo = SessionRepository::new(self.context.pool());

        let session = Session {
            id: Uuid::new_v4(),
            title,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            archived_at: None,
            model,
            provider_name,
            token_count: 0,
            total_cost: 0.0,
            working_directory,
            auto_title_attempted: false,
            project_id: None,
            channel_chat_key: None,
            // A fresh row carries a placeholder, so the first turn may title it.
            title_source: crate::db::TitleSource::Template,
        };

        let (result, created) = repo
            .insert_or_resolve_channel_reported(&session, chat_key)
            .await
            .context("Failed to create channel session")?;

        tracing::info!(
            "{} channel session: {}",
            if created {
                "Created new"
            } else {
                "Resolved existing"
            },
            result.id
        );
        Ok((result, created))
    }

    /// Get a session by ID
    pub async fn get_session(&self, id: Uuid) -> Result<Option<Session>> {
        let repo = SessionRepository::new(self.context.pool());
        repo.find_by_id(id).await.context("Failed to get session")
    }

    /// Get a session by ID, returning an error if not found
    pub async fn get_session_required(&self, id: Uuid) -> Result<Session> {
        self.get_session(id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Session not found: {}", id))
    }

    /// List all sessions
    pub async fn list_sessions(&self, options: SessionListOptions) -> Result<Vec<Session>> {
        let repo = SessionRepository::new(self.context.pool());
        repo.list(options).await.context("Failed to list sessions")
    }

    /// Pin `session_id` to the top of the sessions dialog (idempotent). The
    /// pin lives in a sidecar table, so the session's `updated_at` is never
    /// nudged: unpinning returns it to its real recency slot.
    pub async fn favorite_session(&self, session_id: &str) -> Result<()> {
        SessionFavoritesRepository::new(self.context.pool())
            .add(session_id)
            .await
            .context("Failed to favorite session")
    }

    /// Unpin `session_id` (idempotent).
    pub async fn unfavorite_session(&self, session_id: &str) -> Result<()> {
        SessionFavoritesRepository::new(self.context.pool())
            .remove(session_id)
            .await
            .context("Failed to unfavorite session")
    }

    /// Pin or unpin one session, the rail's Pin (#3409). One writer for both
    /// crabs: the window runs it on this machine's ledger, and a host runs it
    /// for a paired window behind `session/pin`, so a pin made from either
    /// lands in the same sidecar the sessions dialog reads.
    pub async fn set_favorite(&self, id: Uuid, pinned: bool) -> Result<()> {
        let sid = id.to_string();
        if pinned {
            self.favorite_session(&sid).await
        } else {
            self.unfavorite_session(&sid).await
        }
    }

    /// The full pin set, as session ids.
    pub async fn session_favorites(&self) -> Result<Vec<String>> {
        SessionFavoritesRepository::new(self.context.pool())
            .all()
            .await
    }

    /// Hint ids the reader has hidden, while still inside their window (#3120).
    ///
    /// The hint engine has no database of its own: it decides from state handed
    /// to it, so this is where a frontend gets that state. An error is not fatal
    /// to the caller, which shows every hint rather than none.
    pub async fn hint_dismissals(&self) -> Result<Vec<String>> {
        HintDismissalRepository::new(self.context.pool())
            .active()
            .await
    }

    /// Hide one hint for `days`, so the row stops printing it.
    pub async fn dismiss_hint(&self, hint_id: &str, days: i64) -> Result<()> {
        HintDismissalRepository::new(self.context.pool())
            .dismiss(hint_id, days)
            .await
    }

    /// Update a session
    pub async fn update_session(&self, session: &Session) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());

        // Update the updated_at timestamp
        let mut updated_session = session.clone();
        updated_session.updated_at = Utc::now();

        repo.update(&updated_session)
            .await
            .context("Failed to update session")?;

        tracing::debug!("Updated session: {}", session.id);
        Ok(())
    }

    /// Rename a session on the user's behalf.
    ///
    /// Every caller is a name the user typed (`/rename`, the `rename_session`
    /// tool, the TUI prompt), so the row is marked [`TitleSource::Manual`] and
    /// no automatic path may overwrite it (#2956). The auto-title model uses
    /// [`Self::update_session_title_with_source`] instead.
    pub async fn update_session_title(&self, id: Uuid, title: Option<String>) -> Result<()> {
        self.update_session_title_with_source(id, title, TitleSource::Manual)
            .await
    }

    /// Write a session title and record who chose it (#2956).
    ///
    /// The source decides what may happen to the title later: only `Auto` is
    /// eligible for the drift retitle, `Template` is a placeholder the first
    /// turn may replace, and `Manual` is final.
    ///
    /// The row is written back with the `updated_at` that was loaded, so a
    /// title change does not move the session on the rail (#3232).
    pub async fn update_session_title_with_source(
        &self,
        id: Uuid,
        title: Option<String>,
        source: TitleSource,
    ) -> Result<()> {
        let mut session = self.get_session_required(id).await?;
        session.title = title;
        session.title_source = source;

        let repo = SessionRepository::new(self.context.pool());
        repo.update(&session)
            .await
            .context("Failed to update session title")?;

        tracing::info!("Updated session title: {} (source {})", id, source.as_str());
        Ok(())
    }

    /// Update session usage statistics and record to the cumulative usage ledger.
    /// The ledger persists even when sessions are deleted.
    ///
    /// `provider` and `model` must be the pair that ACTUALLY SERVED the request
    /// (#807), which is why they are passed in rather than read back off the
    /// session row. Re-deriving them from the row attributed cost to whatever
    /// pair happened to be stored, so a row left inconsistent by a sticky
    /// fallback or a partial switch (#705) minted a permanent ledger entry for
    /// a request that never happened, e.g. a Xiaomi row naming a GLM model. It
    /// also credited a fallback's work and spend to the primary that did not
    /// serve it. The ledger is append-only, so each such row is permanent.
    ///
    /// `cache_read_tokens` is the provider-reported cache-read count for the
    /// same turn. It rides along to the ledger so the By Model card can show
    /// the cache share of a model's tokens (#2027); `None` means the turn
    /// reported no cache usage, which is a different fact from a zero.
    #[allow(clippy::too_many_arguments)]
    pub async fn update_session_usage(
        &self,
        id: Uuid,
        token_count: i64,
        cost: f64,
        provider: &str,
        model: &str,
        cache_read_tokens: Option<i64>,
        prompt_tokens: Option<i64>,
    ) -> Result<()> {
        // Atomic increment, not read-modify-write (#2180). The old shape loaded
        // the row, added in Rust and wrote the whole row back, so two turns
        // finishing on the same session at the same time lost one increment
        // with no error. Overlapping inbound turns are exactly when that
        // happens, which is why the loss went unnoticed for so long: the
        // counter just came out lower than the ledger said.
        let repo = SessionRepository::new(self.context.pool());
        repo.update_stats(id, token_count, cost)
            .await
            .context("Failed to update session usage")?;

        // Append to cumulative usage ledger (never deleted)
        let ledger = UsageLedgerRepository::new(self.context.pool());
        if let Err(e) = ledger
            .record(
                &id.to_string(),
                provider,
                model,
                token_count,
                cost,
                cache_read_tokens,
                prompt_tokens,
            )
            .await
        {
            tracing::warn!("Failed to record usage to ledger: {}", e);
        }

        tracing::debug!(
            "Updated session usage: {} (+{} tokens, +${:.4})",
            id,
            token_count,
            cost
        );
        Ok(())
    }

    /// Update session working directory.
    ///
    /// `updated_at` is left alone on purpose (#3232): a directory change is
    /// not activity, and the rail sorts on that stamp, so stamping it here
    /// jumped the whole project family to the top of the rail on every `/cd`.
    pub async fn update_session_working_directory(
        &self,
        id: Uuid,
        dir: Option<String>,
    ) -> Result<()> {
        use crate::db::interact_err;
        use rusqlite::params;

        let id_str = id.to_string();
        self.context
            .pool()
            .get()
            .await
            .context("Failed to get connection")?
            .interact(move |conn| {
                conn.execute(
                    "UPDATE sessions SET working_directory = ?1 WHERE id = ?2",
                    params![dir, id_str],
                )
            })
            .await
            .map_err(interact_err)?
            .context("Failed to update session working directory")?;
        Ok(())
    }

    /// Mark that auto-title generation has been attempted for this session.
    /// Prevents re-triggering auto-title on subsequent messages.
    pub async fn mark_auto_title_attempted(&self, id: Uuid) -> Result<()> {
        use crate::db::interact_err;
        use rusqlite::params;

        let id_str = id.to_string();
        self.context
            .pool()
            .get()
            .await
            .context("Failed to get connection")?
            .interact(move |conn| {
                conn.execute(
                    "UPDATE sessions SET auto_title_attempted = 1 WHERE id = ?1",
                    params![id_str],
                )
            })
            .await
            .map_err(interact_err)?
            .context("Failed to mark auto_title_attempted")?;
        Ok(())
    }

    /// Reset the auto-title attempt flag so the next user message can
    /// re-trigger auto-title generation. Called from the background task
    /// when the title-generation LLM call failed — without this the
    /// session would stay stuck on its default channel-generated title
    /// forever, because the attempt flag is set BEFORE the LLM call to
    /// prevent race conditions. Issue #118.
    pub async fn reset_auto_title_attempted(&self, id: Uuid) -> Result<()> {
        use crate::db::interact_err;
        use rusqlite::params;

        let id_str = id.to_string();
        self.context
            .pool()
            .get()
            .await
            .context("Failed to get connection")?
            .interact(move |conn| {
                conn.execute(
                    "UPDATE sessions SET auto_title_attempted = 0 WHERE id = ?1",
                    params![id_str],
                )
            })
            .await
            .map_err(interact_err)?
            .context("Failed to reset auto_title_attempted")?;
        Ok(())
    }

    /// Archive a session
    pub async fn archive_session(&self, id: Uuid) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.archive(id)
            .await
            .context("Failed to archive session")?;

        tracing::info!("Archived session: {}", id);
        Ok(())
    }

    /// Unarchive a session
    pub async fn unarchive_session(&self, id: Uuid) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.unarchive(id)
            .await
            .context("Failed to unarchive session")?;

        tracing::info!("Unarchived session: {}", id);
        Ok(())
    }

    /// Rename a session or topic in place, as the window's rename prompt
    /// does: the title is the human's (`title_source = manual`) and
    /// `updated_at` stays where it was, so the row keeps its place on the
    /// rail. Only the two columns move, so a turn writing the same row's
    /// usage at the same moment is not overwritten by a stale copy.
    pub async fn rename_session(&self, id: Uuid, title: &str) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.rename(id, title).await
    }

    /// Delete a session permanently
    pub async fn delete_session(&self, id: Uuid) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.delete(id).await.context("Failed to delete session")?;

        tracing::info!("Deleted session: {}", id);
        Ok(())
    }

    /// Create a topic under `parent` and answer its id. The parent's topics
    /// switch on in the same write; a parent that is itself a topic is
    /// refused by the depth trigger and comes back as the error.
    pub async fn create_topic(&self, parent: Uuid, title: &str) -> Result<Uuid> {
        let repo = SessionRepository::new(self.context.pool());
        let id = repo.create_topic(parent, title).await?;
        tracing::info!("Created topic {} under session {}", id, parent);
        Ok(id)
    }

    /// Attach an existing session as a topic of `parent`, transcript
    /// untouched. A guard refusal comes back as its own variant, so a caller
    /// can tell the human why instead of showing a constraint error.
    pub async fn attach_topic(&self, child: Uuid, parent: Uuid) -> Result<(), AttachTopicError> {
        let repo = SessionRepository::new(self.context.pool());
        repo.attach_topic(child, parent).await?;
        tracing::info!("Attached session {} as a topic of {}", child, parent);
        Ok(())
    }

    /// Move a session under `parent`, or back to the top level with `None`,
    /// transcript untouched (#3376). Unlike [`Self::attach_topic`] a topic of
    /// another group is taken out of it: that is what moving is. The guards
    /// that keep topics one level deep still refuse with their own variant.
    pub async fn move_topic(
        &self,
        child: Uuid,
        parent: Option<Uuid>,
    ) -> Result<(), AttachTopicError> {
        let repo = SessionRepository::new(self.context.pool());
        match parent {
            Some(parent) => repo.move_topic(child, parent).await?,
            None => repo.detach_topic(child).await?,
        }
        tracing::info!("Moved session {} under {:?}", child, parent);
        Ok(())
    }

    /// Set one session's icon, root or topic, or clear it back to the default
    /// mark with `None` (#3376). The value is stored as given; a caller that
    /// takes it from outside this machine checks it first.
    pub async fn set_session_icon(&self, id: Uuid, icon: Option<&str>) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.set_topic_icon(id, icon).await
    }

    /// One session's info panel (#2304), `None` when the session does not
    /// exist. A session that is not a topic reports no parent. The window's
    /// panel and the host's `session/topic-info` both read it here (#3410).
    pub async fn topic_info(&self, id: Uuid) -> Result<Option<TopicInfo>> {
        let repo = SessionRepository::new(self.context.pool());
        let Some((parent, created_at, messages)) = repo.topic_info(id).await? else {
            return Ok(None);
        };
        let parent_title = match parent {
            Some(p) => repo.find_by_id(p).await?.and_then(|s| s.title),
            None => None,
        };
        Ok(Some(TopicInfo {
            id,
            parent_title,
            created_at,
            messages,
        }))
    }

    /// Close a topic, or reopen it (#2305). A closed topic stays readable and
    /// refuses new turns until reopened. The window's Close topic and the
    /// host's `session/close` both write it here (#3410).
    pub async fn set_closed(&self, id: Uuid, closed: bool) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.set_closed(id, closed).await
    }

    /// Turn topics on or off for one session. Only the flag moves: existing
    /// topics stay where they are (folding them home is
    /// [`Self::merge_topics`]).
    pub async fn set_topics_enabled(&self, id: Uuid, enabled: bool) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.set_topics_enabled(id, enabled).await
    }

    /// Fold every live topic of `parent` back into it and switch topics off,
    /// in one transaction. Answers how many topics came home.
    pub async fn merge_topics(&self, parent: Uuid) -> Result<usize> {
        let repo = SessionRepository::new(self.context.pool());
        let merged = repo.merge_topics_into_parent(parent).await?;
        tracing::info!("Merged {} topic(s) into session {}", merged, parent);
        Ok(merged)
    }

    /// Write `provider/model` to every non-archived session (#468 scope-all,
    /// shared semantics with the CLI --all path): rows already on the pair
    /// are skipped, archived rows are never touched. Returns how many rows
    /// changed. Implemented as one bulk UPDATE (#1367) so `updated_at` is
    /// never stamped — recency ordering and title-suffix lookups survive.
    /// Live sessions apply the pair on their next message via the
    /// existing sync path.
    /// Sessions an apply-to-all for this pair would change, for the confirmation prompt (#2042).
    pub async fn count_provider_model_all_sessions(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<usize> {
        SessionRepository::new(self.context.pool())
            .count_provider_model_for_all(provider.to_string(), model.to_string())
            .await
            .context("Failed to count sessions for apply-to-all")
    }

    pub async fn set_provider_model_all_sessions(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<usize> {
        let repo = SessionRepository::new(self.context.pool());
        let updated = repo
            .set_provider_model_for_all(provider.to_string(), model.to_string())
            .await
            .context("Failed to bulk-set provider/model on sessions")?;
        if updated > 0 {
            tracing::info!(
                updated,
                provider,
                model,
                "scope-all (#468): wrote pair, updated_at preserved (#1367)"
            );
        }
        Ok(updated)
    }

    /// Find most recent non-archived session by exact title (used for persistent channel sessions).
    pub async fn find_session_by_title(&self, title: &str) -> Result<Option<Session>> {
        let repo = SessionRepository::new(self.context.pool());
        repo.find_by_title(title).await
    }

    /// Find the most recent non-archived session whose title ends with
    /// `suffix`. Channel handlers embed a stable platform id
    /// (e.g. `[chat:12345]`) as the title suffix on creation so a
    /// rename of the user-visible label still resolves to the same
    /// session row.
    /// The live session carrying this stable `[chat:<id>]` key (#2183). The
    /// key is the unique identity, so this is a direct lookup; the title
    /// suffix is only a proxy for it and misses an auto-renamed row.
    pub async fn find_session_by_channel_chat_key(&self, key: &str) -> Result<Option<Session>> {
        let repo = SessionRepository::new(self.context.pool());
        repo.find_by_channel_chat_key(key).await
    }

    pub async fn find_session_by_title_suffix(&self, suffix: &str) -> Result<Option<Session>> {
        let repo = SessionRepository::new(self.context.pool());
        repo.find_by_title_suffix(suffix).await
    }

    /// Give up a session's claim on its chat key without archiving it (#2186).
    pub async fn release_channel_chat_key(&self, id: Uuid) -> Result<()> {
        let repo = SessionRepository::new(self.context.pool());
        repo.release_channel_chat_key(id)
            .await
            .context("Failed to release session chat key")
    }

    /// Get the most recent active session
    pub async fn get_most_recent_session(&self) -> Result<Option<Session>> {
        let repo = SessionRepository::new(self.context.pool());
        let options = SessionListOptions {
            include_archived: false,
            limit: Some(1),
            offset: 0,
            query: None,
            include_subagents: false,
        };

        let sessions = repo.list(options).await?;
        Ok(sessions.into_iter().next())
    }

    /// Count total sessions (excluding archived)
    pub async fn count_sessions(&self) -> Result<i64> {
        let repo = SessionRepository::new(self.context.pool());
        repo.count(false).await.context("Failed to count sessions")
    }

    /// Count archived sessions
    pub async fn count_archived_sessions(&self) -> Result<i64> {
        let repo = SessionRepository::new(self.context.pool());
        repo.count(true)
            .await
            .context("Failed to count archived sessions")
    }

    /// Delete sub-agent sessions untouched for longer than `ttl_days`, along
    /// with every row keyed to them and their on-disk plan files. Returns how
    /// many were removed.
    ///
    /// `ttl_days == 0` disables the sweep. Sub-agent sessions are created one
    /// per `spawn_agent` and never revisited, so without this they accumulate
    /// indefinitely (#931).
    ///
    /// Plan files resolve through the session's project, so each session's
    /// paths are read BEFORE its row is deleted — afterwards the lookup would
    /// silently fall back to the wrong directory and leave the files behind.
    pub async fn prune_expired_subagent_sessions(&self, ttl_days: u32) -> Result<usize> {
        if ttl_days == 0 {
            return Ok(0);
        }
        let cutoff = Utc::now().timestamp() - (ttl_days as i64) * 86_400;
        let repo = SessionRepository::new(self.context.pool());
        let expired = repo
            .subagent_sessions_older_than(cutoff)
            .await
            .context("Failed to list expired sub-agent sessions")?;
        if expired.is_empty() {
            return Ok(0);
        }

        let mut pruned = 0usize;
        for id in expired {
            // Resolve first, delete second — see the note above.
            let archive = crate::utils::plan_files::archive_dir(id).await;
            crate::utils::plan_files::discard_plan(id).await;
            if archive.exists()
                && let Err(e) = std::fs::remove_dir_all(&archive)
            {
                // Not fatal: the session row still goes, and a stale archive
                // directory is inert. Say so rather than dropping it silently.
                tracing::warn!(
                    "Failed to remove archived plans for sub-agent session {id} at {}: {e}",
                    archive.display()
                );
            }
            match repo.purge(id).await {
                Ok(()) => pruned += 1,
                Err(e) => tracing::warn!("Failed to purge sub-agent session {id}: {e:#}"),
            }
        }
        if pruned > 0 {
            tracing::info!("Pruned {pruned} sub-agent session(s) older than {ttl_days} day(s)");
        }
        Ok(pruned)
    }
}
