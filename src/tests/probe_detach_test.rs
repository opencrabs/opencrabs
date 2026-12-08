//! #3350: the probe window. A command that finishes inside it stays an
//! ordinary inline command and its result comes back through the probe; one
//! that outlives the window is detached and reports back later. Also the
//! progress-aware ceiling's other half: a task that keeps producing output
//! is not stopped at the clock.

use crate::brain::agent::service::background_tasks::{BackgroundTaskManager, ProbeOutcome};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// The slow-command and chatty-task cases drive real shell timing (`sleep`,
// a loop over 20 ticks), so they are unix-only like the rest of the
// detached suite.
#[cfg(unix)]
use crate::brain::agent::service::background_tasks::run_detached;
use crate::brain::agent::service::background_tasks::run_probed_windowed;

fn mgr() -> Arc<BackgroundTaskManager> {
    Arc::new(BackgroundTaskManager::new())
}

#[tokio::test]
async fn a_fast_command_finishes_inside_the_window() {
    let outcome = mgr()
        .run_probed_windowed(
            Duration::from_millis(1000),
            Uuid::new_v4(),
            std::env::temp_dir(),
            "echo".to_string(),
            "echo probe-inline".to_string(),
            HashMap::new(),
            None,
        )
        .await;
    match outcome {
        ProbeOutcome::Finished(p) => {
            assert!(p.success, "echo exits 0: {p:?}");
            assert!(
                p.stdout.contains("probe-inline"),
                "stdout captured: {:?}",
                p.stdout
            );
        }
        ProbeOutcome::Detached => {
            panic!("echo finishes in milliseconds; a 1s window must catch it inline")
        }
    }
}

#[tokio::test]
async fn the_probe_keeps_the_streams_apart() {
    let outcome = mgr()
        .run_probed_windowed(
            Duration::from_millis(1000),
            Uuid::new_v4(),
            std::env::temp_dir(),
            "echo".to_string(),
            "echo out; echo err 1>&2".to_string(),
            HashMap::new(),
            None,
        )
        .await;
    let ProbeOutcome::Finished(p) = outcome else {
        panic!("this finishes in milliseconds")
    };
    assert_eq!(p.stdout.trim(), "out", "stdout is stdout: {:?}", p);
    assert_eq!(p.stderr.trim(), "err", "stderr is stderr: {:?}", p);
}

#[tokio::test]
async fn the_probe_reports_the_exit_code() {
    let outcome = mgr()
        .run_probed_windowed(
            Duration::from_millis(1000),
            Uuid::new_v4(),
            std::env::temp_dir(),
            "exit".to_string(),
            "exit 7".to_string(),
            HashMap::new(),
            None,
        )
        .await;
    let ProbeOutcome::Finished(p) = outcome else {
        panic!("this finishes in milliseconds")
    };
    assert_eq!(p.code, 7, "the code is the command's own: {p:?}");
    assert!(!p.success, "exit 7 is not a success");
}

#[cfg(unix)]
#[tokio::test]
async fn a_slow_command_detaches() {
    // The window closes while the command is still running: the outcome is
    // Detached right away, the chat is free, and the completion arrives
    // later through the ordinary machinery (here: a session with no route,
    // which only logs).
    let outcome = mgr()
        .run_probed_windowed(
            Duration::from_millis(200),
            Uuid::new_v4(),
            std::env::temp_dir(),
            "sleep".to_string(),
            "sleep 2".to_string(),
            HashMap::new(),
            None,
        )
        .await;
    assert!(
        matches!(outcome, ProbeOutcome::Detached),
        "a 2s sleep outlives a 200ms window: {outcome:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_chatty_task_survives_its_idle_ceiling() {
    // The heart of the progress-aware ceiling (#3350): a 300ms ceiling, a
    // command that prints every 100ms for 2 seconds. The wall clock this
    // replaces would have stopped it at tick 3 and reported failure; the
    // idle ceiling keeps resetting on growth and lets it run to its own
    // end, and the receipt carries every tick.
    let sid = Uuid::new_v4();
    let started = std::time::Instant::now();
    let result = run_detached(
        "for i in $(seq 1 20); do echo tick-$i; sleep 0.1; done",
        &std::env::temp_dir(),
        sid,
        Duration::from_millis(300),
    )
    .await;
    let elapsed = started.elapsed();
    assert!(
        result.success,
        "it ran to its own end, not to the clock: {:?}",
        result.output
    );
    assert!(
        result.output.contains("tick-20"),
        "every tick printed before the stop: {:?}",
        result.output
    );
    assert!(
        elapsed >= Duration::from_millis(300),
        "it ran longer than the old wall clock would have allowed: {elapsed:?}"
    );
}
