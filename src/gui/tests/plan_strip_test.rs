//! The plan strip's cards, drawn from a real plan (#3124).
//!
//! These lived in an inline `mod tests` at the bottom of `plan_strip.rs` until
//! #3124. The layout guard (#3062) freezes inline modules under `gui/` and says
//! where their tests go: beside the module they exercise, reached through
//! `crate::` paths. The file moved whole, and the guard's frozen entry went
//! with it.

use crate::plan_strip::{LineKind, PaneDensity, pane_density, pane_lines, visible_window};
use opencrabs::tui::plan::{PlanDocument, PlanStatus, PlanTask, TaskStatus, TaskType};

fn plan_with(tasks: usize, done: usize, running: Option<usize>) -> PlanDocument {
    let mut plan = PlanDocument::new(uuid::Uuid::new_v4(), "Landing".to_string());
    plan.status = PlanStatus::Active;
    for i in 0..tasks {
        let mut task = PlanTask::new(i + 1, format!("task {i}"), String::new(), TaskType::Edit);
        if i < done {
            task.status = TaskStatus::Completed;
        }
        plan.add_task(task);
    }
    if let Some(i) = running {
        plan.tasks[i].status = TaskStatus::InProgress;
    }
    plan
}

/// #2691: the GUI had no chime call site at all, so the notification the
/// terminal rings was silence in the window. The window's pass reads the
/// strips through `document()` and dedupes with one shared seen set. This
/// pins the data half of that wiring against a real plan file: a settled
/// task counts once, an unchanged re-read counts zero, and the same plan
/// drawn by two strips still counts once.
#[test]
fn a_settled_task_rings_once_across_every_strip_showing_it() {
    use crate::plan_strip::PlanStripState;
    use opencrabs::utils::completion_sound::newly_resolved;
    use std::collections::HashSet;

    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("plan.json");
    let mut plan = plan_with(2, 1, Some(1));
    std::fs::write(
        &path,
        serde_json::to_string(&plan).expect("plan serializes"),
    )
    .expect("plan file written");

    let mut window_strip = PlanStripState::default();
    window_strip.set_path(Some(path.clone()));
    let mut pane_strip = PlanStripState::default();
    pane_strip.set_path(Some(path.clone()));
    assert!(
        window_strip.document().is_some(),
        "the strip loads the plan the chime pass reads"
    );

    // One seen set for the window, the union the Dashboard's ledger keeps
    // in memory and carries to disk per session (#3004).
    let mut seen: HashSet<uuid::Uuid> = HashSet::new();
    assert_eq!(
        newly_resolved(&mut seen, &[window_strip.document(), pane_strip.document()]),
        1,
        "the same settled task in two strips is one chime, not two"
    );
    window_strip.refresh();
    pane_strip.refresh();
    assert_eq!(
        newly_resolved(&mut seen, &[window_strip.document(), pane_strip.document()]),
        0,
        "an unchanged re-read must not ring again"
    );

    // The second task settles and the tool rewrites the file.
    plan.tasks[1].status = TaskStatus::Completed;
    std::fs::write(
        &path,
        serde_json::to_string(&plan).expect("plan serializes"),
    )
    .expect("plan file rewritten");
    window_strip.refresh();
    pane_strip.refresh();
    assert_eq!(
        newly_resolved(&mut seen, &[window_strip.document(), pane_strip.document()]),
        1,
        "the newly settled task rings once"
    );
    assert_eq!(seen.len(), 2, "both settled tasks are recorded");
}

/// #2624: the pane card was a wide box of ellipses in a split. Two faults
/// stacked. A column sized from its own truncating content made gpui
/// measure each line against the width it was about to define, and each
/// line was a width-full block div holding truncating text, which gpui
/// lays out once at a zero flex basis and caches as an ellipsis (#2642).
/// Both halves are pinned: the card owns its width, and each row is a flex
/// row with a growing, shrinkable, truncated child.
#[test]
fn the_pane_card_owns_its_width_and_click_affordance() {
    const SRC: &str = include_str!("../plan_strip.rs");
    let body = SRC
        .split_once("pub fn pane_view(")
        .expect("pane_view exists")
        .1
        .split_once("/// How much of a plan one pane shows")
        .expect("pane_view ends")
        .0;
    assert!(
        body.contains(".w_full()"),
        "the pane card must own its width, not derive it from the text it truncates"
    );
    assert!(
        body.contains(".cursor_pointer()") && body.contains(".hover("),
        "the active plan card looks clickable in both pane render paths"
    );
    assert!(
        body.contains(".when(index == 0") && body.contains("disclosure_icon(color, 1.0)"),
        "the disclosure arrow uses the progress bar's teal on the summary row"
    );
    // The loop builds the row and then pushes it into the column, so the pin
    // reads the builder itself: splitting on the push would leave nothing but
    // the store call in the region (#3124).
    let row = body
        .split_once("let row = div()")
        .expect("pane rows are built in a loop")
        .1;
    let flat: String = row.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains(".flex_row()"),
        "each line is a flex row: {flat}"
    );
    assert!(
        flat.contains(".flex_1()"),
        "the text child grows and shrinks inside that row: {flat}"
    );
    assert!(
        !flat.contains(".w_full() .min_w_0() .overflow_hidden() .truncate()"),
        "the block-div truncate shape is back: gpui lays it out one character wide"
    );
}

/// #2755: `Editing` is the state that owns the approval, and the window
/// drew nothing at all in it while the terminal and Telegram grew an
/// Approve button for the same plan.
#[test]
fn an_editing_plan_gets_a_card_naming_the_plan_and_the_commands() {
    let mut plan = PlanDocument::new(uuid::Uuid::new_v4(), "Ship the card".to_string());
    plan.status = PlanStatus::Editing;
    let lines = crate::plan_strip::editing_lines(&plan);
    assert_eq!(lines[0].0, LineKind::Title);
    assert!(
        lines[0].1.contains("Editing plan") && lines[0].1.contains("Ship the card"),
        "{:?}",
        lines[0]
    );
    assert_eq!(
        lines[1],
        (LineKind::Next, crate::plan_strip::APPROVE_HINT.to_string())
    );
    assert!(crate::plan_strip::APPROVE_HINT.contains("/execute"));
    assert!(crate::plan_strip::APPROVE_HINT.contains("/discard"));

    // A plan with work says how much of it is done, not just how many rows
    // it has; an empty one still says it waits (#2970).
    let sized = plan_with(3, 0, None);
    assert!(
        crate::plan_strip::editing_lines(&sized)[0]
            .1
            .ends_with("0/3"),
        "{:?}",
        crate::plan_strip::editing_lines(&sized)[0]
    );
    assert!(
        crate::plan_strip::editing_lines(&plan_with(3, 2, None))[0]
            .1
            .ends_with("2/3"),
        "the count is progress, so a half-done plan says so"
    );
    assert!(
        crate::plan_strip::editing_lines(&plan)[0]
            .1
            .starts_with("\u{270d}\u{fe0f} Editing plan"),
        "an empty plan is still waiting: {:?}",
        crate::plan_strip::editing_lines(&plan)[0]
    );
    assert!(
        !crate::plan_strip::editing_lines(&plan)[0].1.contains('/'),
        "a design plan has nothing to count, so it prints no fraction: {:?}",
        crate::plan_strip::editing_lines(&plan)[0]
    );
}

/// #2970: the approval card named a count and stopped, so a reader asked to
/// approve a six-task checklist could not see the progress or a single row
/// of it. Telegram draws every row whatever its status, Discord draws the
/// rows beside `done/total`, and the window's own live card draws
/// `done/total`, the bar and the windowed rows. The one card that carries
/// the Approve button was the only surface that showed none of them.
#[test]
fn the_approval_card_shows_the_progress_and_the_rows_it_asks_to_approve() {
    let src = include_str!("../plan_strip.rs");
    let body = src
        .split("pub fn editing_view(")
        .nth(1)
        .and_then(|rest| rest.split("/// The plan as a split pane draws it").next())
        .expect("the editing view body");
    assert!(
        body.contains("progress_header_row(plan, head)"),
        "a checklist plan's header keeps the metrics the live card prints"
    );
    assert!(
        body.contains("task_rows(col, plan)"),
        "the six-row window the live card uses draws here too"
    );
    assert!(
        body.contains("if plan.tasks.is_empty()"),
        "only a plan with nothing to count falls back to the bare header"
    );
    assert_eq!(
        crate::plan_strip::editing_lines(&plan_with(6, 0, None))[0].1,
        "\u{270d}\u{fe0f} Editing plan · Landing · 0/6"
    );
}

/// The card is drawn for Editing only, in both draw paths, and its two
/// taps send the literal commands the terminal sends rather than calling
/// an approval implementation of their own.
#[test]
fn the_approval_card_is_drawn_where_the_taps_can_be_pressed() {
    let src = include_str!("../plan_strip.rs");
    let body = src
        .split("pub fn editing_view(")
        .nth(1)
        .and_then(|rest| rest.split("/// The plan as a split pane draws it").next())
        .expect("the editing view body");
    assert!(
        body.contains("matches!(plan.status, PlanStatus::Editing)"),
        "only a waiting plan gets the approval card"
    );
    assert!(
        body.contains("actions.on_approve") && body.contains("actions.on_discard"),
        "the card renders both taps it is handed"
    );

    // The strip is called from three places after the split (#2822): the
    // split pane's body, the tap builder, and the window's own render for
    // the unsplit case. The order below is the order the one file had.
    let main = concat!(
        include_str!("../dashboard_panes.rs"),
        include_str!("../dashboard_turns.rs"),
        include_str!("../dashboard_render.rs"),
    );
    let panes = main
        .split("fn panes_body(")
        .nth(1)
        .and_then(|rest| rest.split("\n    fn ").next())
        .expect("panes body");
    assert!(
        panes.contains("editing_view(busy, Some(&actions), scope_open, window)"),
        "a split pane draws the waiting plan, not just the running one"
    );
    // The unsplit card moved out of the strip block and into the
    // conversation's trailing rows (#3139): the hint, the offers and the
    // plan card are rows under the last turn now, and a split stands them
    // down because its panes draw their own (#3145). The slice starts at
    // that function and ends where the next one's doc begins, so the card
    // the unsplit window builds is inside it.
    let unsplit = main
        .split("fn chat_trailing(")
        .nth(1)
        .and_then(|rest| {
            rest.split("/// One card, on the bubbles' own column")
                .next()
        })
        .expect("the trailing rows block");
    assert!(
        unsplit.contains("editing_view(busy, actions.as_ref(), scope_open, window)"),
        "the unsplit window draws the waiting plan"
    );

    let taps = main
        .split("fn plan_actions(")
        .nth(1)
        .and_then(|rest| rest.split("\n    fn ").next())
        .expect("the tap builder");
    assert!(
        taps.contains("\"/execute\".to_string()"),
        "Approve sends the command the terminal sends"
    );
    assert!(
        taps.contains("\"/discard\".to_string()"),
        "Discard sends the command the terminal sends"
    );
    assert!(
        taps.contains("send_turn_to(session,"),
        "a tap goes through the composer path that parses the command"
    );
}

#[test]
fn a_wide_pane_shows_the_running_task_and_the_next_two() {
    // #2624: three panes at a readable width keep the detail the user
    // asked for: what is running, and the one or two tasks after it.
    let lines = pane_lines(&plan_with(8, 3, Some(4)), PaneDensity::Tasks, false);
    assert_eq!(lines.len(), 4, "summary, running, two next: {lines:?}");
    // The bar is a drawn track (#3131), so the data line is the count and
    // the view paints track and percentage beside it.
    assert_eq!(lines[0], (LineKind::Bar, "3/8".to_string()));
    assert_eq!(lines[1], (LineKind::Running, "▸ task 4".to_string()));
    assert_eq!(lines[2].0, LineKind::Next);
    assert!(lines[2].1.starts_with("· task 5"), "{:?}", lines[2]);
    assert!(lines[3].1.starts_with("· task 6"), "{:?}", lines[3]);
    assert!(
        !lines.iter().any(|(kind, _)| *kind == LineKind::Title),
        "a pane spends its rows on the work, not on the plan's title"
    );
}

#[test]
fn a_split_grid_separates_the_disclosure_arrow_from_its_summary() {
    // The renderer owns the disclosure arrow, while the data keeps only
    // the readable summary that belongs beside it.
    let lines = pane_lines(&plan_with(8, 3, Some(4)), PaneDensity::Bar, false);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0], (LineKind::Bar, "3/8".to_string()));
    // Four to seven keeps the same progress and running task.
    let summary = pane_lines(&plan_with(8, 3, Some(4)), PaneDensity::Summary, false);
    assert_eq!(summary.len(), 2, "{summary:?}");
    assert_eq!(summary[0], (LineKind::Bar, "3/8".to_string()));
    assert_eq!(summary[1], (LineKind::Running, "▸ task 4".to_string()));
    assert!(
        !summary.iter().any(|(kind, _)| *kind == LineKind::Title),
        "a summary pane spends its rows on the progress and the task"
    );
}

#[test]
fn a_pane_draws_the_track_instead_of_typing_the_bar() {
    // #3131: the glyph string followed the platform font, so the bar read
    // as noise on Linux and as a track on macOS from the same data. The
    // renderer paints the drawn track and the percentage; no glyph ever
    // reaches the pane again.
    let src = include_str!("../plan_strip.rs");
    let panes = src
        .split("pub fn pane_view(")
        .nth(1)
        .and_then(|rest| rest.split("\n    pub fn ").next())
        .expect("pane view body");
    assert!(
        panes.contains("progress_bar_view(percent, color)"),
        "the pane bar row paints the drawn track"
    );
    assert!(
        !pane_lines(&plan_with(8, 3, Some(4)), PaneDensity::Tasks, false)
            .iter()
            .any(|(_, line)| line.contains('█') || line.contains('░')),
        "the pane data never carries glyphs again"
    );
    assert!(
        !pane_lines(&plan_with(8, 3, Some(4)), PaneDensity::Tasks, true)
            .iter()
            .any(|(_, line)| line.contains('█') || line.contains('░')),
        "the expanded pane data never carries glyphs either"
    );
    let track = src
        .split("pub(crate) fn progress_bar_view(")
        .nth(1)
        .expect("track helper")
        .split("}")
        .next()
        .expect("track helper body");
    assert!(
        !track.contains("█") && !track.contains("░"),
        "the drawn track carries no glyph text"
    );
}

#[test]
fn the_density_follows_the_pane_count_width_and_height() {
    // The count decides first, then the measured width, so a narrow
    // column of a three-pane window compacts like a grid leaf, then the
    // pane's height share, because the card parks above the composer
    // (#3458).
    assert_eq!(pane_density(2, 600.0, 900.0), PaneDensity::Tasks);
    assert_eq!(pane_density(3, 400.0, 900.0), PaneDensity::Tasks);
    assert_eq!(pane_density(4, 400.0, 900.0), PaneDensity::Summary);
    assert_eq!(pane_density(7, 400.0, 900.0), PaneDensity::Summary);
    assert_eq!(pane_density(8, 400.0, 900.0), PaneDensity::Bar);
    assert_eq!(pane_density(2, 300.0, 900.0), PaneDensity::Summary);
    assert_eq!(pane_density(2, 200.0, 900.0), PaneDensity::Bar);
    // Height compacts like width (#3458): a short pane reads a bar and a
    // mid one a summary, no matter how wide the window is.
    assert_eq!(pane_density(2, 600.0, 260.0), PaneDensity::Bar);
    assert_eq!(pane_density(2, 600.0, 340.0), PaneDensity::Summary);
}

#[test]
fn the_pane_scroll_block_yields_to_a_short_pane() {
    // #3458: the expanded card parked a fixed 160px scroll block above the
    // composer no matter how short the pane was. The cap now estimates the
    // pane's share of the viewport through the density that chose the
    // shape and floors at two rows, so a short pane scrolls sooner
    // instead of eating the conversation.
    let src = include_str!("../plan_strip.rs");
    let body = src
        .split("pub fn pane_view(")
        .nth(1)
        .and_then(|rest| rest.split("\n    pub fn ").next())
        .expect("pane view body");
    assert!(
        body.contains(".max_h(px(scroll_cap))"),
        "the expanded block caps at the computed share, not a fixed 160: {body}"
    );
    assert!(
        body.contains(".clamp(PANE_MIN_SCROLL, PANE_SCROLL_HEIGHT)"),
        "the cap stays between two rows and the #3124 budget: {body}"
    );
    let budget = src
        .split("pub fn pane_height_budget(")
        .nth(1)
        .expect("budget fn exists")
        .split("\n}")
        .next()
        .expect("budget body");
    assert!(
        budget.contains("viewport_size()") && budget.contains("PANE_HEIGHT_RESERVE"),
        "the height estimate is the viewport minus the chrome the pane never owns: {budget}"
    );
}

#[test]
fn an_expanded_pane_lists_every_task() {
    // A click expands the pane's checklist. Every task is listed, in
    // order, and the card scrolls (#3124): the six-row window it used to
    // borrow from the full card cut the plan off in the one place the user
    // had just asked to read all of it.
    let lines = pane_lines(&plan_with(20, 3, Some(4)), PaneDensity::Bar, true);
    assert_eq!(lines[0].0, LineKind::Title);
    assert_eq!(lines[0].1, "Landing · 3/20");
    // The bar folded into the title row (#3204): no separate Bar line, so
    // the tasks start at index 1 and the count is header + twenty tasks.
    assert_eq!(lines.len(), 21, "header and all twenty tasks");
    assert!(lines[1].1.starts_with("1. "), "{:?}", lines[1]);
    assert!(lines[20].1.starts_with("20. "), "{:?}", lines[20]);
    assert!(lines.iter().skip(1).any(|(k, _)| *k == LineKind::Running));
}

#[test]
fn pane_task_rows_carry_status_marks_and_track_spacing() {
    // #3204: the pane card dropped every status glyph when it moved to
    // drawn bars, and the track touched the percentage with no gap. The
    // full card never lost either, so a split read as a bare list.
    let src = include_str!("../plan_strip.rs");
    let body = src
        .split("pub fn pane_view(")
        .nth(1)
        .and_then(|rest| rest.split("\n    pub fn ").next())
        .expect("pane view body");
    assert!(
        body.contains("LineKind::Running => (\"▶\""),
        "the running row carries the play mark: {body}"
    );
    assert!(
        body.contains("LineKind::Done => (\"☑\""),
        "the finished row carries the checked box: {body}"
    );
    assert!(
        body.contains("\"☐\""),
        "the pending row carries the empty box: {body}"
    );
    assert!(
        body.contains(".ml_2()"),
        "the pane percentage has a left margin so it is not glued to the track: {body}"
    );
    // The title row draws the track in expanded mode, not a separate bar row.
    assert!(
        body.contains("matches!(kind, LineKind::Title)"),
        "the expanded title row draws the track: {body}"
    );
    let header = src
        .split("fn progress_header_row(")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .expect("header row body");
    assert!(
        header.contains(".ml_1()"),
        "the full card percentage has a left margin too: {header}"
    );
}

#[test]
fn a_pane_names_the_idle_states() {
    let complete = plan_with(4, 4, None);
    let lines = pane_lines(&complete, PaneDensity::Tasks, false);
    assert_eq!(lines[1].1, "✓ complete");
    let waiting = plan_with(4, 1, None);
    assert_eq!(
        pane_lines(&waiting, PaneDensity::Tasks, false)[1].1,
        "▸ waiting"
    );
    let mut seed = PlanDocument::new(uuid::Uuid::new_v4(), "Landing".to_string());
    seed.status = PlanStatus::Active;
    let lines = pane_lines(&seed, PaneDensity::Tasks, false);
    assert_eq!(lines.len(), 2, "a plan with no checklist is two lines");
    assert_eq!(lines[0].1, "Landing");
    assert!(lines[1].1.contains("checklist not seeded"));
}

#[test]
fn a_pane_keeps_the_whole_task_title() {
    // #3124: the pane cut every title at 32 or 34 characters while most of
    // its card stood empty, because the card was as wide as the column and
    // the cut was a guess rather than a measurement. The lines carry the
    // title whole; the card measures the longest one, and a row only cuts
    // when the pane is genuinely narrower than its own text.
    let mut plan = plan_with(3, 1, Some(1));
    plan.tasks[1].title = "x".repeat(120);
    plan.tasks[2].title = "y".repeat(120);
    let lines = pane_lines(&plan, PaneDensity::Tasks, false);
    assert_eq!(lines[1].0, LineKind::Running);
    assert_eq!(lines[1].1, format!("▸ {}", "x".repeat(120)));
    assert_eq!(lines[2].1, format!("· {}", "y".repeat(120)));
    // The collapsed bar carries the count; the percentage is the view's own
    // job now (#3131), so the pane line stops at "1/3".
    assert_eq!(
        lines[0],
        (LineKind::Bar, "1/3".to_string()),
        "{:?}",
        lines[0]
    );
}

#[test]
fn window_centres_on_the_running_task_and_never_overruns() {
    assert_eq!(visible_window(3, Some(1)), (0, 3));
    assert_eq!(visible_window(20, Some(0)), (0, 6));
    assert_eq!(visible_window(20, Some(10)), (7, 6));
    assert_eq!(visible_window(20, None), (0, 6));
    // Every case stays inside the task list, so no row is ever dropped
    // by a window that starts past the end.
    for total in 1..40 {
        for current in [None, Some(0), Some(total / 2), Some(total - 1)] {
            let (start, len) = visible_window(total, current);
            assert!(start + len <= total, "{total} {current:?} -> {start} {len}");
        }
    }
}

#[test]
fn the_checklist_header_gives_the_title_the_slack() {
    // #2496: the header row packed to the left, so a wide card carried a
    // dead band on the right and a long title pushed the bar out of it.
    // The title takes the slack and truncates; the metrics keep their
    // width at the trailing edge. The row is one helper now, because the
    // approval card prints the same metrics as the live card (#2970).
    let src = include_str!("../plan_strip.rs");
    let body = src
        .split("fn progress_header_row(plan: &PlanDocument, text: String) -> Div {")
        .nth(1)
        .and_then(|rest| rest.split("\nfn ").next())
        .expect("the header row body");
    assert!(body.contains(".flex_1()"), "the title takes the slack");
    assert!(
        body.contains(".flex_none()"),
        "the metric group keeps its width"
    );
    assert!(body.contains(".truncate()"), "a long title is cut");
    assert!(
        src.contains("progress_header_row(plan, head)")
            && src.contains("progress_header_row(plan, header)"),
        "the live card and the approval card both draw through it"
    );
}

/// #3193: the card leads with its title in bold and the task in flight is
/// cyan. The selectable-text conversion (#2678) dropped the weight silently,
/// and plain body text drowned the running row into the list, so both facts
/// are pinned where a restyle cannot shed them again. `small_bold_style` is
/// the weight-carrying style the completed card draws through, and its own
/// body carries the weight in the style, not on the div.
#[test]
fn the_plan_card_leads_with_bold_and_the_running_task_is_cyan() {
    let src = include_str!("../plan_strip.rs");
    let header = src
        .split("fn progress_header_row(plan: &PlanDocument, text: String) -> Div {")
        .nth(1)
        .and_then(|rest| rest.split("\nfn ").next())
        .expect("the header row body");
    assert!(
        header.contains(".font_weight(FontWeight::BOLD)"),
        "the card's title is bold"
    );
    let row = src
        .split("fn task_row(task: &PlanTask) -> Div {")
        .nth(1)
        .and_then(|rest| rest.split("\nfn ").next())
        .expect("the task row body");
    let running = row
        .split("TaskStatus::InProgress) {")
        .nth(1)
        .and_then(|rest| rest.split('}').next())
        .expect("the running branch of the title's colour");
    assert!(
        running.contains("palette::current().teal"),
        "the task in flight is cyan: {running:?}"
    );
    let transcript = include_str!("../transcript.rs");
    let bold = transcript
        .split("pub(crate) fn small_bold_style(size: f32, color: u32) -> TextStyle {")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the bold style body");
    assert!(
        bold.contains("font_weight: gpui::FontWeight::BOLD"),
        "the bold style carries its weight in the TextStyle"
    );
    let completed = src
        .split("pub fn completed_plan_card(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the completed card body");
    assert!(
        completed.contains("small_bold_style(SMALL_TEXT_SIZE, palette::current().teal)"),
        "the completed card's header draws through the bold style"
    );
}

/// #2678: a finished plan's card is text the user reads, so each of its
/// lines has to be a selectable segment, spelled exactly as `copy_text`
/// spells it. Otherwise the only thing a drag can copy is the whole card.
#[test]
fn the_completed_card_draws_one_selectable_line_per_copy_line() {
    let src = include_str!("../plan_strip.rs");
    let body = src
        .split("pub fn completed_plan_card(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("the completed card body");
    assert_eq!(
        body.matches(["selectable_", "styled_text("].concat().as_str())
            .count(),
        3,
        "the header, the task rows and the footer are all selectable"
    );
    // The draw spells the tick as an escape while `copy_text` spells it as
    // the character, so compare the way the code renders it rather than the
    // bytes it happens to be written with.
    let rendered = body.replace("\\u{2611}", "\u{2611}");
    assert!(
        rendered.contains("\u{2611} {}. {}") && body.contains("task.order, task.title"),
        "a task line is spelled the way copy_text spells it"
    );
    assert!(
        !body.contains(".text_xs()"),
        "a selectable line carries its size in the style, not on the div"
    );
}

/// A plan card is as wide as its words (#3124).
///
/// The cards used to be as wide as the column they sat in, which on a wide
/// window is most of a screen of empty fill behind a two-word plan. Each one now
/// measures its own longest row through the live text system and caps itself
/// there, so the four shapes cannot drift back to a full-width slab one at a
/// time.
#[test]
fn every_plan_card_is_as_wide_as_its_words() {
    let src = include_str!("../plan_strip.rs");
    assert_eq!(
        src.matches(".max_w(px(").count(),
        3,
        "the unseeded row, the approval card and the live checklist each cap \
         themselves; the pane card fills its column and truncates (#3204)"
    );
    for (name, anchor, end) in [
        ("unseeded", "pub fn view(", "pub fn editing_view("),
        (
            "approval",
            "pub fn editing_view(",
            "/// The plan as a split pane draws it",
        ),
        (
            "pane",
            "pub fn pane_view(",
            "/// What the approval card calls the plan",
        ),
        ("checklist", "fn checklist(", "/// A historical checklist"),
    ] {
        let card = src
            .split(anchor)
            .nth(1)
            .and_then(|rest| rest.split(end).next())
            .unwrap_or_else(|| panic!("missing the {name} card between {anchor:?} and {end:?}"));
        if name == "pane" {
            // The pane card fills its column and truncates at the edge:
            // no content-width cap, because the pane IS the cap (#3204).
            assert!(
                card.contains(".w_full()"),
                "the {name} card fills the pane and truncates at its edge: {card}"
            );
            assert!(
                !card.contains(".max_w(px(card_width("),
                "the {name} card has no artificial cap narrower than the pane: {card}"
            );
        } else {
            assert!(
                card.contains(".max_w(px(") && card.contains("card_width("),
                "the {name} card measures its longest row and caps itself there: {card}"
            );
        }
    }
    assert_eq!(
        src.matches("fn fit(").count(),
        0,
        "and no card cuts a title by character count any more"
    );
}

#[test]
fn a_split_draws_the_plan_once_and_the_hint_still_rides_the_chat() {
    // #3145: the chat leaf of a split draws its plan card and its offers in
    // its own chrome (#2530), compact for the width the leaf has (#2624) and
    // pinned so a waiting plan's taps cannot scroll away (#2755). The trailing
    // rows added in #3139 are the unsplit window's copy. Building them in a
    // split as well put two plan cards, and two offer cards, on the chat leaf
    // of every split.
    let src = include_str!("../dashboard_render.rs");
    let body = src
        .split("fn chat_trailing(")
        .nth(1)
        .and_then(|rest| rest.split("fn session_row(").next())
        .expect("chat trailing");
    assert!(
        body.contains("let split = self.window_is_split();"),
        "the trailing rows ask whether the window is split"
    );
    // The hint is built before the gate, because no pane draws one.
    let before_gate = body
        .split("let split = self.window_is_split();")
        .next()
        .expect("the gate");
    assert!(
        before_gate.contains("hint_line(&hint, cx)"),
        "the hint is built for every window, split or not"
    );
    assert_eq!(
        body.matches("if !split").count(),
        2,
        "both the offers card and the plan card are gated on not being split"
    );
    // The offers card is built by `offers_row`, the one builder the chat and
    // a paired crab's pane share (#3367), so the gate holds the call and the
    // builder is what draws the strip.
    let offers = body.split("if !split").nth(1).expect("the first gate");
    assert!(
        offers.contains("self.offers_row(sid, cx)"),
        "the offers card stands down in a split"
    );
    let offers_row = src
        .split("pub(crate) fn offers_row(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("the offers builder");
    assert!(
        offers_row.contains("options_strip("),
        "and that call is the offers card"
    );
    let plan = body.split("if !split").nth(2).expect("the second gate");
    assert!(
        plan.contains("editing_view("),
        "the plan card stands down in a split"
    );
}

/// Every card measures the size its rows paint at (#3197).
///
/// The budget shaped text at the fixed `SMALL_TEXT_SIZE` in the regular weight,
/// while the rows drew `text_xs` (which is `rems(0.75)`, so it follows the zoom
/// knob) and the header drew bold. The budget came out short, the truncating
/// title absorbed the whole deficit, and the bar and the count were crowded on
/// a card that still had width to spare. One helper, one bold shaping call, and
/// the chip the exception: it paints at a fixed pixel size, so it measures at
/// the constant.
#[test]
fn every_card_measures_the_size_its_rows_paint_at() {
    let src = include_str!("../plan_strip.rs");
    let body_of = |anchor: &str, end: &str| -> String {
        src.split(anchor)
            .nth(1)
            .and_then(|rest| rest.split(end).next())
            .unwrap_or_else(|| panic!("missing {anchor:?}"))
            .to_string()
    };

    let helper = body_of("fn card_text_size(", "\n}");
    assert!(
        helper.contains("rem_size()") && helper.contains("0.75"),
        "the paint size is the rem times the text_xs factor, not a constant: {helper}"
    );

    let header = body_of("fn header_width(", "\nfn ");
    assert!(
        header.contains("bold_line_width("),
        "the header title is measured in the weight it paints: {header}"
    );
    assert!(
        header.contains("card_text_size(window)"),
        "the header row is measured at the size it paints: {header}"
    );

    // The pane card fills its pane and truncates at the edge (#3204): it has
    // no content-width cap, so it never calls card_text_size. Only the cards
    // that measure their own width need to shape at the paint size.
    let body = body_of("fn task_row_width(", "\nfn ");
    assert!(
        body.contains("card_text_size(window)"),
        "the task row is measured at the size it paints: {body}"
    );

    let chip = body_of("fn action_chip_width(", "}\n");
    assert!(
        chip.contains("SMALL_TEXT_SIZE") && !chip.contains("card_text_size"),
        "the approval chip paints at a fixed pixel size, so it keeps the \
         constant: {chip}"
    );

    let pane = body_of(
        "pub fn pane_view(",
        "/// What the approval card calls the plan",
    );
    assert!(
        pane.contains(".items_center()"),
        "the pane row centres its track and its count on one line: {pane}"
    );
}

/// A design document the validator accepts: every label has text after it
/// and the steps are numbered.
fn filled_design() -> String {
    "# Ship the card\n\n\
     ## Context\n\
     - **Problem:** the card offered Approve before the plan could be approved.\n\
     - **Target state:** Approve is offered only when /execute goes through.\n\
     - **Intent:** gate the card on the test the command runs.\n\n\
     ## Implementation steps\n\
     1. Read the design beside the plan.\n\
     2. Offer Approve only when it passes.\n"
        .to_string()
}

/// #3514: the card drew Approve on `status == Editing` alone, so it offered
/// the tap while `/execute` refused the very same plan. Whether the command
/// answers is decided in the design `.md` beside the plan JSON, and that file
/// is written on its own. This pins the strip's half of the fix: it reads the
/// design, it keys its cache on both files, and a design written after the
/// plan settled flips the answer with the plan file untouched.
#[test]
fn the_strip_reads_the_design_and_keys_its_cache_on_it() {
    let dir = tempfile::tempdir().expect("temporary plan directory");
    let json = dir.path().join(".opencrabs_plan_strip.json");
    let md = dir.path().join(".opencrabs_plan_strip.md");
    let mut plan = PlanDocument::new(uuid::Uuid::new_v4(), "Ship the card".to_string());
    plan.status = PlanStatus::Editing;
    std::fs::write(&json, serde_json::to_string(&plan).unwrap()).unwrap();
    std::fs::write(
        &md,
        opencrabs::utils::plan_files::design_scaffold("Ship the card"),
    )
    .unwrap();

    let mut strip = crate::plan_strip::PlanStripState::default();
    strip.set_path(Some(json.clone()));
    assert!(
        strip.blocker().is_some(),
        "a scaffold has nothing to approve yet: {:?}",
        strip.blocker()
    );
    let scaffold_read = strip.file_stamp();
    assert!(
        scaffold_read.design.is_some(),
        "the design is part of what the strip read"
    );

    // The design is finished. The plan file is not written again.
    std::fs::write(&md, filled_design()).unwrap();
    strip.refresh();
    assert_eq!(
        strip.blocker(),
        None,
        "a finished design is a plan /execute approves"
    );
    let design_read = strip.file_stamp();
    assert_eq!(
        design_read.plan, scaffold_read.plan,
        "the plan file never moved"
    );
    assert_ne!(
        design_read.design, scaffold_read.design,
        "the design write is what the cache key caught"
    );

    // A design removed again is a draft with nothing to approve.
    std::fs::remove_file(&md).unwrap();
    strip.refresh();
    assert!(
        strip.blocker().is_some(),
        "no design file, no approve: {:?}",
        strip.blocker()
    );
    assert_eq!(strip.file_stamp().design, None);

    // A paired crab's plan has no file here to read: the host answers
    // /execute. Its card keeps the two taps it offered before the gate.
    let mut remote = crate::plan_strip::PlanStripState::default();
    remote.set_remote_document(Some((
        "paired".to_string(),
        Some(serde_json::to_value(&plan).unwrap()),
    )));
    assert_eq!(
        remote.blocker(),
        None,
        "a paired crab's design is not this window's to judge"
    );

    // The refresh path carries both halves: the design is in the cache key,
    // and the blocker is the command's own test.
    let src = include_str!("../plan_strip.rs");
    let refresh = src
        .split("pub fn refresh(")
        .nth(1)
        .and_then(|rest| rest.split("pub fn file_stamp(").next())
        .expect("the refresh body");
    assert!(
        refresh.contains("self.design_stamp == design_stamp"),
        "a design rewrite alone re-reads the strip: {refresh}"
    );
    assert!(
        refresh.contains("approve_blocker("),
        "readiness is the command's test, not a second guess: {refresh}"
    );
}

/// #3514: which taps the approval card offers is one decision, made from the
/// three facts that settle it. No session means there is nothing to send a
/// command through. A turn in flight is the first thing `/execute` answers,
/// and it answers no. A blocker is the next reason it would refuse, so Approve
/// is withheld. Anything else is a plan an Approve approves.
#[test]
fn the_card_offers_approve_only_where_execute_answers() {
    use crate::plan_strip::{ApprovalTaps, approval_taps};
    use opencrabs::utils::plan_mode::ApproveBlocker;

    let blocker = ApproveBlocker {
        refusal: "Plan not ready to approve: the design is the scaffold.".to_string(),
        brief: "`**Problem:**` needs non-empty text after the label (+3 more)".to_string(),
    };
    assert_eq!(approval_taps(true, None, false), ApprovalTaps::Both);
    assert_eq!(
        approval_taps(true, Some(&blocker), false),
        ApprovalTaps::Blocked
    );
    assert_eq!(approval_taps(false, None, false), ApprovalTaps::None);
    assert_eq!(
        approval_taps(false, Some(&blocker), false),
        ApprovalTaps::None,
        "no session beats a blocker: there is nothing to send either command through"
    );
    assert_eq!(
        approval_taps(true, None, true),
        ApprovalTaps::Drafting,
        "a turn in flight is the first thing /execute answers, and it answers no"
    );
    assert_eq!(
        approval_taps(true, Some(&blocker), true),
        ApprovalTaps::Drafting,
        "so it is the turn the card reports, not the design behind it"
    );
    assert_eq!(
        approval_taps(false, None, true),
        ApprovalTaps::None,
        "and no session still beats a running turn"
    );
}

/// #3514: the hint names `/execute`, so it is only true while an Approve goes
/// through. A blocked card carries the blocker's brief instead, and never
/// sends the reader to a command that will refuse.
#[test]
fn a_blocked_card_says_why_instead_of_naming_execute() {
    use crate::plan_strip::{APPROVE_HINT, ApprovalTaps, NOT_READY, approval_tail};
    use opencrabs::utils::plan_mode::ApproveBlocker;

    let blocker = ApproveBlocker {
        refusal: "Plan not ready to approve: the design is the scaffold.".to_string(),
        brief: "`**Problem:**` needs non-empty text after the label (+3 more)".to_string(),
    };
    let hint = vec![(LineKind::Next, APPROVE_HINT.to_string())];
    assert_eq!(approval_tail(ApprovalTaps::Both, None), hint);
    assert_eq!(
        approval_tail(ApprovalTaps::None, None),
        hint,
        "a card with no session still names the two commands"
    );
    let blocked = approval_tail(ApprovalTaps::Blocked, Some(&blocker));
    assert_eq!(
        blocked,
        vec![(
            LineKind::Next,
            format!("{NOT_READY}: `**Problem:**` needs non-empty text after the label (+3 more)"),
        )],
        "the line is the blocker's brief: the command's own answer, cut to one line"
    );
    assert!(
        blocked[0].1.starts_with(NOT_READY) && !blocked[0].1.contains("/execute"),
        "the line leads with the state and never names the command that refuses: {:?}",
        blocked
    );
}

/// #3514: the card drew both taps on `status == Editing` alone. The chip row
/// and the width budget both follow `approval_taps` now, so an unconditional
/// Approve cannot come back through either.
#[test]
fn the_editing_view_draws_its_chips_and_its_width_from_the_taps() {
    let src = include_str!("../plan_strip.rs");
    let body = src
        .split("pub fn editing_view(")
        .nth(1)
        .and_then(|rest| rest.split("/// The plan as a split pane draws it").next())
        .expect("the editing view body");
    assert!(
        body.contains("approval_taps(actions.is_some(), self.blocker(), busy)"),
        "the taps are decided once, from the session, the blocker and the turn: {body}"
    );
    assert!(
        body.contains("approval_tail(taps, self.blocker())"),
        "the line under the rows follows the same decision: {body}"
    );

    // The budget runs from its first row to the column it sizes.
    let budget = body
        .split("let mut widths")
        .nth(1)
        .and_then(|rest| rest.split("let mut col").next())
        .expect("the width budget");
    assert_eq!(
        budget.matches("APPROVE_LABEL").count(),
        1,
        "Approve is budgeted once: {budget}"
    );
    assert!(
        budget
            .split("APPROVE_LABEL")
            .next()
            .unwrap_or_default()
            .contains("ApprovalTaps::Both =>"),
        "and that once sits behind Both: {budget}"
    );
    assert_eq!(
        budget.matches("DISCARD_LABEL").count(),
        2,
        "Discard is budgeted for both decisions that draw it: {budget}"
    );
    assert!(
        budget
            .split("DISCARD_LABEL")
            .nth(1)
            .and_then(|rest| rest.split("DISCARD_LABEL").next())
            .unwrap_or_default()
            .contains("ApprovalTaps::Blocked =>"),
        "a blocked plan's card is as wide as its one chip: {budget}"
    );

    assert!(
        budget.contains("ApprovalTaps::None | ApprovalTaps::Drafting => {}"),
        "a card with nothing to press budgets no chip, a running turn included: {budget}"
    );

    // The chip row: nothing without a session or with a turn in flight,
    // Approve only behind Both, Discard wherever there is a decision.
    let row = body
        .split("if let Some(actions) = actions")
        .nth(1)
        .and_then(|rest| rest.split("Some(col)").next())
        .expect("the chip row");
    assert!(
        row.contains("&& matches!(taps, ApprovalTaps::Both | ApprovalTaps::Blocked)"),
        "a card with no session or a turn in flight offers no chip: {row}"
    );
    assert!(
        row.split("APPROVE_LABEL")
            .next()
            .unwrap_or_default()
            .contains("if taps == ApprovalTaps::Both {"),
        "the Approve chip sits behind its gate: {row}"
    );
    assert_eq!(
        row.matches("actions.on_approve").count(),
        1,
        "one Approve chip: {row}"
    );
    assert_eq!(
        row.matches("actions.on_discard").count(),
        1,
        "one Discard chip: {row}"
    );
}

/// #3514, end to end on the strip's own state: a plan whose design is still
/// the scaffold withholds Approve and says why. The design finished, with the
/// plan file never rewritten, the same card offers both taps under the hint.
#[test]
fn the_card_follows_the_strip_from_blocked_to_ready() {
    use crate::plan_strip::{APPROVE_HINT, ApprovalTaps, NOT_READY, approval_tail, approval_taps};

    let dir = tempfile::tempdir().expect("temporary plan directory");
    let json = dir.path().join(".opencrabs_plan_card.json");
    let md = dir.path().join(".opencrabs_plan_card.md");
    let mut plan = PlanDocument::new(uuid::Uuid::new_v4(), "Ship the card".to_string());
    plan.status = PlanStatus::Editing;
    std::fs::write(&json, serde_json::to_string(&plan).unwrap()).unwrap();
    std::fs::write(
        &md,
        opencrabs::utils::plan_files::design_scaffold("Ship the card"),
    )
    .unwrap();

    let mut strip = crate::plan_strip::PlanStripState::default();
    strip.set_path(Some(json.clone()));
    let card = |strip: &crate::plan_strip::PlanStripState| {
        let taps = approval_taps(true, strip.blocker(), false);
        (taps, approval_tail(taps, strip.blocker()))
    };
    let (taps, lines) = card(&strip);
    assert_eq!(
        taps,
        ApprovalTaps::Blocked,
        "a scaffold has nothing to approve"
    );
    assert!(
        lines[0].1.starts_with(NOT_READY),
        "and the card says what is missing instead of naming /execute: {:?}",
        lines
    );

    std::fs::write(&md, filled_design()).unwrap();
    strip.refresh();
    let (taps, lines) = card(&strip);
    assert_eq!(taps, ApprovalTaps::Both, "a finished design approves");
    assert_eq!(
        lines[0].1, APPROVE_HINT,
        "and the hint, which names /execute, is true again"
    );
}

/// #3514: while a turn runs in the conversation `/execute` refuses, so even a
/// ready plan's card offers nothing and says why, in place of the hint that
/// would send the reader to the command.
#[test]
fn a_running_turn_takes_both_taps_off_the_card() {
    use crate::plan_strip::{
        APPROVE_HINT, ApprovalTaps, DRAFTING_LINE, approval_tail, approval_taps,
    };
    use opencrabs::utils::plan_mode::ApproveBlocker;

    // The plan itself is ready: idle, the same facts offer both taps.
    assert_eq!(approval_taps(true, None, false), ApprovalTaps::Both);
    assert_eq!(approval_taps(true, None, true), ApprovalTaps::Drafting);
    let drafting = vec![(LineKind::Next, DRAFTING_LINE.to_string())];
    assert_eq!(
        approval_tail(ApprovalTaps::Drafting, None),
        drafting,
        "the card carries the one line about the turn"
    );
    assert!(
        !DRAFTING_LINE.contains("/execute") && DRAFTING_LINE != APPROVE_HINT,
        "the line never names the command that refuses: {DRAFTING_LINE}"
    );

    // A design that is not ready is still not ready under a running turn,
    // but the turn is the first refusal, so it is the one the card reports.
    let blocker = ApproveBlocker {
        refusal: "Plan not ready to approve: the design is the scaffold.".to_string(),
        brief: "`**Problem:**` needs non-empty text after the label (+3 more)".to_string(),
    };
    assert_eq!(
        approval_tail(ApprovalTaps::Drafting, Some(&blocker)),
        drafting,
        "the turn outranks the design"
    );
}

/// #3514: the card cannot see whether a turn is running, so every caller
/// hands it that fact. The window's two cards ask `running_here`, the test
/// `/execute` runs, and a pane's own card reads the turn the pane runs.
#[test]
fn every_caller_tells_the_card_whether_a_turn_is_running() {
    let panes = include_str!("../dashboard_panes.rs");
    let render = include_str!("../dashboard_render.rs");
    let pane = include_str!("../pane_view.rs");
    let chat_leaf = panes
        .split("fn panes_body(")
        .nth(1)
        .and_then(|rest| rest.split("\n    fn ").next())
        .expect("panes body");
    assert!(
        chat_leaf.contains("let busy = self.running_here(*session, cx);")
            && chat_leaf.contains("editing_view(busy, Some(&actions), scope_open, window)"),
        "the chat leaf of a split hands the card the command's own test: {chat_leaf}"
    );
    let unsplit = render
        .split("fn chat_trailing(")
        .nth(1)
        .and_then(|rest| {
            rest.split("/// One card, on the bubbles' own column")
                .next()
        })
        .expect("the trailing rows block");
    assert!(
        unsplit.contains("let busy = open.is_some_and(|session| self.running_here(session, cx));")
            && unsplit.contains("editing_view(busy, actions.as_ref(), scope_open, window)"),
        "the unsplit window hands the card the same test: {unsplit}"
    );
    assert!(
        pane.contains(".editing_view(self.busy, Some(&actions), scope_open, window)"),
        "a pane's card reads the turn the pane itself runs: {pane}"
    );
    for (name, src) in [
        ("dashboard_panes.rs", panes),
        ("dashboard_render.rs", render),
        ("pane_view.rs", pane),
    ] {
        assert!(
            !src.contains("editing_view(Some(&actions), window)")
                && !src.contains("editing_view(actions.as_ref(), window)"),
            "{name} still has a caller on the old shape, with no turn to read"
        );
    }
}

/// The compact pane's disclosure and status-mark containers scale with zoom
/// (#3539): they must be rem-based so the icons/glyphs inside never outgrow
/// their boxes and overlap neighbours.
#[test]
fn pane_view_icon_containers_are_rem_based() {
    let src = include_str!("../plan_strip.rs");
    let pane = src.find("fn pane_view(").expect("pane_view exists");
    let tail = src.get(pane..).expect("char boundary");
    // The method ends at the first column-0 close brace. A fixed 3000-byte
    // window stopped reaching the containers once the scope row (#3542) grew
    // pane_view, and a wider fixed count would read the next method too.
    let end = tail.find("\n}").map(|n| n + 1).unwrap_or(tail.len());
    let body = tail.get(..end).expect("char boundary");
    assert!(
        body.contains(".w(rems(1.0))"),
        "the disclosure/status containers use rems so they scale with zoom (#3539)"
    );
    assert!(
        !body.contains(".w(px(16.0))"),
        "the old fixed-px containers must be gone; they caused overlap at zoom"
    );
}

/// #3542: the card that asks for an Approve never said what the plan was
/// about to do. The design beside the plan holds that, section by section,
/// and the strip now keeps it for the card's `Plan scope` row. An unfilled
/// scaffold is not prose, a missing design is none, a plan that is not
/// waiting on approval shows none, and a paired crab's design is the host's.
#[test]
fn the_strip_keeps_the_design_sections_for_the_scope_row() {
    use crate::plan_strip::PlanStripState;
    use opencrabs::utils::plan_prose::prose_sections_from_md_body;

    let dir = tempfile::tempdir().expect("temporary plan directory");
    let json = dir.path().join(".opencrabs_plan_scope.json");
    let md = dir.path().join(".opencrabs_plan_scope.md");
    let mut plan = PlanDocument::new(uuid::Uuid::new_v4(), "Ship the card".to_string());
    plan.status = PlanStatus::Editing;
    std::fs::write(&json, serde_json::to_string(&plan).unwrap()).unwrap();
    std::fs::write(
        &md,
        opencrabs::utils::plan_files::design_scaffold("Ship the card"),
    )
    .unwrap();

    let mut strip = PlanStripState::default();
    strip.set_path(Some(json.clone()));
    assert_eq!(
        strip.scope(),
        None,
        "an unfilled scaffold has no prose to show: no row"
    );
    assert_eq!(
        prose_sections_from_md_body(""),
        None,
        "the body a missing design reads as gives no row either"
    );

    // The design is finished, the plan file is not written again: the design
    // is in the strip's cache key (#3514).
    std::fs::write(&md, filled_design()).unwrap();
    strip.refresh();
    let headings: Vec<&str> = strip
        .scope()
        .expect("a finished design is the plan's scope")
        .iter()
        .filter_map(|section| section.heading.as_deref())
        .collect();
    assert_eq!(
        headings,
        ["Context", "Implementation steps"],
        "one section per `##` of the design, in its order"
    );

    // The plan left Editing: its card is the live one, with no scope to ask
    // about.
    plan.status = PlanStatus::Active;
    std::fs::write(&json, serde_json::to_string(&plan).unwrap()).unwrap();
    strip.refresh();
    assert_eq!(strip.scope(), None, "a running plan shows no scope row");

    // A paired crab's design does not travel with its document (#3542).
    plan.status = PlanStatus::Editing;
    let mut remote = PlanStripState::default();
    remote.set_remote_document(Some((
        "paired".to_string(),
        Some(serde_json::to_value(&plan).unwrap()),
    )));
    assert_eq!(
        remote.scope(),
        None,
        "the host's design is not this window's to show"
    );
}

/// #3542: closed, the row is the label and every section heading on one
/// line. Open, the body is each heading followed by its prose as plain lines,
/// in the design's order, with the text before the first `##` kept and drawn
/// without a heading.
#[test]
fn the_closed_scope_names_each_section_and_the_open_one_shows_their_prose() {
    use crate::plan_strip::{SCOPE_LABEL, ScopeLine, scope_body, scope_peek};
    use opencrabs::utils::plan_prose::prose_sections_from_md_body;

    let sections = prose_sections_from_md_body(&filled_design()).expect("the sections");
    assert_eq!(
        scope_peek(Some(&sections)),
        Some(format!("{SCOPE_LABEL} · Context · Implementation steps")),
        "the closed row is the label and the headings"
    );
    assert_eq!(scope_peek(None), None, "no prose is no row");
    assert_eq!(
        scope_peek(Some(&[])),
        Some(SCOPE_LABEL.to_string()),
        "a design with no `##` still names its row"
    );

    let lines = scope_body(&sections);
    let headings: Vec<&str> = lines
        .iter()
        .filter(|(kind, _)| *kind == ScopeLine::Heading)
        .map(|(_, text)| text.as_str())
        .collect();
    assert_eq!(
        headings,
        ["Context", "Implementation steps"],
        "one heading line per section, in order"
    );
    assert_eq!(
        lines[1],
        (
            ScopeLine::Body,
            "• Problem: the card offered Approve before the plan could be approved.".to_string()
        ),
        "the prose under a heading is plain text with its bullets"
    );
    assert_eq!(
        lines[5],
        (
            ScopeLine::Body,
            "1. Read the design beside the plan.".to_string()
        ),
        "numbered steps come through as written"
    );

    let preamble = prose_sections_from_md_body(
        "# Ship the card\n\nRead this first.\n\n## Context\n- **Problem:** x\n",
    )
    .expect("the sections");
    assert_eq!(
        preamble[0].heading, None,
        "text before the first `##` is kept"
    );
    assert_eq!(
        scope_body(&preamble)[0],
        (ScopeLine::Body, "Read this first.".to_string()),
        "and drawn as a line of its own"
    );
    assert_eq!(
        scope_peek(Some(&preamble)),
        Some(format!("{SCOPE_LABEL} · Context")),
        "the preamble adds nothing to the closed row"
    );
}

/// #3542: the card draws no markdown. A list item is a bullet, a hollow one
/// under another item; bold marks go; a heading loses its `#`s; a bullet with
/// nothing after it is no line at all.
#[test]
fn scope_text_is_plain_words_with_bullets() {
    use crate::plan_strip::scope_text;

    assert_eq!(scope_text("- **Problem:** x"), "• Problem: x");
    assert_eq!(scope_text("  - a nested **thing**"), "◦ a nested thing");
    assert_eq!(scope_text("* starred item"), "• starred item");
    assert_eq!(scope_text("### Step one"), "Step one");
    assert_eq!(scope_text("1. Do it"), "1. Do it");
    assert_eq!(scope_text("**Bold** opening line"), "Bold opening line");
    assert_eq!(scope_text("- "), "", "a bare bullet is a placeholder");
    assert_eq!(scope_text("*"), "", "a bare star is a placeholder");
}

/// #3542: the open state is one set of plan ids on the window. A plan the
/// window has never seen is closed, a press opens it, the next press on the
/// same row closes it, and no press moves another plan's row.
#[test]
fn the_scope_opens_and_closes_one_plan_at_a_time() {
    use crate::plan_strip::toggle_scope;
    use std::collections::HashSet;

    let one = uuid::Uuid::new_v4();
    let two = uuid::Uuid::new_v4();
    let mut open = HashSet::new();
    assert!(!open.contains(&one), "a new plan starts closed");
    toggle_scope(&mut open, one);
    assert_eq!(open, HashSet::from([one]), "a press opens its row");
    toggle_scope(&mut open, two);
    assert_eq!(
        open,
        HashSet::from([one, two]),
        "each plan keeps its own row"
    );
    toggle_scope(&mut open, one);
    assert_eq!(open, HashSet::from([two]), "the next press closes it");
}

/// #3542: the row is one closed line in the card's width budget and the prose
/// under it never is; a press on the row is the row's own; an open scope is a
/// scroll block, so a long design cannot push Approve off the card.
#[test]
fn the_scope_row_is_one_budgeted_line_and_its_prose_scrolls() {
    let src = include_str!("../plan_strip.rs");
    let body_of = |anchor: &str, end: &str| -> String {
        src.split(anchor)
            .nth(1)
            .and_then(|rest| rest.split(end).next())
            .unwrap_or_else(|| panic!("missing {anchor:?}"))
            .to_string()
    };

    let card = body_of(
        "pub fn editing_view(",
        "/// The plan as a split pane draws it",
    );
    assert!(
        card.contains("let scope = scope_peek(self.scope());"),
        "no prose is no row: {card}"
    );
    assert!(
        card.contains("widths.push(scope_row_width(window, peek));"),
        "the closed row is what the card is measured against: {card}"
    );
    assert!(
        card.contains("actions.map(|actions| actions.on_toggle_scope.clone())")
            && card.contains("if scope_expanded {"),
        "the row carries the window's tap and the prose follows only when open: {card}"
    );

    let row = body_of("fn scope_row(", "\nfn scope_body_view(");
    assert!(
        row.contains("plan-scope-{}") && row.contains("cx.stop_propagation();"),
        "the row is its own element and keeps its press to itself: {row}"
    );
    assert!(
        row.contains(".on_click("),
        "the row hands the press to the window's tap: {row}"
    );

    let prose = body_of("fn scope_body_view(", "\nfn scope_height_cap(");
    assert!(
        prose.contains(".whitespace_normal()"),
        "the prose wraps at the card's edge: {prose}"
    );
    assert!(
        prose.contains(".max_h(px(scope_height_cap(window)))")
            && prose.contains(".overflow_y_scroll()"),
        "a long design scrolls inside its block: {prose}"
    );

    // The card's width is one cap on the column (#3124). The prose wraps at
    // it and never brings a second.
    assert_eq!(
        src.matches(".max_w(px(").count(),
        3,
        "the scope adds no width cap of its own"
    );
}

/// #3542: the open set lives on the window, keyed by plan id. Every place
/// that draws the card reads it after the strip's refresh, the window's taps
/// and a pane's taps both flip it there, and the pane stamp folds it in, so
/// a cached pane redraws when its scope is opened from elsewhere.
#[test]
fn the_window_owns_the_open_scope_and_every_card_reads_it() {
    let panes = include_str!("../dashboard_panes.rs");
    let render = include_str!("../dashboard_render.rs");
    let turns = include_str!("../dashboard_turns.rs");
    let pane = include_str!("../pane_view.rs");
    let state = include_str!("../dashboard_state.rs");
    let app = include_str!("../app.rs");
    let body_of = |src: &str, anchor: &str, end: &str| -> String {
        src.split(anchor)
            .nth(1)
            .and_then(|rest| rest.split(end).next())
            .unwrap_or_else(|| panic!("missing {anchor:?}"))
            .to_string()
    };

    assert!(
        state.contains("plan_scope_expanded: std::collections::HashSet<Uuid>")
            && app.contains("plan_scope_expanded: std::collections::HashSet::new()"),
        "the set is window state and starts empty"
    );

    let stamp = body_of(panes, "fn pane_stamp(", "\n    pub(crate) fn ");
    assert!(
        stamp.contains("self.plan_scope_expanded.iter()"),
        "a pane's frame is keyed on the open scope too: {stamp}"
    );

    let toggle = body_of(
        panes,
        "pub(crate) fn toggle_plan_scope(",
        "\n    pub(crate) fn ",
    );
    assert!(
        toggle.contains("plan_strip::toggle_scope(&mut self.plan_scope_expanded, plan)")
            && toggle.contains("self.notify_panes(cx)"),
        "the flip is the window's and the panes hear it: {toggle}"
    );

    // The three draw paths read the plan after the strip's refresh, and hand
    // the card whether that plan's scope is open.
    let walk = body_of(panes, "fn panes_body(", "\n    fn ");
    assert!(
        walk.contains("let scope_open = self")
            && walk.contains("self.plan_scope_expanded.contains(&plan.id)"),
        "the panes' walk: {walk}"
    );
    let chat = body_of(
        render,
        "fn chat_trailing(",
        "/// One card, on the bubbles' own column",
    );
    assert!(
        chat.contains("let scope_open = self")
            && chat.contains("self.plan_scope_expanded.contains(&plan.id)"),
        "the unsplit window: {chat}"
    );
    assert!(
        pane.contains("on_toggle_scope: self.plan_scope_tap(scope_plan)")
            && pane.contains("owner.read(cx).plan_scope_expanded.contains(&plan)"),
        "a pane reads the window's set for the plan its card shows: {pane}"
    );

    let taps = body_of(turns, "fn plan_actions(", "\n    pub(crate) fn ");
    assert!(
        taps.contains("on_toggle_scope: std::rc::Rc::new(scope)")
            && taps.contains("this.toggle_plan_scope(plan, cx)"),
        "the window mints the scope tap beside Approve and Discard: {taps}"
    );
}
