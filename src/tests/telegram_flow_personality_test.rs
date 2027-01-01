//! Regression tests for flow-card gaps G3–G7:
//!
//! * G3 — compact plan progress (`📋 2/5`) in the merged footer while a
//!   checklist is Active.
//! * G4 — deterministic settled sign-off quip (seeded by outcome + tool count).
//! * G5 — effort/mode pill (`⚡ high · 🧩 ask`) on the live footer only.
//! * G6 — failed-call count folded into the tool-count segment (`N tool calls,
//!   M failed`), bare when nothing failed.
//! * G7 — phase-based reaction emoji (👀 read, ✍ edit, ⚡ run) fired only when
//!   the class changes.
//!
//! All pure: no agent, no bot, no IO.

use crate::channels::telegram::flow::{
    FlowLine, HeaderMarkup, StreamingState, failed_call_count, next_phase_reaction,
    phase_reaction_for_tool,
};
use crate::channels::telegram::flow_chrome::{
    FooterParts, merged_footer, mode_pill_text, plan_progress_chrome, settled_signoff,
};

fn parts<'a>() -> FooterParts<'a> {
    FooterParts {
        outcome: None,
        plan_state: None,
        plan_progress: None,
        mode_pill: None,
        working_on: None,
        activity: None,
        tool_count: 0,
        fail_count: 0,
        has_log: false,
        ctx: None,
        elapsed_secs: 0,
        bg: None,
    }
}

// ── G3: plan progress ───────────────────────────────────────────────────────

#[test]
fn plan_progress_is_a_count_and_nothing_else() {
    assert_eq!(plan_progress_chrome(2, 5).as_deref(), Some("📋 2/5"));
    // No tasks yet (Editing before the seed): no segment at all.
    assert_eq!(plan_progress_chrome(0, 0), None);
}

#[test]
fn plan_progress_renders_on_live_and_settled_footers() {
    let mut p = parts();
    p.plan_progress = Some("📋 2/5");
    p.tool_count = 3;
    p.has_log = true;
    // Live footer: the gear leads the count (no activity segment yet), so the
    // progress count rides after it.
    assert_eq!(
        merged_footer(&p, HeaderMarkup::Markdown),
        "⚙️ 3 tool calls • 📋 2/5 • ⏱ 0:00"
    );

    let mut settled = parts();
    settled.outcome = Some(("✅", "Finished"));
    settled.plan_progress = Some("📋 2/5");
    settled.tool_count = 5;
    settled.has_log = true;
    let out = merged_footer(&settled, HeaderMarkup::Markdown);
    assert!(out.contains("📋 2/5"), "{out}");
    assert!(out.contains("5 tool calls"), "{out}");
}

// ── G4: settled sign-off ────────────────────────────────────────────────────

#[test]
fn signoff_is_deterministic_per_outcome_and_tool_count() {
    // Same outcome + same tool count → same line, every render.
    let a = settled_signoff("Finished", 4);
    let b = settled_signoff("Finished", 4);
    assert_eq!(a, b);
    assert!(a.is_some());
    // Different counts walk the pool, so a session does not repeat one line.
    let pool: Vec<_> = (0..5).map(|n| settled_signoff("Finished", n)).collect();
    assert!(pool.iter().all(Option::is_some));
    assert!(pool.windows(2).any(|w| w[0] != w[1]), "pool never rotates");
    // Failures get their own pool, and a waiting override gets none.
    assert_eq!(settled_signoff("Failed", 0), Some("🧱 Hit a wall."));
    assert_eq!(settled_signoff("Waiting for 1 background task", 0), None);
}

#[test]
fn signoff_rides_the_settled_footer_only() {
    let mut live = parts();
    live.tool_count = 2;
    live.has_log = true;
    let live_out = merged_footer(&live, HeaderMarkup::Markdown);
    assert!(!live_out.contains("Clean sweep"), "{live_out}");

    let mut settled = parts();
    settled.outcome = Some(("✅", "Finished"));
    settled.tool_count = 0;
    let out = merged_footer(&settled, HeaderMarkup::Markdown);
    assert!(out.starts_with("✅ Finished • "), "{out}");
    assert!(out.contains("Clean sweep"), "{out}");
}

// ── G5: effort/mode pill ────────────────────────────────────────────────────

#[test]
fn mode_pill_reports_effort_and_non_default_approval_only() {
    assert_eq!(
        mode_pill_text(Some("high"), Some("auto-always")).as_deref(),
        Some("⚡ high")
    );
    assert_eq!(mode_pill_text(None, Some("ask")).as_deref(), Some("🧩 ask"));
    assert_eq!(
        mode_pill_text(Some("high"), Some("ask")).as_deref(),
        Some("⚡ high · 🧩 ask")
    );
    // Defaults produce nothing, so a plain turn never grows decoration.
    assert_eq!(mode_pill_text(None, Some("auto-always")), None);
    assert_eq!(mode_pill_text(Some("  "), None), None);
}

#[test]
fn mode_pill_is_live_only() {
    let mut live = parts();
    live.mode_pill = Some("⚡ high");
    live.has_log = true;
    live.tool_count = 1;
    let out = merged_footer(&live, HeaderMarkup::Markdown);
    assert!(out.contains("⚡ high"), "{out}");

    let mut settled = parts();
    settled.outcome = Some(("✅", "Finished"));
    settled.mode_pill = Some("⚡ high");
    let out = merged_footer(&settled, HeaderMarkup::Markdown);
    assert!(!out.contains("⚡ high"), "{out}");
}

// ── G6: failure count ───────────────────────────────────────────────────────

fn tool_line(label: &str, count: u32) -> FlowLine {
    FlowLine::Tool {
        label: label.to_string(),
        context: String::new(),
        raw_context: String::new(),
        timing: None,
        count,
    }
}

#[test]
fn failed_call_count_sums_grouped_failures_only() {
    let lines = vec![
        tool_line("✅ bash", 1),
        tool_line("❌ grep", 2),
        FlowLine::Text("narration".to_string()),
        tool_line("❌ read", 1),
    ];
    assert_eq!(failed_call_count(&lines), 3);
    // A clean log counts zero.
    assert_eq!(failed_call_count(&[tool_line("✅ bash", 4)]), 0);
}

#[test]
fn failure_detail_rides_the_tool_count_segment() {
    let mut p = parts();
    p.tool_count = 5;
    p.fail_count = 2;
    p.has_log = true;
    assert_eq!(
        merged_footer(&p, HeaderMarkup::Markdown),
        "⚙️ 5 tool calls, 2 failed • ⏱ 0:00"
    );

    let mut clean = parts();
    clean.tool_count = 5;
    clean.has_log = true;
    assert_eq!(
        merged_footer(&clean, HeaderMarkup::Markdown),
        "⚙️ 5 tool calls • ⏱ 0:00"
    );
}

// ── G7: phase reactions ─────────────────────────────────────────────────────

#[test]
fn phase_reaction_maps_the_three_tool_classes() {
    assert_eq!(phase_reaction_for_tool("read"), Some("👀"));
    assert_eq!(phase_reaction_for_tool("grep"), Some("👀"));
    assert_eq!(phase_reaction_for_tool("edit_file"), Some("✍"));
    assert_eq!(phase_reaction_for_tool("write_file"), Some("✍"));
    assert_eq!(phase_reaction_for_tool("bash"), Some("⚡"));
    assert_eq!(phase_reaction_for_tool("spawn_agent"), Some("⚡"));
    // Unknown tools never change the reaction.
    assert_eq!(phase_reaction_for_tool("suggest_options"), None);
}

#[test]
fn phase_reaction_fires_only_on_change() {
    let mut state = StreamingState::new_turn(false, false);
    let read = vec!["read".to_string()];
    let edit = vec!["edit_file".to_string()];
    let bash = vec!["bash".to_string()];
    let unknown = vec!["suggest_options".to_string()];

    assert_eq!(next_phase_reaction(&mut state, &read), Some("👀"));
    // Same class again: no re-fire.
    assert_eq!(next_phase_reaction(&mut state, &read), None);
    // Class change fires.
    assert_eq!(next_phase_reaction(&mut state, &edit), Some("✍"));
    assert_eq!(next_phase_reaction(&mut state, &bash), Some("⚡"));
    // An unclassified tool is a no-op, not a reset.
    assert_eq!(next_phase_reaction(&mut state, &unknown), None);
    assert_eq!(next_phase_reaction(&mut state, &bash), None);
}
