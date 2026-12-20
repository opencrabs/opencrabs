//! A plan rewritten inside one mtime tick is read again (#3528).
//!
//! Linux stamps a file's mtime from the coarse kernel clock, so two writes a
//! few microseconds apart can carry the same mtime. The plan index used to
//! key its parse cache on the mtime alone and kept answering from the first
//! write. These tests pin the rewrite to the SAME mtime on purpose, so they
//! do not depend on how fast the machine writes.

use std::fs::{File, FileTimes};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::tui::plan::{PlanDocument, PlanStatus, PlanTask, TaskStatus, TaskType};
use crate::ui_core::plan_index::{PLAN_PREFIX, PLAN_SUFFIX, PlanIndex};

fn task(id: usize, title: &str) -> PlanTask {
    PlanTask::new(id, title.to_string(), String::new(), TaskType::Edit)
}

#[test]
fn a_same_mtime_rewrite_with_a_new_length_is_parsed_again() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let session = Uuid::from_u128(3528);
    let path = tmp
        .path()
        .join(format!("{PLAN_PREFIX}{session}{PLAN_SUFFIX}"));

    let mut doc = PlanDocument::new(session, "same tick".to_string());
    doc.status = PlanStatus::Active;
    doc.tasks = vec![task(1, "one"), task(2, "two")];
    doc.tasks[0].status = TaskStatus::Completed;
    std::fs::write(&path, serde_json::to_string(&doc).expect("json")).expect("write");
    let first_mtime = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .expect("mtime");

    let mut index = PlanIndex::with_roots(vec![tmp.path().to_path_buf()]);
    let opened = Instant::now();
    assert_eq!(index.progress(session, opened), Some((1, 2)));

    // The draft that replaces it has no checklist, so its JSON is shorter.
    doc.status = PlanStatus::Editing;
    doc.tasks.clear();
    std::fs::write(&path, serde_json::to_string(&doc).expect("json")).expect("rewrite");
    File::options()
        .write(true)
        .open(&path)
        .and_then(|f| f.set_times(FileTimes::new().set_modified(first_mtime)))
        .expect("pin the mtime to the first write's");

    // Past the index's stat reuse window, so the file is stat'ed again.
    let later = opened + Duration::from_millis(500);
    assert_eq!(
        index.progress(session, later),
        None,
        "a same-mtime rewrite must not be answered from the first parse"
    );
}
