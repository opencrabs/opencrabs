//! The Files card's listing: the files one session tracked (#2320, #3367).
//!
//! The window's Files screen and the A2A host's `session/files` run the same
//! reader through [`list_on_pool`], so a paired window lists the host's rows
//! with the host's own service call rather than a second copy that could
//! drift. A row is a path and a size, nothing else: the tracked row's
//! `content` column stays where it is, and nothing here reads a file off the
//! disk, so the only input a peer controls is which session to list.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{Database, Pool};
use crate::services::{FileService, ServiceContext};

/// One row of the Files screen: the tracked path and its size when tracked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedFile {
    pub path: PathBuf,
    pub size: Option<i64>,
}

/// The files `session_id` tracked on `pool`, newest first, the ledger's
/// order. The host answers `session/files` from its own pool through this.
pub async fn list_on_pool(pool: Pool, session_id: Uuid) -> anyhow::Result<Vec<TrackedFile>> {
    let files = FileService::new(ServiceContext::new(pool))
        .list_files_for_session(session_id)
        .await?;
    Ok(files
        .into_iter()
        .map(|f| TrackedFile {
            path: f.path,
            size: f.size,
        })
        .collect())
}

/// Open the ledger at `db_path` and list `session_id`'s files on it.
///
/// `Database::connect` runs pragmas and never migrations, so the read cannot
/// race the daemon that owns the schema. This is the local arm of
/// `CrabSource::session_files`.
pub async fn list_at(db_path: &Path, session_id: Uuid) -> anyhow::Result<Vec<TrackedFile>> {
    let db = Database::connect(db_path).await?;
    list_on_pool(db.pool().clone(), session_id).await
}
