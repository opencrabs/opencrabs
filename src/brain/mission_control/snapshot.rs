//! Everything one Mission Control screen draws, read once (#2426, #3394).
//!
//! The window's screen and the A2A host's `mission/snapshot` read the same
//! four services through [`read_from_pool`], so a paired window shows the
//! host's panels from the host's own loader rather than from a second copy
//! that could tell a different story. The struct travels as JSON, which is
//! why every type it holds derives serde.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::types::{McActivity, McAnalytics, McInboxItem, McScheduleItem, TimeWindow};
use super::{ACTIVITY_LIMIT, activity_service, analytics_service, inbox_service, schedule_service};
use crate::db::{Database, Pool};

/// The four panels' data, and the analytics window it was read for.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    /// RSI proposals waiting on a decision, newest first.
    pub inbox: Vec<McInboxItem>,
    /// Recent RSI activity, newest first.
    pub activity: Vec<McActivity>,
    /// Every cron job, enabled and paused.
    pub schedule: Vec<McScheduleItem>,
    /// Usage and reliability numbers for the analytics window.
    pub analytics: McAnalytics,
    /// The window those analytics were read for.
    pub window: TimeWindow,
}

/// The four reads, given a pool. The host answers `mission/snapshot` from
/// its own pool through this, and a test points it at an in-memory ledger.
pub async fn read_from_pool(pool: Pool, window: TimeWindow) -> Snapshot {
    Snapshot {
        inbox: inbox_service::list(),
        activity: activity_service::recent(ACTIVITY_LIMIT),
        schedule: schedule_service::list(pool.clone()).await,
        analytics: analytics_service::summary(pool, window).await,
        window,
    }
}

/// Open the ledger at `db_path` and read the snapshot for `window`.
///
/// `Database::connect` runs pragmas and never migrations, so a reader cannot
/// race the daemon that owns the schema. This is the local arm of
/// `CrabSource::mission_control`.
pub async fn load_at(db_path: &Path, window: TimeWindow) -> Result<Snapshot> {
    let db = Database::connect(db_path)
        .await
        .with_context(|| format!("db connect: {}", db_path.display()))?;
    Ok(read_from_pool(db.pool().clone(), window).await)
}
