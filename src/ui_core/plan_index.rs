//! What a session's plan says that a session row draws (#2636, #2737).
//!
//! The GUI rail and the TUI session list answer the same two questions per
//! session: does a plan wait for the owner, and how far along is it. The plan
//! file resolution itself lives once in [`crate::utils::plan_files::PlanIndex`]
//! (#2715); this module adds the two paint answers on top of it, so neither
//! surface can word them differently.
//!
//! Nothing here draws. The index is file I/O plus the loader's own state rules,
//! which is why it can live in `ui_core` and be linked by a terminal frontend.

pub mod sweep;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use uuid::Uuid;

use crate::tui::plan::{PlanDocument, PlanStatus, TaskStatus};
use crate::utils::plan_files::{PlanStamp, md_path_for, plan_state};
use crate::utils::plan_mode::{DesignDoc, approve_blocker};

pub use crate::utils::plan_files::{PLAN_PREFIX, PLAN_SUFFIX, SWEEP_EVERY};

/// How long a plan file counts as live evidence after its own last write.
pub const FRESH_WINDOW: Duration = Duration::from_secs(30 * 60);

/// What a session's plan file says that a row draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlanEvidence {
    /// Written and waiting for the owner: the row rings.
    pub ready: bool,
    /// Whether `/execute` would go through right now: the plan passes the
    /// same test the command runs (#3514). A draft still being written is
    /// `ready` evidence but not approvable, so the rail holds its ring until
    /// the plan can actually be approved. The terminal keeps reading `ready`.
    pub approvable: bool,
    /// Approved, with a task in flight: the row spins.
    pub running: bool,
    /// The later mtime of the plan file and the design `.md` beside it,
    /// which is what "this plan" means for the ring's seen key: a new plan
    /// in the same session writes a new stamp, and so does a design filled
    /// in beside an untouched plan file, so the ring comes back for it even
    /// though the session id did not change.
    pub stamp: SystemTime,
}

/// The approve answer cached per design plan: the plan file's stamp, the
/// design `.md`'s stamp when it exists, and whether `/execute` would go.
/// Both stamps carry the length beside the mtime: a scaffold and the filled
/// design written inside one coarse kernel tick share an mtime, and keyed on
/// it alone the cache kept answering "not approvable" (#3528).
type ApproveCache = HashMap<PathBuf, (PlanStamp, Option<PlanStamp>, bool)>;

/// The two paint answers both surfaces ask of the shared plan index.
///
/// Resolution, caching and the filter classification come from
/// [`crate::utils::plan_files::PlanIndex`]; what lives here is the decision a
/// row draws, which has to match between the rail card and the terminal row.
#[derive(Default)]
pub struct PlanIndex {
    inner: crate::utils::plan_files::PlanIndex,
    /// The approve answer per design plan, keyed on both files' stamps so
    /// the rail's poll does not re-read the `.md` on every frame (#3514).
    approve_cache: ApproveCache,
}

impl PlanIndex {
    /// An index over explicit roots. Tests and alternate profiles use it;
    /// production resolves the profile's own directories through
    /// [`PlanIndex::default`].
    pub fn with_roots(roots: Vec<PathBuf>) -> Self {
        Self {
            inner: crate::utils::plan_files::PlanIndex::with_roots(roots),
            approve_cache: HashMap::new(),
        }
    }

    /// What a row should draw for `session`, or `None` when its plan says
    /// nothing worth animating.
    ///
    /// `live` is whether a turn for that session is running in this process.
    /// It outranks the freshness window: a build can hold a plan file still for
    /// longer than the window, and the work would then read as abandoned.
    pub fn evidence(&mut self, session: Uuid, live: bool, now: Instant) -> Option<PlanEvidence> {
        let (path, stamp) = self.inner.resolve(session, now)?;
        let doc = self.inner.doc_at(&path, stamp)?;
        match plan_state(doc, &path)? {
            // A design draft or a seeded checklist is written and waits for
            // the owner. Nothing executes yet, so no spinner. The ring has
            // the same freshness rule as the running badge below (#3106): a
            // draft nobody opened for weeks is not waiting for the owner any
            // more, and an unconditional ring pinned its topic into a folded
            // strip for as long as the file lived. Whether the row actually
            // rings is the approve answer (#3514): a draft still being
            // written is evidence, but not a plan the owner can approve.
            PlanStatus::Editing => {
                let md_path = md_path_for(&path);
                let md_meta = std::fs::metadata(&md_path).ok();
                let md_stamp = md_meta.as_ref().and_then(|m| {
                    Some(PlanStamp {
                        mtime: m.modified().ok()?,
                        len: m.len(),
                    })
                });
                // A design filled in beside an untouched plan file is still
                // a new plan to read: the seen key and the freshness window
                // both follow the later of the two files (#3514).
                let ring_stamp = md_stamp.map_or(stamp.mtime, |md| md.mtime.max(stamp.mtime));
                let approvable = design_approvable(
                    &mut self.approve_cache,
                    &path,
                    stamp,
                    md_stamp,
                    md_meta.is_some(),
                    doc,
                );
                let fresh = SystemTime::now()
                    .duration_since(ring_stamp)
                    .is_ok_and(|age| age < FRESH_WINDOW);
                (live || fresh).then_some(PlanEvidence {
                    ready: true,
                    approvable,
                    running: false,
                    stamp: ring_stamp,
                })
            }
            PlanStatus::Active => {
                let running_task = doc
                    .tasks
                    .iter()
                    .any(|t| matches!(t.status, TaskStatus::InProgress));
                if !running_task {
                    return None;
                }
                // Measured on this box: 26 of 27 plans with a task in flight
                // were abandoned, the oldest 100 days old. A badge lit from the
                // file alone would animate for months-old corpses, so the file
                // has to be recent or the turn has to be live here.
                let fresh = SystemTime::now()
                    .duration_since(stamp.mtime)
                    .is_ok_and(|age| age < FRESH_WINDOW);
                (live || fresh).then_some(PlanEvidence {
                    ready: false,
                    approvable: false,
                    running: true,
                    stamp: stamp.mtime,
                })
            }
        }
    }

    /// The plan's checklist progress for a session row: `(done, total)`.
    ///
    /// Only an approved plan with tasks has a bar to draw: a design draft has
    /// no checklist yet, and an empty one would read as zero of nothing. The
    /// counts come from the strip's own rule, so the card and the composer
    /// strip agree about the same plan. No freshness gate here: the bar is
    /// state, not animation, and 4 of 8 done stays true while the badge sleeps.
    pub fn progress(&mut self, session: Uuid, now: Instant) -> Option<(usize, usize)> {
        let (path, stamp) = self.inner.resolve(session, now)?;
        let doc = self.inner.doc_at(&path, stamp)?;
        if !matches!(plan_state(doc, &path)?, PlanStatus::Active) || doc.tasks.is_empty() {
            return None;
        }
        Some(progress_counts(doc))
    }
}

/// Whether `/execute` would go through for this design, cached on both
/// files' stamps so the rail's poll does not re-read the `.md` (#3514).
///
/// A free function over the cache alone: the parsed document is borrowed
/// from the inner index, so a method on `Self` could not hold both at once.
fn design_approvable(
    cache: &mut ApproveCache,
    path: &Path,
    json_stamp: PlanStamp,
    md_stamp: Option<PlanStamp>,
    md_present: bool,
    doc: &PlanDocument,
) -> bool {
    if let Some((json, md, yes)) = cache.get(path)
        && *json == json_stamp
        && *md == md_stamp
    {
        return *yes;
    }
    let md_path = md_path_for(path);
    let body = std::fs::read_to_string(&md_path).unwrap_or_default();
    let yes = approve_blocker(
        doc,
        DesignDoc {
            path: &md_path,
            body: &body,
            present: md_present,
        },
    )
    .is_none();
    // One entry per plan path ever seen: a long-lived rail drops the table
    // rather than growing it without bound, the same cap the seen marks use.
    if cache.len() > 512 {
        cache.clear();
    }
    cache.insert(path.to_path_buf(), (json_stamp, md_stamp, yes));
    yes
}

/// How many tasks are finished, out of how many.
pub fn progress_counts(plan: &PlanDocument) -> (usize, usize) {
    let total = plan.tasks.len();
    let done = plan
        .tasks
        .iter()
        .filter(|t| matches!(t.status, TaskStatus::Completed | TaskStatus::Skipped))
        .count();
    (done, total)
}

/// The percentage and the ten-cell bar for a done/total pair.
///
/// Every surface that draws a plan bar goes through this, so the card, the
/// strip and the terminal row cannot show three different shapes for one plan.
pub fn progress_bar(done: usize, total: usize) -> (usize, String) {
    let percent = (done * 100).checked_div(total).unwrap_or(0);
    let filled = (done * 10).checked_div(total).unwrap_or(0);
    let filled = filled.min(10);
    (
        percent,
        format!("{}{}", "█".repeat(filled), "░".repeat(10 - filled)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn sid(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    /// Write a plan file the way the plan tool does, and hand back its path.
    fn seed_plan(
        dir: &Path,
        session: Uuid,
        status: PlanStatus,
        task: Option<TaskStatus>,
        pending: bool,
    ) -> PathBuf {
        use crate::tui::plan::{PlanTask, TaskType};
        let mut doc = PlanDocument::new(session, "plan index test".to_string());
        doc.status = status;
        doc.pending_approval = pending;
        if let Some(task) = task {
            let mut t = PlanTask::new(1, "the task".to_string(), String::new(), TaskType::Edit);
            t.status = task;
            doc.tasks.push(t);
        }
        let path = dir.join(format!("{PLAN_PREFIX}{session}{PLAN_SUFFIX}"));
        std::fs::write(&path, serde_json::to_string(&doc).expect("plan json")).expect("write plan");
        path
    }

    #[test]
    fn plan_index_finds_a_plan_by_its_session_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = sid(10);
        seed_plan(
            tmp.path(),
            session,
            PlanStatus::Active,
            Some(TaskStatus::InProgress),
            false,
        );
        let mut index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
        let evidence = index
            .evidence(session, false, Instant::now())
            .expect("a fresh running plan is evidence");
        assert!(evidence.running);
        assert!(!evidence.ready);
        assert!(index.evidence(sid(11), false, Instant::now()).is_none());
    }

    #[test]
    fn plan_index_an_editing_plan_is_ready_until_it_is_opened() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = sid(12);
        seed_plan(
            tmp.path(),
            session,
            PlanStatus::Editing,
            Some(TaskStatus::Pending),
            true,
        );
        let mut index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
        let evidence = index
            .evidence(session, false, Instant::now())
            .expect("a plan waiting for approval is evidence");
        assert!(evidence.ready);
        assert!(!evidence.running);
    }

    /// #3514: the rail's ring waits for a plan the owner can approve. A
    /// design draft is evidence while it is being written, but only a filled
    /// design (or a seeded checklist) is approvable, and a design write
    /// beside an untouched plan file moves the seen key.
    #[test]
    fn plan_index_an_editing_plan_is_approvable_only_when_execute_would_go() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = sid(17);
        let path = seed_plan(tmp.path(), session, PlanStatus::Editing, None, true);
        // Age the plan file before the index first stats it: Linux stamps
        // mtime from the coarse kernel clock, so a design written right after
        // the plan can share its mtime, and "the stamp follows the design"
        // below could never be strictly later (#3528).
        age_file(&path, Duration::from_secs(5));
        let mut index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
        let evidence = index
            .evidence(session, false, Instant::now())
            .expect("a waiting design is evidence");
        assert!(evidence.ready);
        assert!(
            !evidence.approvable,
            "a draft with no design cannot be approved"
        );

        // The scaffold the plan tool writes: sections present, text missing.
        let md = path.with_extension("md");
        std::fs::write(
            &md,
            "# T\n\n## Context\n- **Problem:**\n- **Target state:**\n- **Intent:**\n\n\
## Implementation steps\n",
        )
        .expect("write design");
        let evidence = index
            .evidence(session, false, Instant::now())
            .expect("the draft is still evidence");
        assert!(
            !evidence.approvable,
            "the scaffold still fails the validator"
        );

        // Fill the design beside an untouched plan file: approvable, and the
        // stamp follows the design write so a plan already opened rings again.
        let json_stamp = std::fs::metadata(&path)
            .expect("stat plan")
            .modified()
            .expect("mtime");
        std::fs::write(
            &md,
            "# Rail ring gate\n\n## Context\n\
- **Problem:** The rail rings for a draft nobody can approve.\n\
- **Target state:** Only an approvable plan rings.\n\
- **Intent:** Ship the gate for the desktop rail.\n\n\
## Implementation steps\n1. Add the approvable answer.\n\
   - Done when: the ring follows it.\n",
        )
        .expect("fill design");
        let evidence = index
            .evidence(session, false, Instant::now())
            .expect("the filled design is evidence");
        assert!(evidence.ready);
        assert!(
            evidence.approvable,
            "a filled design passes the same test /execute runs"
        );
        assert!(
            evidence.stamp > json_stamp,
            "the seen key follows the design write"
        );

        // A seeded checklist needs no design: its tasks are the plan.
        let checklist = sid(18);
        seed_plan(
            tmp.path(),
            checklist,
            PlanStatus::Editing,
            Some(TaskStatus::Pending),
            true,
        );
        // A fresh index: the one above already swept for the design session,
        // and the sweep throttle would not re-scan for a plan seeded after it.
        let mut checklist_index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
        let evidence = checklist_index
            .evidence(checklist, false, Instant::now())
            .expect("a seeded checklist is evidence");
        assert!(
            evidence.approvable,
            "a checklist with tasks is approvable without a design"
        );
    }

    /// Push a file's mtime into the past by `by`.
    fn age_file(path: &Path, by: Duration) {
        let file = std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open plan");
        let when = SystemTime::now().checked_sub(by).expect("clock");
        file.set_times(std::fs::FileTimes::new().set_modified(when))
            .expect("set mtime");
    }

    #[test]
    fn plan_index_a_stale_editing_plan_is_not_evidence() {
        // #3106: a draft nobody opened for weeks is not waiting for the owner,
        // so it must not ring the row or keep its topic in a folded strip. A
        // live turn still rings: the owner has that session open right now.
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = sid(14);
        let path = seed_plan(
            tmp.path(),
            session,
            PlanStatus::Editing,
            Some(TaskStatus::Pending),
            true,
        );
        age_file(&path, FRESH_WINDOW * 2);
        let mut index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
        assert!(
            index.evidence(session, false, Instant::now()).is_none(),
            "an abandoned draft is not waiting for approval"
        );
        assert!(
            index.evidence(session, true, Instant::now()).is_some(),
            "a live turn outranks the freshness window"
        );
    }

    #[test]
    fn plan_index_a_pre_init_flag_is_not_a_plan() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = sid(13);
        let path = tmp
            .path()
            .join(format!("{PLAN_PREFIX}{session}{PLAN_SUFFIX}"));
        // What `/plan` writes before `plan init` lands: an intent flag, no
        // tasks, no design doc.
        let mut doc = PlanDocument::new(session, String::new());
        doc.pre_init_editing = true;
        std::fs::write(&path, serde_json::to_string(&doc).expect("json")).expect("write");
        let mut index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
        assert!(
            index.evidence(session, false, Instant::now()).is_none(),
            "an intent flag must not mark the row"
        );
    }

    #[test]
    fn plan_index_progress_reads_only_approved_plans_with_tasks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let session = sid(16);
        let mut doc = PlanDocument::new(session, "progress".to_string());
        doc.status = PlanStatus::Active;
        doc.tasks = vec![
            crate::tui::plan::PlanTask::new(
                1,
                "one".to_string(),
                String::new(),
                crate::tui::plan::TaskType::Edit,
            ),
            crate::tui::plan::PlanTask::new(
                2,
                "two".to_string(),
                String::new(),
                crate::tui::plan::TaskType::Edit,
            ),
        ];
        doc.tasks[0].status = TaskStatus::Completed;
        let path = tmp
            .path()
            .join(format!("{PLAN_PREFIX}{session}{PLAN_SUFFIX}"));
        std::fs::write(&path, serde_json::to_string(&doc).expect("json")).expect("write");
        let mut index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
        let opened = Instant::now();
        assert_eq!(index.progress(session, opened), Some((1, 2)));

        // A design draft has no checklist, so it draws no bar.
        doc.status = PlanStatus::Editing;
        doc.tasks.clear();
        std::fs::write(&path, serde_json::to_string(&doc).expect("json")).expect("write");
        // The index reuses a file's stat for a fifth of a second (#2817), so
        // ask past that window or the rewrite is answered from the old parse.
        let after_the_stat_window = opened + Duration::from_millis(500);
        assert_eq!(index.progress(session, after_the_stat_window), None);
    }

    #[test]
    fn plan_bar_is_ten_cells_and_clamps() {
        assert_eq!(progress_bar(0, 4).1, "░░░░░░░░░░");
        assert_eq!(progress_bar(4, 4).1, "██████████");
        assert_eq!(progress_bar(2, 4).0, 50);
        assert_eq!(progress_bar(3, 4).1, "███████░░░");
        // A total of zero never panics and never divides by zero.
        assert_eq!(progress_bar(0, 0), (0, "░░░░░░░░░░".to_string()));
    }
}
