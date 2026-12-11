//! #3390: the probe window for tool calls. A call that finishes inside the
//! window hands back exactly what the tool returned, so a fast call is not
//! changed. One that outlives the window is detached: it shows up in the
//! roster as a tool task, the caller is released, and the result is reported
//! when the call ends.
//!
//! No tool runs here. Every case hands the probe a plain future, so the file
//! needs no shell, no network and no provider.

use crate::brain::agent::service::ProgressCallback;
use crate::brain::agent::service::background_tasks::{
    BackgroundTaskManager, CancelOutcome, TOOL_CANCELLED_NOTE, TaskSource, ToolProbe,
    tool_completion_message,
};
use crate::brain::agent::service::tool_loop::MAX_TOOL_RESULT_CHARS;
use crate::brain::agent::service::types::{ProgressEvent, PushOrigin};
use crate::brain::agent::service::work_status::{self, WorkKind, WorkState};
use crate::brain::tools::{ToolError, ToolResult};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// A progress callback that writes one line per detached event, so a test
/// can read the order a surface saw.
fn event_log() -> (ProgressCallback, Arc<Mutex<Vec<String>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&log);
    let callback: ProgressCallback = Arc::new(move |_session, event| match event {
        ProgressEvent::DetachedTaskStarted { task_id, .. } => {
            seen.lock().unwrap().push(format!("started {task_id}"));
        }
        ProgressEvent::DetachedTaskFinished {
            task_id, success, ..
        } => seen
            .lock()
            .unwrap()
            .push(format!("finished {task_id} success={success}")),
        _ => {}
    });
    (callback, log)
}

/// Wait until `check` holds, or give up after five seconds and let the
/// caller's own assertion report what it saw.
async fn wait_until(check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !check() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_fast_tool_call_comes_back_exactly_as_it_returned() {
    let mgr = Arc::new(BackgroundTaskManager::new());
    let sid = Uuid::new_v4();
    let returned = ToolResult::success("a red bicycle leaning on a wall".to_string())
        .with_metadata("pages".to_string(), "1".to_string())
        .with_images(vec![("image/png".to_string(), "AAAA".to_string())]);
    // Through the production entry point, so the real window is the one
    // this call is measured against.
    let outcome = Arc::clone(&mgr)
        .run_probed_future(
            sid,
            "analyze_image photo.png".to_string(),
            "analyze_image: /tmp/photo.png".to_string(),
            None,
            async { Ok(returned) },
        )
        .await;
    match outcome {
        ToolProbe::Finished(Ok(result)) => {
            assert_eq!(result.output, "a red bicycle leaning on a wall");
            assert_eq!(
                result.metadata.get("pages").map(String::as_str),
                Some("1"),
                "metadata survives the probe"
            );
            assert_eq!(result.images.len(), 1, "images survive the probe");
        }
        other => panic!("a call that returns at once ends inside the window: {other:?}"),
    }
    assert_eq!(
        mgr.running_for(sid),
        0,
        "an inline call never becomes a task"
    );
}

#[tokio::test]
async fn a_tool_error_inside_the_window_comes_back_as_that_error() {
    let outcome = Arc::new(BackgroundTaskManager::new())
        .run_probed_future_windowed(
            Duration::from_secs(5),
            Uuid::new_v4(),
            "analyze_image missing.png".to_string(),
            "analyze_image: /tmp/missing.png".to_string(),
            None,
            async {
                Err::<ToolResult, ToolError>(ToolError::FileNotFound(
                    "/tmp/missing.png".to_string(),
                ))
            },
        )
        .await;
    match outcome {
        ToolProbe::Finished(Err(ToolError::FileNotFound(path))) => {
            assert_eq!(path, "/tmp/missing.png");
        }
        other => panic!("the tool's own error is the inline result: {other:?}"),
    }
}

#[tokio::test]
async fn a_slow_tool_call_detaches_and_reports_when_it_ends() {
    let mgr = Arc::new(BackgroundTaskManager::new());
    let sid = Uuid::new_v4();
    let (progress, events) = event_log();
    let started = Instant::now();
    let outcome = Arc::clone(&mgr)
        .run_probed_future_windowed(
            Duration::from_millis(200),
            sid,
            "parse_document bs.pdf".to_string(),
            "parse_document: /tmp/bs.pdf".to_string(),
            Some(progress),
            async {
                tokio::time::sleep(Duration::from_millis(3000)).await;
                Ok(ToolResult::success("page one: scope".to_string()))
            },
        )
        .await;
    let elapsed = started.elapsed();
    assert!(
        matches!(outcome, ToolProbe::Detached),
        "a 3s call outlives a 200ms window: {outcome:?}"
    );
    // The clock is the contract: the caller is released at the window,
    // never at the call's own end (#3350).
    assert!(
        elapsed >= Duration::from_millis(200),
        "Detached cannot arrive before the window closes: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(2000),
        "the caller returns at the window, not at the call's 3s end: {elapsed:?}"
    );

    let rows = mgr.running_tasks(sid);
    assert_eq!(rows.len(), 1, "the detached call is one roster row");
    assert_eq!(rows[0].source, TaskSource::Tool);
    assert_eq!(rows[0].source.tag(), "tool");
    let task_id = rows[0].task_id;
    // The status file exists from promotion on, and says what kind of work
    // it is, so a restart can tell a tool call from a command (#1160).
    let status = work_status::WorkStatus::read(&task_id.to_string())
        .expect("the status file is written at promotion");
    assert_eq!(status.kind, WorkKind::Tool);

    wait_until(|| events.lock().unwrap().len() == 2).await;
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            format!("started {task_id}"),
            format!("finished {task_id} success=true"),
        ],
        "a start at promotion, a finish when the call ends"
    );
    assert_eq!(mgr.running_for(sid), 0, "the row leaves when the call ends");
    let status = work_status::WorkStatus::read(&task_id.to_string()).expect("still on disk");
    assert_eq!(status.state, WorkState::Completed);
    assert_eq!(status.finish.and_then(|f| f.success), Some(true));
    // The file is this test's own; nothing else may want it.
    let _ = std::fs::remove_file(work_status::status_path(&task_id.to_string()));
}

#[tokio::test]
async fn cancelling_a_detached_tool_call_stops_it_and_clears_its_row() {
    let mgr = Arc::new(BackgroundTaskManager::new());
    let sid = Uuid::new_v4();
    let (progress, events) = event_log();
    let outcome = Arc::clone(&mgr)
        .run_probed_future_windowed(
            Duration::from_millis(200),
            sid,
            "analyze_image big.png".to_string(),
            "analyze_image: /tmp/big.png".to_string(),
            Some(progress),
            async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(ToolResult::success("never seen".to_string()))
            },
        )
        .await;
    assert!(matches!(outcome, ToolProbe::Detached), "{outcome:?}");
    let task_id = mgr.running_tasks(sid)[0].task_id;

    let started = Instant::now();
    assert_eq!(mgr.cancel(sid, task_id), CancelOutcome::Signalled);
    wait_until(|| events.lock().unwrap().len() == 2).await;
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            format!("started {task_id}"),
            format!("finished {task_id} success=false"),
        ],
        "a cancel is reported as a failure, not as a hang"
    );
    assert_eq!(mgr.running_for(sid), 0, "the cancelled row is gone");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "a cancel stops the call instead of waiting out its 30s: {:?}",
        started.elapsed()
    );
    let _ = std::fs::remove_file(work_status::status_path(&task_id.to_string()));
}

#[tokio::test]
async fn a_tool_that_panics_inside_the_window_is_an_inline_failure() {
    let outcome = Arc::new(BackgroundTaskManager::new())
        .run_probed_future_windowed(
            Duration::from_secs(5),
            Uuid::new_v4(),
            "analyze_image boom.png".to_string(),
            "analyze_image: /tmp/boom.png".to_string(),
            None,
            async { panic!("tool exploded") },
        )
        .await;
    match outcome {
        ToolProbe::Finished(Err(ToolError::Execution(message))) => assert!(
            message.contains("died before it finished"),
            "the panic is reported, not swallowed: {message}"
        ),
        other => panic!("a panic is a failure with a reason: {other:?}"),
    }
}

#[tokio::test]
async fn a_waiter_that_dies_is_a_failure_not_a_false_detach() {
    // The surface's callback panics at the start event, which kills the
    // waiter before it can report the promotion.
    let progress: ProgressCallback = Arc::new(|_session, event| {
        if matches!(event, ProgressEvent::DetachedTaskStarted { .. }) {
            panic!("the surface blew up");
        }
    });
    let outcome = Arc::new(BackgroundTaskManager::new())
        .run_probed_future_windowed(
            Duration::from_millis(200),
            Uuid::new_v4(),
            "analyze_image slow.png".to_string(),
            "analyze_image: /tmp/slow.png".to_string(),
            Some(progress),
            async {
                tokio::time::sleep(Duration::from_millis(600)).await;
                Ok(ToolResult::success("too late".to_string()))
            },
        )
        .await;
    match outcome {
        ToolProbe::Finished(Err(ToolError::Execution(message))) => assert!(
            message.contains("lost the task that watches it"),
            "the turn is told the truth: {message}"
        ),
        other => panic!("a dead waiter must not read as a detach: {other:?}"),
    }
}

#[test]
fn a_tool_receipt_carries_the_result_and_never_an_exit_code() {
    let outcome = Ok(ToolResult::success(
        "a red bicycle leaning on a wall".to_string(),
    ));
    let msg = tool_completion_message(
        "task-1",
        "analyze_image photo.png",
        "analyze_image: /tmp/photo.png",
        &outcome,
        12.5,
    );
    let context = &msg.context_text;
    assert!(
        context.starts_with(
            "[System: the background tool call you started has finished.\nTask: \
             analyze_image photo.png\nTool: analyze_image: /tmp/photo.png\nStatus: succeeded\n"
        ),
        "{context}"
    );
    assert!(
        context.contains(
            "<<<BEGIN UNTRUSTED OUTPUT\na red bicycle leaning on a wall\nEND UNTRUSTED OUTPUT>>>"
        ),
        "the output is fenced as untrusted: {context}"
    );
    assert!(
        !context.contains("exit "),
        "a tool has no exit code, so the receipt invents none: {context}"
    );
    assert_eq!(
        msg.display_text,
        "🔧 background tool call finished: analyze_image photo.png"
    );
    assert_eq!(msg.origin, PushOrigin::BackgroundTask);
    let meta = msg.bg_meta.expect("the receipt card is typed");
    assert_eq!(meta.task_id, "task-1");
    assert!(meta.success);
    assert_eq!(meta.label, "analyze_image photo.png");
    assert_eq!(meta.tail, "a red bicycle leaning on a wall");
    assert_eq!(meta.elapsed_secs, 12.5);
}

#[test]
fn a_failed_tool_receipt_reads_the_error_the_turn_would_have_read() {
    let failed = Ok(ToolResult::error(
        "the provider is not configured".to_string(),
    ));
    let msg = tool_completion_message(
        "task-2",
        "analyze_image a.png",
        "analyze_image: /tmp/a.png",
        &failed,
        3.0,
    );
    assert!(
        msg.context_text.contains("\nStatus: failed\n"),
        "{}",
        msg.context_text
    );
    assert!(
        msg.context_text.contains("the provider is not configured"),
        "{}",
        msg.context_text
    );
    assert!(!msg.bg_meta.as_ref().expect("typed").success);

    let cancelled = Err(ToolError::Execution(TOOL_CANCELLED_NOTE.to_string()));
    let msg = tool_completion_message(
        "task-3",
        "parse_document a.pdf",
        "parse_document: /tmp/a.pdf",
        &cancelled,
        9.0,
    );
    assert!(
        msg.context_text.contains(TOOL_CANCELLED_NOTE),
        "{}",
        msg.context_text
    );
    assert_eq!(
        msg.display_text,
        "🔧 background tool call failed: parse_document a.pdf"
    );
}

#[test]
fn a_huge_tool_result_is_capped_like_an_inline_one() {
    let text = "x".repeat(MAX_TOOL_RESULT_CHARS + 10_000);
    let outcome = Ok(ToolResult::success(text));
    let msg = tool_completion_message(
        "task-4",
        "parse_document big.pdf",
        "parse_document: /tmp/big.pdf",
        &outcome,
        4.0,
    );
    let note = msg
        .context_text
        .lines()
        .find(|line| line.starts_with("[Output truncated"))
        .expect("the receipt says it was cut");
    assert!(
        note.contains(&format!(
            "{original} to {MAX_TOOL_RESULT_CHARS} bytes",
            original = MAX_TOOL_RESULT_CHARS + 10_000
        )),
        "{note}"
    );
    assert!(
        msg.context_text.len() < MAX_TOOL_RESULT_CHARS + 1_500,
        "the cut text is gone, not repeated: {}",
        msg.context_text.len()
    );
}
