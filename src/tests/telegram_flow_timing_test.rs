//! Regression tests for the two Theseus flowcard parity gaps:
//!
//! 1. Per-tool latency badges — a finished call >=1s shows `(3.2s)`, past a
//!    minute `(1 min 12s)`, and a call still running >=5s shows `(12s…)`.
//! 2. `×N` collapse — consecutive finished-OK calls to the same tool with the
//!    same context collapse into one row carrying the summed duration, while
//!    running and failed calls stay individual so a failure never hides.

use crate::channels::telegram::flow::{
    FlowEntry, FlowHeader, FlowLine, FlowOutcome, StreamingState, SubagentCounts, ToolMsg,
    flow_lines, render_flow_details_with, render_flow_html_with, render_flow_rich_with,
    tool_timing_badge,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `StreamingState` has no `Default` on purpose: every field is explicit.
fn base_state() -> StreamingState {
    StreamingState {
        is_dm: false,
        pending_suggestions: None,
        pending_trailer: None,
        delivered_files: Vec::new(),
        media_intermediates: Vec::new(),
        msg_id: None,
        thinking: String::new(),
        tool_msgs: Vec::new(),
        display_queue: Vec::new(),
        open_group_msg_id: None,
        rich_transport_failures: 0,
        flow_entries: Vec::new(),
        flow_status: None,
        flow_rich: false,
        response: String::new(),
        dirty: false,
        recreate: false,
        header_preview: None,
        compacting: false,
        sections: Default::default(),
        retained_goal: None,
        tool_round_count: 0,
        tools_started_at: None,
        turn_started_at: Instant::now(),
        flow_outcome: Some(FlowOutcome::Finished),
        bg_indicator: None,
        bg_count: None,
        subagent_counts: SubagentCounts {
            working: 0,
            awaiting: 0,
        },
        sent_intermediates: Vec::new(),
        intermediate_bubbles: Vec::new(),
        voice_msg_ids: Vec::new(),
        applied_plan_kb: Default::default(),
        processing: false,
        final_bubble: None,
        is_cli: false,
        phase_reaction: None,
    }
}

fn tool_msg(
    name: &str,
    context: &str,
    completed: Option<bool>,
    duration_ms: Option<u64>,
) -> ToolMsg {
    ToolMsg {
        msg_id: None,
        name: name.to_string(),
        context: context.to_string(),
        raw_context: String::new(),
        completed,
        dirty: false,
        task_id: None,
        started_at: None,
        duration_ms,
    }
}

/// Build a state whose flow is exactly `rows`, in order.
fn state_with(rows: Vec<ToolMsg>) -> StreamingState {
    let mut s = base_state();
    s.flow_entries = (0..rows.len()).map(FlowEntry::Tool).collect();
    s.tool_msgs = rows;
    s
}

// ── 1. latency badge thresholds ─────────────────────────────────────────────

#[test]
fn badge_thresholds_match_theseus() {
    let now = Instant::now();
    // Finished, under a second: no badge at all.
    assert_eq!(tool_timing_badge(Some(true), Some(999), None, now), None);
    // Finished, seconds: one decimal in parens.
    assert_eq!(
        tool_timing_badge(Some(true), Some(1_000), None, now).as_deref(),
        Some("(1.0s)")
    );
    assert_eq!(
        tool_timing_badge(Some(true), Some(3_240), None, now).as_deref(),
        Some("(3.2s)")
    );
    // Finished, past a minute: humanized.
    assert_eq!(
        tool_timing_badge(Some(true), Some(72_000), None, now).as_deref(),
        Some("(1 min 12s)")
    );
    // No duration recorded (a reconstructed row): clean.
    assert_eq!(tool_timing_badge(Some(true), None, None, now), None);
}

#[test]
fn running_badge_appears_only_after_five_seconds() {
    let now = Instant::now();
    let four = now.checked_sub(Duration::from_secs(4)).expect("clock");
    let twelve = now.checked_sub(Duration::from_secs(12)).expect("clock");
    assert_eq!(tool_timing_badge(None, None, Some(four), now), None);
    assert_eq!(
        tool_timing_badge(None, None, Some(twelve), now).as_deref(),
        Some("(12s…)")
    );
    // Running with no start time: clean, never a fabricated number.
    assert_eq!(tool_timing_badge(None, None, None, now), None);
}

// ── 2. the badge renders on all three planes ────────────────────────────────

fn badged_line() -> FlowLine {
    FlowLine::Tool {
        label: "✅ bash".to_string(),
        context: "cargo test".to_string(),
        raw_context: String::new(),
        timing: Some("(3.2s)".to_string()),
        count: 1,
    }
}

#[test]
fn badge_renders_italic_on_html_and_rich_details() {
    let html = render_flow_html_with(&[badged_line()], &FlowHeader::Live(None));
    assert!(
        html.contains("<b>✅ bash</b> <code>cargo test</code> <i>(3.2s)</i>"),
        "HTML plane badge: {html}"
    );
    let details = render_flow_details_with(&[badged_line()], &FlowHeader::Live(None));
    assert!(
        details.contains("<b>✅ bash</b> <code>cargo test</code> <i>(3.2s)</i>"),
        "rich details plane badge: {details}"
    );
}

#[test]
fn badge_renders_italic_on_markdown_plane() {
    let md = render_flow_rich_with(&[badged_line()], &FlowHeader::Live(None), false);
    assert!(
        md.contains("**✅ bash** `cargo test` *(3.2s)*"),
        "markdown plane badge: {md}"
    );
}

// ── 3. ×N collapse of consecutive identical successful calls ────────────────

#[test]
fn consecutive_identical_ok_calls_collapse_into_one_xn_row() {
    let s = state_with(vec![
        tool_msg("bash", "cargo test", Some(true), Some(1_000)),
        tool_msg("bash", "cargo test", Some(true), Some(1_200)),
        tool_msg("bash", "cargo test", Some(true), Some(800)),
    ]);
    let lines = flow_lines(&s);
    assert_eq!(lines.len(), 1, "three identical calls become one row");
    match &lines[0] {
        FlowLine::Tool {
            label,
            timing,
            count,
            ..
        } => {
            assert_eq!(count, &3, "the row stands for all three calls");
            assert_eq!(label, "✅ bash");
            // Summed duration: 1000 + 1200 + 800 = 3000ms → (3.0s).
            assert_eq!(
                timing.as_deref(),
                Some("(3.0s)"),
                "the badge carries the summed duration"
            );
        }
        _ => panic!("expected a tool row"),
    }
}

#[test]
fn collapsed_row_renders_xn_and_counts_real_calls_in_footer() {
    let s = state_with(vec![
        tool_msg("bash", "cargo test", Some(true), Some(500)),
        tool_msg("bash", "cargo test", Some(true), Some(500)),
        tool_msg("bash", "cargo test", Some(true), Some(500)),
    ]);
    let lines = flow_lines(&s);
    let html = render_flow_html_with(&lines, &FlowHeader::Live(None));
    assert!(
        html.contains("<b>✅ bash ×3</b> <code>cargo test</code>"),
        "HTML collapse label: {html}"
    );
    assert!(
        html.contains("3 tool calls"),
        "footer counts the real calls, not the rows: {html}"
    );
    assert!(!html.contains("1 tool calls"));

    let md = render_flow_rich_with(&lines, &FlowHeader::Live(None), false);
    assert!(
        md.contains("**✅ bash ×3** `cargo test`"),
        "markdown collapse label: {md}"
    );
}

#[test]
fn non_consecutive_repeats_stay_separate_rows() {
    let s = state_with(vec![
        tool_msg("bash", "cargo test", Some(true), Some(500)),
        tool_msg("read", "flow.rs", Some(true), Some(500)),
        tool_msg("bash", "cargo test", Some(true), Some(500)),
    ]);
    let lines = flow_lines(&s);
    assert_eq!(lines.len(), 3, "non-adjacent repeats keep their order");
    for line in &lines {
        match line {
            FlowLine::Tool { count, .. } => assert_eq!(count, &1),
            _ => panic!("expected only tool rows"),
        }
    }
}

#[test]
fn failed_and_running_rows_never_merge() {
    let s = state_with(vec![
        tool_msg("bash", "cargo test", Some(true), Some(500)),
        // Same command, but one fails: it must stay visible on its own.
        tool_msg("bash", "cargo test", Some(false), Some(500)),
        tool_msg("bash", "cargo test", Some(true), Some(500)),
    ]);
    let lines = flow_lines(&s);
    assert_eq!(lines.len(), 3, "a failure is never hidden inside a count");

    // Still-running calls stay individual too.
    let s = state_with(vec![
        tool_msg("bash", "cargo test", None, None),
        tool_msg("bash", "cargo test", None, None),
    ]);
    assert_eq!(flow_lines(&s).len(), 2, "running rows stay individual");
}

#[test]
fn different_context_does_not_collapse() {
    let s = state_with(vec![
        tool_msg("bash", "cargo test", Some(true), Some(500)),
        tool_msg("bash", "cargo build", Some(true), Some(500)),
    ]);
    let lines = flow_lines(&s);
    assert_eq!(lines.len(), 2);
    match &lines[0] {
        FlowLine::Tool { context, .. } => assert_eq!(context, "cargo test"),
        _ => panic!("expected tool rows"),
    }
}

#[test]
fn merged_duration_ignores_calls_without_timing_data() {
    // A resumed row has no duration; the sum keeps what IS known instead of
    // dropping the badge for the whole group.
    let s = state_with(vec![
        tool_msg("bash", "cargo test", Some(true), None),
        tool_msg("bash", "cargo test", Some(true), Some(2_500)),
    ]);
    let lines = flow_lines(&s);
    assert_eq!(lines.len(), 1);
    match &lines[0] {
        FlowLine::Tool { timing, count, .. } => {
            assert_eq!(count, &2);
            assert_eq!(timing.as_deref(), Some("(2.5s)"));
        }
        _ => panic!("expected one merged tool row"),
    }
}

/// `streaming` is unused in this file but the type must stay constructible
/// from an `Arc<Mutex<_>>` the way the handler holds it.
#[test]
fn flow_lines_reads_through_the_shared_state_lock() {
    let s = Arc::new(Mutex::new(state_with(vec![tool_msg(
        "bash",
        "git status",
        Some(true),
        Some(1_500),
    )])));
    let lines = flow_lines(&s.lock().unwrap());
    assert_eq!(lines.len(), 1);
    match &lines[0] {
        FlowLine::Tool { timing, .. } => assert_eq!(timing.as_deref(), Some("(1.5s)")),
        _ => panic!("expected a tool row"),
    }
}
