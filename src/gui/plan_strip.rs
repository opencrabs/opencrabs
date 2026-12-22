//! The plan checklist strip, above the input box.
//!
//! The TUI draws a live checklist panel over the editor
//! (`tui::render::plan_widget`) so a running plan is always visible without
//! asking `/plan` again. This is the same information, in the same order:
//! a header with the plan's title, `done/total`, a ten-cell progress bar and
//! the percentage, then the tasks themselves with their status marks.
//!
//! Data comes from the plan file the agent's own plan tool writes, loaded
//! through `opencrabs::utils::plan_files::load_plan_from_path` (the TUI's
//! loader, so the legacy statuses are normalized the same way). Nothing is
//! cached behind a fake model: the mtime and length of the plan file and of
//! the design document beside it are the cache key, and a rewritten plan
//! redraws on the next frame.

use super::icon::{collapse_icon, disclosure_icon};
use crate::palette;
use crate::theme::BASE_REM;
use crate::transcript::{
    ClickHandler, MESSAGE_RADIUS, SMALL_TEXT_SIZE, SelectionContext, message_card_surface,
    selectable_styled_text, small_bold_style, small_style,
};
use opencrabs::ui_core::card::{glass_fill, session_edge};
use opencrabs::ui_core::plan_history::{COMPLETED_PLAN_FOOTER, CompletedPlanView};
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

use gpui::{
    Div, Font, FontWeight, MouseButton, SharedString, Stateful, TextRun, Window, div, prelude::*,
    px, relative, rems, rgb, rgba,
};
use opencrabs::tui::plan::{PlanDocument, PlanStatus, PlanTask, TaskStatus};
use opencrabs::utils::plan_mode::{ApproveBlocker, DesignDoc, approve_blocker};
use opencrabs::utils::plan_prose::{ProseSection, prose_sections_from_md_body};

/// The strip's state: the plan file it is showing, the stamp it last read,
/// and the parsed document.
#[derive(Default)]
pub struct PlanStripState {
    /// Resolved by the caller, because the plan's location depends on what
    /// the session is bound to (project > profile), which is a DB lookup.
    path: Option<PathBuf>,
    /// The file's mtime and length when it was last read. The mtime alone
    /// missed a rewrite that landed in the same timestamp tick as the read
    /// before it (a coarse clock, as tmpfs has on a 6.12 kernel): the strip kept
    /// the stale plan and the chime never rang for the task that settled. The
    /// length catches the common rewrite, a status that changes its name.
    stamp: Option<(SystemTime, u64)>,
    /// The design `.md` beside the plan, the same two numbers (#3514). Whether
    /// Approve answers is decided in that file, and it is written on its own:
    /// a key without it kept offering a card the command refused.
    design_stamp: Option<(SystemTime, u64)>,
    /// A plan that came over the wire from a paired crab (#3321): the key it
    /// was fetched for, and the document the host parsed. There is no file
    /// here to stat, so this is both the source and the cache.
    remote: Option<(String, Option<serde_json::Value>)>,
    /// `None` means no plan for this session (or an unreadable one); the
    /// strip then draws nothing at all rather than an empty frame.
    doc: Option<PlanDocument>,
    /// Why `/execute` would refuse the plan as last read, or `None` when it
    /// would go through (#3514). The command's own test, run on the same two
    /// files, so the card and the command cannot disagree.
    blocker: Option<ApproveBlocker>,
    /// The design prose of the plan, cut into sections (#3542): what the
    /// approval card shows behind its `Plan scope` row. Read with the blocker,
    /// under the same design stamp. `None` when the plan has no prose: a
    /// checklist plan, a design that is still the empty scaffold, or a plan
    /// that came from a paired crab. Then the card draws no row.
    scope: Option<Vec<ProseSection>>,
}

/// The taps a plan waiting on approval offers (#2755), and the disclosure of
/// its scope row (#3542).
///
/// The window mints them: only its own view can build a listener, and only it
/// knows which session the card belongs to. The card stays a pure draw.
pub struct PlanActions {
    /// `✅ Approve`: sends `/execute`, the command the terminal and
    /// Telegram send.
    pub on_approve: ClickHandler,
    /// `🗑️ Discard`: sends `/discard`.
    pub on_discard: ClickHandler,
    /// The `Plan scope` row (#3542): opens and closes the design prose of the
    /// plan the card is asking to have approved.
    pub on_toggle_scope: ClickHandler,
}

/// What the strip last read from disk (#2805, #3514): the plan file's last
/// write and length, and the design document's beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripStamp {
    /// The plan file.
    pub plan: Option<(SystemTime, u64)>,
    /// The design `.md` beside it.
    pub design: Option<(SystemTime, u64)>,
}

/// A file's last write and length, or `None` when there is no file to stat.
fn file_stamp_at(path: Option<&Path>) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path?).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl PlanStripState {
    /// Point the strip at a session's plan file, or at nothing. A different
    /// path drops the cached document: the old plan is another session's.
    pub fn set_path(&mut self, path: Option<PathBuf>) {
        // A local path means the strip is back on this machine's own plan: the
        // host's document is another conversation's, never a fallback.
        self.remote = None;
        if self.path == path {
            return;
        }
        self.path = path;
        self.stamp = None;
        self.design_stamp = None;
        self.doc = None;
        self.blocker = None;
        self.scope = None;
        self.refresh();
    }

    /// Point the strip at a plan that lives on a paired crab (#3321).
    ///
    /// The document arrives already normalized: the host ran its own loader
    /// (`load_plan_from_path`) before answering, so the legacy statuses and the
    /// #20 approval gate were applied on the side that owns the file. Parsing
    /// the JSON here is all that is left, and there is nothing to stat: the
    /// value itself is the cache key, so a rewritten plan on the host replaces
    /// the document when the panel re-reads it.
    pub fn set_remote_document(&mut self, source: Option<(String, Option<serde_json::Value>)>) {
        if self.remote == source {
            return;
        }
        let showing_host = source.is_some();
        self.remote = source;
        if !showing_host {
            return;
        }
        self.path = None;
        self.stamp = None;
        self.design_stamp = None;
        // The host owns a paired crab's design, so nothing here can say
        // whether its Approve would answer. No blocker: the card offers what
        // it offered before the gate existed. No scope either (#3542): the
        // host's design does not travel with the document.
        self.blocker = None;
        self.scope = None;
        self.doc = match self.remote.as_ref().and_then(|(_, plan)| plan.as_ref()) {
            Some(plan) => match serde_json::from_value::<PlanDocument>(plan.clone()) {
                Ok(doc) => Some(doc),
                Err(e) => {
                    tracing::warn!("remote plan document did not parse: {e}");
                    None
                }
            },
            None => None,
        };
    }

    /// Whether the strip is drawing a paired crab's plan. The window uses it to
    /// keep its own DB lookup off a conversation that lives elsewhere.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Re-read the plan when one of its two files moved. Called from the render
    /// path, which is the only place that knows the frame is being built
    /// anyway; the mtime and length of the plan and of the design beside it
    /// are the cache key, so a rewritten plan redraws next frame, and so does
    /// a finished design that never touched the plan file (#3514).
    pub fn refresh(&mut self) {
        // Nothing to stat: the document came over the wire and the panel reads
        // it again when it re-reads the host's conversation (#3321).
        if self.remote.is_some() {
            return;
        }
        let design_path = self
            .path
            .as_deref()
            .map(opencrabs::utils::plan_files::md_path_for);
        let design_stamp = file_stamp_at(design_path.as_deref());
        let stamp = file_stamp_at(self.path.as_deref());
        if self.stamp == stamp && self.design_stamp == design_stamp && self.doc.is_some() {
            return;
        }
        self.stamp = stamp;
        self.design_stamp = design_stamp;
        self.doc = self
            .path
            .as_deref()
            .and_then(opencrabs::utils::plan_files::load_plan_from_path);
        // The same test `/execute` runs, on the design that is on disk right
        // now (#3514). Only an Editing plan carries the question; a design
        // that is not there says so through `present`, and one that cannot
        // be read reads as the empty body the command reads too.
        self.scope = None;
        self.blocker = match (self.doc.as_ref(), design_path.as_deref()) {
            (Some(plan), Some(path)) if matches!(plan.status, PlanStatus::Editing) => {
                let body = std::fs::read_to_string(path).unwrap_or_default();
                // The same file, cut into the sections the card shows behind
                // its scope row (#3542). A design that is still the empty
                // scaffold gives `None`, so that card shows no row.
                self.scope = prose_sections_from_md_body(&body);
                approve_blocker(
                    plan,
                    DesignDoc {
                        path,
                        body: &body,
                        present: design_stamp.is_some(),
                    },
                )
            }
            _ => None,
        };
    }

    /// What the strip last read from disk: the plan file's last write and
    /// length, and the design document's beside it (#3514).
    ///
    /// A split pane is inserted through gpui's cached view path, so a pane that
    /// was not notified replays its last frame and never reaches `refresh` on
    /// its own. The walk refreshes the strip for it and compares this around
    /// the call, which is how a rewritten plan still redraws the pane, and how
    /// a design written beside an untouched plan does too.
    pub fn file_stamp(&self) -> StripStamp {
        StripStamp {
            plan: self.stamp,
            design: self.design_stamp,
        }
    }

    /// Why `/execute` would refuse the plan as last read, or `None` when the
    /// command would go through (#3514). The card asks this before it offers
    /// Approve, so a tap and the typed command give the same answer.
    pub fn blocker(&self) -> Option<&ApproveBlocker> {
        self.blocker.as_ref()
    }

    /// The design prose the card shows behind its `Plan scope` row (#3542), or
    /// `None` when the plan has none and the card draws no row.
    pub fn scope(&self) -> Option<&[ProseSection]> {
        self.scope.as_deref()
    }

    /// The plan this strip last read (#2691). The window's chime pass walks
    /// every strip through here and hands the documents to
    /// `completion_sound::newly_resolved`, which dedupes by task id, so the
    /// strip keeps ownership of its cache and the caller only reads it.
    pub fn document(&self) -> Option<&PlanDocument> {
        self.doc.as_ref()
    }

    /// One compact line for the pane footer (#2593): `3/12` plus the task in
    /// flight. The strip above the composer already carries the detail; this
    /// is the version that survives inside a split, where the strip of a
    /// session is not always the one the user is reading.
    pub fn progress_label(&self) -> Option<String> {
        let plan = self.doc.as_ref()?;
        if plan.tasks.is_empty() {
            return Some(format!("📋 {} · not seeded", plan.title));
        }
        let done = plan
            .tasks
            .iter()
            .filter(|t| matches!(t.status, TaskStatus::Completed | TaskStatus::Skipped))
            .count();
        let running = plan
            .tasks
            .iter()
            .find(|t| t.status == TaskStatus::InProgress)
            .map(|t| format!(" · ▸ {}", t.title))
            .unwrap_or_default();
        Some(format!("📋 {done}/{}{running}", plan.tasks.len()))
    }

    /// The strip, or `None` when there is no plan to show.
    ///
    /// `window` is here to measure (#3124): every card in this file caps itself
    /// at the width of its own longest row, and that number only the live text
    /// system can give.
    pub fn view(&self, window: &Window) -> Option<Div> {
        let plan = self.doc.as_ref()?;
        // An Editing plan is a design draft: nothing is executing yet, so a
        // checklist would be a lie about state. The TUI keeps its card in the
        // same place, and it only becomes a strip once it is Active.
        if !matches!(plan.status, PlanStatus::Active) {
            return None;
        }
        Some(if plan.tasks.is_empty() {
            // Approved design whose checklist is still being seeded, or a
            // seed that failed. Same two states the TUI names.
            let text = format!("📋 {} · checklist not seeded yet", plan.title);
            // As wide as the sentence, no wider (#3124): the row is the whole
            // card, so stretching it to the column paints a slab of empty
            // surface behind eight words.
            let width = card_width([line_width(window, &text, card_text_size(window))]);
            div()
                .flex()
                .flex_row()
                .gap_2()
                .p_3()
                .w_full()
                .max_w(px(width))
                // The message card's curve and fill (#3114): the strips above
                // the composer stand in the conversation's column, so they are
                // one family with the bubbles rather than a second set of
                // panels.
                .rounded(px(MESSAGE_RADIUS))
                .bg(glass_fill(message_card_surface()))
                .border_1()
                .border_color(session_edge(palette::current().panel_hi))
                .child(card_line(text, palette::current().warn))
        } else {
            checklist(plan, window)
        })
    }

    /// The approval card (#2755): the plan that is waiting on the user.
    ///
    /// `Editing` is the one state that carries a decision, and the window drew
    /// nothing at all in it. A GUI user was never told a plan was waiting, let
    /// alone handed the button that approves it, while the same plan in the
    /// terminal or on Telegram grew an Approve button. The taps send the two
    /// commands those surfaces send, so a tap and a typed `/execute` are one
    /// code path.
    ///
    /// `actions` is `None` only when the caller has no session to send through:
    /// the card still names the plan and the commands, it just offers no tap.
    ///
    /// `busy` is whether that conversation already has a turn in flight in
    /// this window. `/execute` is refused while one runs, so the card offers
    /// no tap and says so.
    ///
    /// Approve is offered only where it goes through (#3514). The taps follow
    /// [`approval_taps`], which reads the turn, the session and the blocker
    /// `/execute` would answer with, so a plan the command refuses says why
    /// instead of offering a tap that would be refused.
    ///
    /// The plan's scope rides under the head line (#3542): a `Plan scope` row
    /// with the design's section headings, closed until `scope_expanded` is
    /// set and then open to the prose itself. The window owns that state, per
    /// plan, the way it owns the checklist's own disclosure; a plan with no
    /// prose draws no row.
    pub fn editing_view(
        &self,
        busy: bool,
        actions: Option<&PlanActions>,
        scope_expanded: bool,
        window: &Window,
    ) -> Option<Div> {
        let plan = self.doc.as_ref()?;
        if !matches!(plan.status, PlanStatus::Editing) {
            return None;
        }
        let taps = approval_taps(actions.is_some(), self.blocker(), busy);
        let head = editing_lines(plan)
            .into_iter()
            .next()
            .map(|(_, line)| line)
            .unwrap_or_default();
        let tail = approval_tail(taps, self.blocker());
        // The design's sections on one line, while the scope row is closed
        // (#3542). `None` when the plan has no prose, and then no row.
        let scope = scope_peek(self.scope());
        // The card is as wide as the widest thing it draws (#3124): the head
        // row, every visible task, the line under them, and the chips it
        // offers. Anything narrower would cut the row it was measured from;
        // anything wider is surface the card never fills.
        let mut widths = vec![if plan.tasks.is_empty() {
            line_width(window, &head, card_text_size(window))
        } else {
            header_width(window, plan, &head)
        }];
        for task in windowed_tasks(plan) {
            widths.push(task_row_width(window, task));
        }
        for (_, line) in &tail {
            widths.push(line_width(window, line, card_text_size(window)));
        }
        // The scope row is budgeted as its one closed line (#3542). The prose
        // under it wraps at whatever the card came out as, so it never sets
        // the width.
        if let Some(peek) = &scope {
            widths.push(scope_row_width(window, peek));
        }
        match taps {
            ApprovalTaps::Both => widths.push(
                action_chip_width(window, APPROVE_LABEL)
                    + ROW_GAP
                    + action_chip_width(window, DISCARD_LABEL),
            ),
            ApprovalTaps::Blocked => widths.push(action_chip_width(window, DISCARD_LABEL)),
            ApprovalTaps::None | ApprovalTaps::Drafting => {}
        }
        let mut col = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .min_w_0()
            .w_full()
            .max_w(px(card_width(widths)))
            // The same curve and fill as the messages around it (#3114).
            .rounded(px(MESSAGE_RADIUS))
            .bg(glass_fill(message_card_surface()))
            .border_1()
            .border_color(session_edge(palette::current().panel_hi));
        // A plan that already carries its checklist shows what is being
        // approved: the same `done/total`, the same bar and the same six-row
        // window the live card draws once it is running. A bare count hid the
        // progress and every task behind it (#2970).
        if plan.tasks.is_empty() {
            col = col.child(card_line(head, palette::current().text_muted));
        } else {
            col = col.child(progress_header_row(plan, head));
        }
        // The scope sits under the head and over the checklist, where
        // Telegram's card puts its expandables (#3542). Open, the prose is a
        // scroll block under the row, so the row that was clicked stays put.
        if let Some(peek) = scope {
            col = col.child(scope_row(
                plan,
                peek,
                scope_expanded,
                actions.map(|actions| actions.on_toggle_scope.clone()),
            ));
            if scope_expanded {
                col = col.child(scope_body_view(
                    plan,
                    self.scope().unwrap_or_default(),
                    window,
                ));
            }
        }
        if !plan.tasks.is_empty() {
            col = task_rows(col, plan);
        }
        for (kind, line) in tail {
            let color = match kind {
                LineKind::Title => palette::current().text_muted,
                _ => palette::current().text_faint,
            };
            col = col.child(card_line(line, color));
        }
        // Each tap is drawn where its command answers (#3514): Approve only
        // when it goes through, Discard wherever there is a decision to make.
        // A turn in flight leaves the card with nothing to press.
        if let Some(actions) = actions
            && matches!(taps, ApprovalTaps::Both | ApprovalTaps::Blocked)
        {
            let mut row = div().flex().flex_row().gap_2();
            if taps == ApprovalTaps::Both {
                row = row.child(action_chip(
                    format!("plan-approve-{}", plan.id),
                    APPROVE_LABEL,
                    actions.on_approve.clone(),
                ));
            }
            col = col.child(row.child(action_chip(
                format!("plan-discard-{}", plan.id),
                DISCARD_LABEL,
                actions.on_discard.clone(),
            )));
        }
        Some(col)
    }

    /// The plan as a split pane draws it: the task in flight and the next one
    /// or two while there is room, the count and the bar when there is less,
    /// and a leading chevron with the count in a wall of panes (#2622, #2624).
    ///
    /// The terminal compacts too (`tui::render::panes::pane_strip_lines`), but
    /// it knows one split width. A window has to survive anything from two
    /// panes to eight and more, so the shape is a parameter: the caller turns
    /// the pane count, the pane's width and its height share into a
    /// [`PaneDensity`].
    pub fn pane_view(&self, density: PaneDensity, expanded: bool, window: &Window) -> Option<Div> {
        let plan = self.doc.as_ref()?;
        // Same rule as the full card: an Editing plan is a design draft, not a
        // checklist, so a pane shows nothing rather than a lie about state.
        if !matches!(plan.status, PlanStatus::Active) {
            return None;
        }
        let lines = pane_lines(plan, density, expanded);
        let percent = progress(plan).2;
        // `flex_none` on the card itself: inside a pane the transcript above
        // it takes `flex_1`, and a shrinkable card was squeezed to zero height
        // in a short pane while its composer survived (#2624).
        //
        // `w_full` is what makes the rows legible at all (#2624): a column
        // sized from its own content contains truncating text, so the text was
        // measured against the width it was about to define. gpui resolved
        // that circle by giving every line one character of room, which is why
        // a split pane showed a wide card of nothing but ellipses.
        //
        // No `max_w` cap: the card fills the pane and the text truncates at
        // its edge, so a long title never overflows the card and a short one
        // never leaves dead space beside it.
        //
        // The padding is the family's (#3117). It was a bare 8 by 4, so the
        // card's own lines started on its edge and the card read as a strip of
        // text pressed against two borders rather than as the plan card the
        // unsplit chat draws. Every other plan card pads 12, and a pane's card
        // is the same object on a narrower column.
        let mut col: Div = div()
            .flex()
            .flex_col()
            .flex_none()
            // Fill the pane, truncate at its edge: the card is as wide as
            // the pane gives it, and the text inside cuts with an ellipsis
            // when it runs out of room. No artificial max_w cap narrower
            // than the pane: the card should grow with its content up to
            // the pane's full width, then truncate, not overflow or leave
            // dead space beside short rows.
            .w_full()
            .gap_1()
            .p_3()
            .min_w_0()
            // The message card's curve and fill (#3117), the same pair the
            // unseeded row, the approval card, the live checklist and the
            // finished card wear since #3114. This was the last plan card on
            // the larger card curve over the raised panel, so in a split the
            // plan read as a panel from another window wedged in above the
            // composer.
            .rounded(px(MESSAGE_RADIUS))
            .bg(glass_fill(message_card_surface()))
            // Same edge as the unsplit card (#3110): a pane paints the same
            // session surface, so its card cannot be the one without a border.
            .border_1()
            .border_color(session_edge(palette::current().panel_hi))
            .cursor_pointer()
            // The hover is the one thing that keeps the raised tone (#3117):
            // the card is a tap target in a pane (it folds the checklist open),
            // so it still has to answer the pointer, and the message fill has
            // nothing lighter to step to.
            .hover(|d| d.bg(rgb(palette::current().panel_hi)));
        // The expanded checklist scrolls (#3124). It used to be clipped to the
        // six rows `visible_window` returns, so a ten-task plan in a pane was
        // a card that stopped mid-list with no way to see the rest, while the
        // terminal showed all of them. The head and the bar stay put and only
        // the task rows move, so the count is always on screen.
        let mut scroll: Vec<Div> = Vec::new();
        for (index, (kind, line)) in lines.into_iter().enumerate() {
            let color = match kind {
                LineKind::Title | LineKind::Bar | LineKind::Done => palette::current().teal,
                LineKind::Running => palette::current().text,
                LineKind::Next => palette::current().text_faint,
            };
            // The title row draws the track and the percentage beside the
            // name (#3204): the same drawn bar the composer header paints,
            // never the glyph string. A separate bar row used to spend a
            // second line on the same information. The collapsed densities
            // keep the count on the bar row, because a wall has room for
            // the count alone and the click expands it.
            let draws_track = if expanded {
                matches!(kind, LineKind::Title)
            } else {
                matches!(kind, LineKind::Bar) && density != PaneDensity::Bar
            };
            // A flex row with a growing, shrinkable text child, not a
            // width-full block div holding truncating text (#2624). gpui
            // measures a nowrap child once, at the flex basis it is handed, and
            // caches that on wrap_width: inside a plain block div the basis is
            // zero, so the line is laid out one character wide and stays an
            // ellipsis no matter how wide the card gets. The full card above
            // already renders through this shape (#2642); the pane card did not,
            // which is why every pane line was a dot in a wide empty card.
            let row = div()
                .flex()
                .flex_row()
                // The track is 6 points tall and the type is taller, so without
                // this the bar sits at the top of the row while the percentage
                // box stretches around it, and a narrow pane reads as a bar on
                // one line and a count below it (#3197). The full card's header
                // row has centred its parts since #2496.
                .items_center()
                .w_full()
                .min_w_0()
                .when(index == 0, |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .w(rems(1.0))
                            .child(disclosure_icon(color, 1.0)),
                    )
                })
                // A task row carries the same status mark and colour the
                // full card paints (#3204): accent play on the task in flight,
                // teal checked box on a finished one, faint empty box on a
                // pending one. The pane card dropped every glyph when it
                // moved to drawn bars, and then painted them all in the
                // pane's base text colour, so a split showed a bare list
                // while the unsplit card showed a coloured checklist.
                .when(
                    matches!(kind, LineKind::Running | LineKind::Next | LineKind::Done),
                    |d| {
                        let (mark, mark_color) = match kind {
                            LineKind::Running => ("▶", palette::current().accent),
                            LineKind::Done => ("☑", palette::current().teal),
                            _ => ("☐", palette::current().text_faint),
                        };
                        d.child(
                            div()
                                .flex_none()
                                .w(rems(1.0))
                                .text_xs()
                                .text_color(rgb(mark_color))
                                .child(mark),
                        )
                    },
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(if matches!(kind, LineKind::Running) {
                            // Cyan, same as the full card's running task
                            // (#3193): the row in flight is the one thing
                            // the eye hunts for, and it has to match the
                            // teal play mark beside it.
                            palette::current().teal
                        } else {
                            color
                        }))
                        .child(SharedString::from(line)),
                );
            let row = if draws_track {
                row.child(progress_bar_view(percent, color)).child(
                    div()
                        .flex_none()
                        // The track and the count were glued together with
                        // no space between them (#3204): the row carried no
                        // gap, so the bar's right edge touched the first
                        // digit. A margin on the count puts the space back
                        // without depending on the parent's gap semantics.
                        .ml_2()
                        .text_xs()
                        .text_color(rgb(color))
                        .child(SharedString::from(format!("{percent}%"))),
                )
            } else {
                row
            };
            // The title row (index 0) stays pinned; the task rows scroll
            // (#3124). The bar row used to be index 1 and stay pinned too,
            // but it folded into the title row (#3204), so the tasks now
            // start at index 1.
            if expanded && index >= 1 {
                scroll.push(row);
            } else {
                col = col.child(row);
            }
        }
        if scroll.is_empty() {
            return Some(col);
        }
        // The scroll block yields to a short pane (#3458). The leaf's real
        // height only exists at prepaint, after this is built, so the cap
        // estimates the pane's share of the viewport through the density
        // that chose this shape, then keeps the block between two rows and
        // the #3124 budget. A tall pane keeps the full seven-row window; a
        // short one scrolls sooner instead of parking the block over the
        // composer.
        let rows = match density {
            PaneDensity::Tasks => 1.0,
            PaneDensity::Summary | PaneDensity::Bar => 2.0,
        };
        let scroll_cap = ((f32::from(window.viewport_size().height) - PANE_HEIGHT_RESERVE) / rows
            - PANE_CARD_RESERVE)
            .clamp(PANE_MIN_SCROLL, PANE_SCROLL_HEIGHT);
        Some(
            col.child(
                div()
                    .id(SharedString::from(format!("plan-pane-scroll-{}", plan.id)))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .max_h(px(scroll_cap))
                    .overflow_y_scroll()
                    .children(scroll),
            ),
        )
    }
}

/// What the approval card calls the plan: the same two decisions Telegram
/// offers, in fewer words (#3124). The card already names the plan one line
/// up, so repeating "plan" inside the button only made the label longer than
/// the decision it carries.
const APPROVE_LABEL: &str = "✅ Approve";
const DISCARD_LABEL: &str = "🗑️ Discard";
/// What the card tells the user to do, under the plan it names.
pub const APPROVE_HINT: &str = "Approve with /execute, or discard with /discard.";

/// The lines the approval card prints, split out of the view so the copy is
/// testable without a frame (#2755). The last one is the hint, which the card
/// swaps for the reason wherever Approve would be refused ([`approval_tail`]).
///
/// A plan that already carries its checklist says how much of it is done, not
/// just how many rows it has. "6 tasks" told the reader the size of the plan
/// and nothing else, while the live card two states later prints `done/total`,
/// Telegram prints every row, and Discord prints `done/total` beside them
/// (#2970). A design plan with no checklist keeps the bare header, because
/// there is nothing to count.
pub fn editing_lines(plan: &PlanDocument) -> Vec<(LineKind, String)> {
    let header = if plan.tasks.is_empty() {
        format!("✍️ Editing plan · {}", plan.title)
    } else {
        let (done, total) = progress_counts(plan);
        format!("✍️ Editing plan · {} · {done}/{total}", plan.title)
    };
    vec![
        (LineKind::Title, header),
        (LineKind::Next, APPROVE_HINT.to_string()),
    ]
}

/// Which taps the approval card offers (#3514).
///
/// The card drew Approve and Discard on `status == Editing` alone. Editing is
/// also the state a plan sits in while its design is still the scaffold
/// `plan init` wrote, so the window offered an Approve that `/execute` then
/// refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalTaps {
    /// No session to send a command through: the card names the plan and
    /// the commands, and offers no tap.
    None,
    /// A turn is running in that conversation: `/execute` is refused until
    /// it finishes, so the card offers nothing and says so.
    Drafting,
    /// `/execute` would refuse: the card says why, and offers Discard only.
    Blocked,
    /// `/execute` goes through: both taps.
    Both,
}

/// The taps the approval card offers for a plan as it stands (#3514).
///
/// Pure, so the rule is testable without a frame. No session means there is
/// nothing to send through. A turn in flight comes next, because that is the
/// first thing `/execute` answers: refused until the turn finishes. A blocker
/// is the next reason it would refuse, so Approve is withheld and Discard
/// stays: that command always answers. Anything else is a plan an Approve
/// approves.
pub fn approval_taps(session: bool, blocked: Option<&ApproveBlocker>, busy: bool) -> ApprovalTaps {
    if !session {
        ApprovalTaps::None
    } else if busy {
        ApprovalTaps::Drafting
    } else if blocked.is_some() {
        ApprovalTaps::Blocked
    } else {
        ApprovalTaps::Both
    }
}

/// What the card says in place of the hint while Approve would be refused.
pub const NOT_READY: &str = "Not ready to approve";

/// What the card says in place of the hint while a turn runs in that
/// conversation: `/execute` is refused until the turn finishes.
pub const DRAFTING_LINE: &str = "A turn is running. Approve is offered once it finishes.";

/// The line the approval card prints under the plan it names (#3514).
///
/// The hint names `/execute`, so it is only true while an Approve goes
/// through. Where one would be refused the card carries the reason instead:
/// the turn in flight, or the blocker's brief, which is the first gap in the
/// design and a count, the answer the command gives cut to one line.
pub fn approval_tail(
    taps: ApprovalTaps,
    blocker: Option<&ApproveBlocker>,
) -> Vec<(LineKind, String)> {
    let line = match taps {
        ApprovalTaps::Drafting => DRAFTING_LINE.to_string(),
        ApprovalTaps::Blocked => match blocker {
            Some(blocker) => format!("{NOT_READY}: {}", blocker.brief),
            None => format!("{NOT_READY}."),
        },
        ApprovalTaps::Both | ApprovalTaps::None => APPROVE_HINT.to_string(),
    };
    vec![(LineKind::Next, line)]
}

/// One tap on the approval card. The id comes from the plan, so two strips
/// showing the same plan never mint the same element twice.
///
/// The chrome is the offer rows' chrome (#3124): the same curve one step
/// inside the message card, a 1px edge, the body size, and a wash instead of
/// the raised panel. Drawn as bare text on `panel_hi` at `text_xs` the two
/// decisions read as lines flying loose inside the card, not as the buttons
/// they are, and the card was the only place in the window that asked for a
/// click without showing an edge to click.
fn action_chip(id: String, label: &str, handler: ClickHandler) -> Stateful<Div> {
    let p = palette::current();
    // Both chips wear the plain offer row: the quiet wash, the quiet edge and
    // the same lift on hover. The accent belongs to an offer row the keyboard
    // is already on, and a plan card has no such row, so painting Approve
    // accent made it look chosen before anything had been chosen and left
    // Discard reading as a different kind of control (#3124).
    div()
        .id(SharedString::from(id))
        .flex_none()
        .px_3()
        .py_1p5()
        .rounded(px(MESSAGE_RADIUS - 4.0))
        .border_1()
        .border_color(rgba(0xffffff1a))
        .bg(rgba(0xffffff0d))
        .hover(|d| d.bg(rgba(0xffffff14)).border_color(rgba(0xffffff33)))
        .cursor_pointer()
        // The card's own size, not the answer's body size (#3140). These two
        // chips sit in the plan card, so they follow the title and the task
        // rows it holds; at the words of a message they came out larger than
        // the plan they were approving, which is the one thing on the card a
        // reader should not notice first. The offer rows keep the body size
        // for the opposite reason (#3124): they stand on their own, with no
        // card around them to set the measure.
        .text_size(rems(SMALL_TEXT_SIZE / BASE_REM))
        .text_color(rgb(p.text_normal))
        .child(SharedString::from(label.to_string()))
        // A tap on a chip is not a tap on the card it sits in: the pane's card
        // toggles its checklist on a press, and approving a plan must not also
        // rewrite that pane's layout (#2755).
        .on_mouse_down(MouseButton::Left, |_ev, _window, cx| {
            cx.stop_propagation();
        })
        .on_click(move |event, window, cx| handler(event, window, cx))
}

/// What the approval card calls the design prose it shows (#3542).
pub const SCOPE_LABEL: &str = "Plan scope";

/// One line of an open scope (#3542): a section's heading, or a line of the
/// prose under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeLine {
    /// A `##` heading of the design.
    Heading,
    /// One line of the section's markdown, as plain text.
    Body,
}

/// The scope row's text while it is closed (#3542): the label, then every
/// section heading of the design in order, so a reader sees what the plan
/// covers before opening it. `None` when the plan has no prose, and then the
/// card draws no row at all.
pub fn scope_peek(sections: Option<&[ProseSection]>) -> Option<String> {
    let mut peek = String::from(SCOPE_LABEL);
    for heading in sections?
        .iter()
        .filter_map(|section| section.heading.as_deref())
    {
        peek.push_str(" · ");
        peek.push_str(heading);
    }
    Some(peek)
}

/// The lines an open scope draws under its row (#3542): each section's
/// heading, then its prose as plain lines. The preamble before the first
/// `##`, which Telegram's card leaves outside its expandables, is kept and
/// drawn without a heading: the desktop row folds everything, and that text
/// is part of what is being approved.
pub fn scope_body(sections: &[ProseSection]) -> Vec<(ScopeLine, String)> {
    sections
        .iter()
        .flat_map(|section| {
            let heading = section
                .heading
                .as_deref()
                .map(|heading| (ScopeLine::Heading, heading.to_string()));
            let body = section
                .body
                .lines()
                .map(scope_text)
                .filter(|line| !line.is_empty())
                .map(|line| (ScopeLine::Body, line));
            heading.into_iter().chain(body)
        })
        .collect()
}

/// One line of the design's markdown as the scope prints it (#3542). The card
/// draws no markdown, so this stays light: bold marks dropped, a list item as
/// a bullet (a hollow one when it sits under another item), a heading without
/// its `#`s. Numbered steps and everything else come through as written.
pub fn scope_text(line: &str) -> String {
    let trimmed = line.trim();
    // A bullet with nothing after it is a placeholder, not a line.
    if trimmed == "-" || trimmed == "*" {
        return String::new();
    }
    let text = match trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        Some(item) => {
            let mark = if line.starts_with([' ', '\t']) {
                "◦"
            } else {
                "•"
            };
            format!("{mark} {item}")
        }
        None => trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
            .unwrap_or(trimmed)
            .to_string(),
    };
    text.replace("**", "").trim().to_string()
}

/// Open or close the scope of one plan (#3542). Pure, so the rule is testable
/// without a window: a plan outside the set is closed and one inside it is
/// open, and a plan the window has never seen starts closed.
pub fn toggle_scope(open: &mut HashSet<uuid::Uuid>, plan: uuid::Uuid) {
    if !open.remove(&plan) {
        open.insert(plan);
    }
}

/// The scope row of the approval card (#3542): the disclosure, then the label
/// and the headings on one line, cut at the card's edge. Closed and open draw
/// the same row; only the chevron turns and the prose appears under it, so
/// the row the reader clicked does not move away from under the pointer.
///
/// Without a tap the row is still drawn, for the caller that has no session
/// to send through: the plan still says what it covers.
fn scope_row(
    plan: &PlanDocument,
    peek: String,
    expanded: bool,
    toggle: Option<ClickHandler>,
) -> Stateful<Div> {
    let p = palette::current();
    let mut row = div()
        .id(SharedString::from(format!("plan-scope-{}", plan.id)))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w_0()
        .w_full()
        // Set on the row and inherited by its text, so the hover below is the
        // colour the words actually change to.
        .text_color(rgb(p.text_muted))
        .child(div().flex_shrink_0().w(rems(1.0)).child(if expanded {
            div().child(collapse_icon(p.text_muted, 1.0))
        } else {
            div().child(disclosure_icon(p.text_muted, 1.0))
        }))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .text_xs()
                .child(SharedString::from(peek)),
        );
    let Some(toggle) = toggle else {
        return row;
    };
    row.cursor_pointer()
        // The one thing a reader gets before pressing it, like the pane card.
        .hover(|style| style.text_color(rgb(p.text_normal)))
        // A press on the row is the row's, not the pane's: the card under it
        // toggles its checklist on a press (#2755).
        .on_mouse_down(MouseButton::Left, |_ev, _window, cx| {
            cx.stop_propagation();
        })
        .on_click(move |event, window, cx| toggle(event, window, cx))
}

/// What an open scope draws under its row (#3542): the headings and the prose,
/// wrapped at the card's edge, in a block that scrolls once it is as tall as
/// a pane's expanded checklist gets. Indented past the row's chevron, so the
/// prose reads as what the row opened and not as a second card.
fn scope_body_view(
    plan: &PlanDocument,
    sections: &[ProseSection],
    window: &Window,
) -> Stateful<Div> {
    let p = palette::current();
    let indent = f32::from(window.rem_size()) + ROW_GAP;
    let mut body = div()
        .id(SharedString::from(format!("plan-scope-body-{}", plan.id)))
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .w_full()
        .max_h(px(scope_height_cap(window)))
        .overflow_y_scroll()
        .pl(px(indent));
    for (kind, text) in scope_body(sections) {
        // A flex row with a growing, shrinkable text child (#2624): the line
        // is measured at the width the card gives it, and wraps there.
        body = body.child(
            div().flex().flex_row().w_full().min_w_0().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_xs()
                    .text_color(rgb(match kind {
                        ScopeLine::Heading => p.text_normal,
                        ScopeLine::Body => p.text_muted,
                    }))
                    .when(matches!(kind, ScopeLine::Heading), |line| {
                        line.font_weight(FontWeight::BOLD)
                    })
                    .child(SharedString::from(text)),
            ),
        );
    }
    body
}

/// How tall an open scope gets before it scrolls (#3542): the budget a full
/// pane's expanded checklist is given (#3458), the chrome it never owns taken
/// off the viewport first. A short window scrolls sooner, so a long design
/// cannot push its own Approve off the card.
fn scope_height_cap(window: &Window) -> f32 {
    (f32::from(window.viewport_size().height) - PANE_HEIGHT_RESERVE - PANE_CARD_RESERVE)
        .clamp(PANE_MIN_SCROLL, PANE_SCROLL_HEIGHT)
}

/// How much of a plan one pane shows (#2624). A split pane is a fraction of
/// the window and a wall of eight is a fraction of a fraction, so the card
/// gives up its detail in the order the eye wants it last: the upcoming
/// tasks first, then the title, then everything but the disclosure and count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaneDensity {
    /// Up to three panes at a readable width: the running task and the next
    /// one or two.
    Tasks,
    /// Four to seven panes: the bar and the task in flight.
    Summary,
    /// Eight or more panes, or a pane too narrow to read: the disclosure and
    /// count alone. At eight splits a pane has room for its conversation, and
    /// the plan expands on a click.
    Bar,
}

/// How tall one pane may assume, from the window alone: the wall's leaf
/// rects are measured at prepaint, after the chrome is already built, so a
/// build-time estimate shares the viewport out by row and drops the chrome
/// the pane never owns (#3458). Four or more panes are a grid that shares
/// the height between rows; a pair or three are columns that do not.
pub fn pane_height_budget(panes: usize, window: &Window) -> f32 {
    let rows = if panes >= 4 { 2.0 } else { 1.0 };
    (f32::from(window.viewport_size().height) - PANE_HEIGHT_RESERVE).max(0.0) / rows
}

/// Which shape a pane's plan takes: the pane count first, then the pane's
/// own width, because one narrow column of a three-pane window clips as
/// badly as a leaf of an eight-pane grid, then the pane's height, because
/// the card parks above the composer and a short pane cannot spend its
/// rows on a checklist no matter how wide it is (#3458).
pub fn pane_density(panes: usize, width_px: f32, pane_h: f32) -> PaneDensity {
    if panes >= 8 || width_px < 220.0 || pane_h < PANE_SHORT_HEIGHT {
        PaneDensity::Bar
    } else if panes >= 4 || width_px < 340.0 || pane_h < PANE_TIGHT_HEIGHT {
        PaneDensity::Summary
    } else {
        PaneDensity::Tasks
    }
}

/// What one line of a pane's plan is, so the view can colour it without
/// re-reading the plan.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineKind {
    Title,
    Bar,
    Running,
    Next,
    Done,
}

/// The lines a pane draws, split out of the view so the shape is testable
/// without a frame (#2624). Collapsed, a dense pane shows the disclosure and
/// count; expanded, it shows the checklist the terminal shows, windowed so a
/// twenty-task plan cannot push the composer off the pane.
pub fn pane_lines(
    plan: &PlanDocument,
    density: PaneDensity,
    expanded: bool,
) -> Vec<(LineKind, String)> {
    let (done, total, _) = progress(plan);
    if total == 0 {
        // Approved design whose checklist is still being seeded, or a seed
        // that failed. Same two states the terminal names.
        return vec![
            (LineKind::Title, plan.title.clone()),
            (LineKind::Next, CHECKLIST_NOT_SEEDED.to_string()),
        ];
    }
    if expanded {
        // The title row carries the track and the percentage beside the
        // name (#3204): a separate bar row spent a second line on the same
        // information, so the pane card was one line taller than the plan
        // it described. The view draws the track on the title row itself.
        let mut out = vec![(LineKind::Title, format!("{} · {done}/{total}", plan.title))];
        // Every task, not the six-row window (#3124). The card that draws this
        // list scrolls, so the window only ever hid work: a twenty-task plan in
        // a pane stopped at six rows with no way to reach the rest, while the
        // terminal showed all of them. The head and the bar stay put and the
        // rows move under them.
        for task in &plan.tasks {
            let kind = match task.status {
                TaskStatus::Completed | TaskStatus::Skipped => LineKind::Done,
                TaskStatus::InProgress => LineKind::Running,
                TaskStatus::Failed | TaskStatus::Blocked(_) => LineKind::Running,
                TaskStatus::Pending => LineKind::Next,
            };
            out.push((kind, format!("{}. {}", task.order, task.title)));
        }
        return out;
    }
    let running = plan
        .tasks
        .iter()
        .find(|t| matches!(t.status, TaskStatus::InProgress));
    let running_line = match running {
        Some(task) => format!("▸ {}", task.title),
        None if done == total => "✓ complete".to_string(),
        None => "▸ waiting".to_string(),
    };
    let progress_line = format!("{done}/{total}");
    match density {
        // A wall of panes gets the chevron and count. The click expands it,
        // and anything more leaves no room for conversations.
        PaneDensity::Bar => vec![(LineKind::Bar, format!("{done}/{total}"))],
        PaneDensity::Summary => vec![
            (LineKind::Bar, progress_line.clone()),
            (LineKind::Running, running_line),
        ],
        PaneDensity::Tasks => {
            // The owner's shape for a split: the task in flight and the next
            // one or two, and nothing else. The plan title stays in the
            // unsplit card, where there is room for it, and the pane's own
            // header already says which session this is.
            let mut out = vec![
                (LineKind::Bar, progress_line),
                (LineKind::Running, running_line),
            ];
            // "The next one or two" means after the task in flight, never a
            // pending row the running task already walked past.
            let after = plan
                .tasks
                .iter()
                .position(|t| matches!(t.status, TaskStatus::InProgress))
                .map(|i| i + 1)
                .unwrap_or(0);
            for task in plan
                .tasks
                .iter()
                .skip(after)
                .filter(|t| matches!(t.status, TaskStatus::Pending))
                .take(2)
            {
                out.push((LineKind::Next, format!("· {}", task.title)));
            }
            out
        }
    }
}

/// The line a pane prints while an approved plan has no checklist yet.
const CHECKLIST_NOT_SEEDED: &str = "checklist not seeded";

/// `done`, `total` and the percentage. One place, so the full card and the
/// compact strip can never disagree about the same plan.
fn progress(plan: &PlanDocument) -> (usize, usize, usize) {
    let (done, total) = progress_counts(plan);
    let (percent, _) = progress_bar(done, total);
    (done, total, percent)
}

/// The counting rule: Completed and Skipped both count as done. Shared with
/// the rail card, so a row's bar and the composer strip agree about the same
/// plan without a second copy of the filter.
pub(crate) fn progress_counts(plan: &PlanDocument) -> (usize, usize) {
    // One implementation, in `ui_core`: the TUI session row draws the same
    // bar for the same plan (#2701), and two copies would drift.
    opencrabs::ui_core::plan_index::progress_counts(plan)
}

/// The percentage and the ten-cell bar for a done/total pair. The rail card
/// draws through this helper too, so the bar shape lives in exactly one place.
pub(crate) fn progress_bar(done: usize, total: usize) -> (usize, String) {
    opencrabs::ui_core::plan_index::progress_bar(done, total)
}

/// The plan bar as a drawn track, not a glyph string (#3131).
///
/// The ten `█`/`░` cells were typed text with no font family, so every
/// platform resolved the block elements through its own fallback chain: on
/// Linux with Inter neither codepoint exists, so the cell width was whatever
/// fontconfig answered, `░` dithered differently per face, and there was no
/// track at all. A recessed slot with a fill child at the done percentage is
/// font independent, resolution independent, and gives the bar a real track
/// for free. The cell count disappears with the glyphs; `percent` is exact.
pub(crate) fn progress_bar_view(percent: usize, colour: u32) -> Div {
    div()
        .flex_none()
        .w(px(PROGRESS_TRACK_WIDTH))
        .h(px(6.0))
        .rounded_full()
        .bg(rgb(palette::current().panel))
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative((percent.min(100) as f32) / 100.0))
                .bg(rgb(colour)),
        )
}

/// The header row of a plan card: the line the caller wrote, then the bar and
/// the percentage at the trailing edge (#2496). The title takes the slack and
/// cuts, so a long plan name never pushes the metrics out of the card, and it
/// carries bold weight (#3193): the card leads with its title, and plain small
/// muted text read as a caption rather than as the header.
fn progress_header_row(plan: &PlanDocument, text: String) -> Div {
    let (_, _, percent) = progress(plan);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w_0()
        .w_full()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(palette::current().text_muted))
                .child(SharedString::from(text)),
        )
        .child(progress_bar_view(percent, palette::current().teal))
        .child(
            div()
                .flex_none()
                // Same spacing fix as the pane row (#3204): the bar and the
                // percentage were touching with no space between them.
                .ml_1()
                .text_xs()
                .text_color(rgb(palette::current().text_faint))
                .child(SharedString::from(format!("{percent}%"))),
        )
}

/// One task row: the status mark and the numbered title. Shared by the live
/// checklist and the approval card, so the six tasks a plan is approved on are
/// spelled exactly the way that plan then reports its progress.
fn task_row(task: &PlanTask) -> Div {
    let (mark, color) = task_mark(task);
    div()
        .flex()
        .flex_row()
        .gap_2()
        .child(div().text_xs().text_color(rgb(color)).child(mark))
        .child(
            // One row whatever the title does (#3124): the card is measured
            // from this string, so it only cuts when the pane itself is
            // narrower than the words, and then it says so with an ellipsis
            // rather than spilling past the card's edge.
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .text_xs()
                .text_color(rgb(if matches!(task.status, TaskStatus::InProgress) {
                    // Cyan (#3193): the row in flight is the one thing the eye
                    // hunts for, and plain body text drowned it into the list.
                    palette::current().teal
                } else {
                    palette::current().text_muted
                }))
                .child(SharedString::from(task_line(task))),
        )
}

/// The mark a task's status draws and the colour it draws in.
fn task_mark(task: &PlanTask) -> (&'static str, u32) {
    match &task.status {
        TaskStatus::Completed | TaskStatus::Skipped => ("☑", palette::current().teal),
        TaskStatus::InProgress => ("▶", palette::current().accent),
        TaskStatus::Failed => ("✗", palette::current().warn),
        TaskStatus::Blocked(_) => ("⊘", palette::current().warn),
        TaskStatus::Pending => ("☐", palette::current().text_faint),
    }
}

/// What a task row prints beside its mark. Untruncated on purpose (#3124): the
/// card is measured from this string, so a character cap here would cut a title
/// and then measure the cut, which is the bug the cap was meant to prevent.
fn task_line(task: &PlanTask) -> String {
    format!("{}. {}", task.order, task.title)
}

/// One plain line of a card: the text owns the row and cuts when it is long.
fn card_line(text: String, color: u32) -> Div {
    div().flex().flex_row().w_full().min_w_0().child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .truncate()
            .text_xs()
            .text_color(rgb(color))
            .child(SharedString::from(text)),
    )
}

/// The task window a card draws: six rows centred on the running task, the
/// same window the terminal and the compact pane use. `visible_window` returns
/// the slice; this walks it into the column.
fn task_rows(col: Div, plan: &PlanDocument) -> Div {
    let mut col = col;
    for task in windowed_tasks(plan) {
        col = col.child(task_row(task));
    }
    col
}

/// The tasks the six-row window shows, in order. One place, so the rows a card
/// draws and the rows it measures can never be different sets (#3124).
fn windowed_tasks(plan: &PlanDocument) -> impl Iterator<Item = &PlanTask> + '_ {
    let current = plan
        .tasks
        .iter()
        .position(|t| matches!(t.status, TaskStatus::InProgress));
    let (start, len) = visible_window(plan.tasks.len(), current);
    plan.tasks.iter().skip(start).take(len)
}

/// The checklist body: header line, progress bar, then the visible tasks
/// windowed around the running one so a long plan cannot push the editor off
/// the screen. Six task rows is what fits above the editor at the default
/// window height without squeezing the chat pane.
fn checklist(plan: &PlanDocument, window: &Window) -> Div {
    let (done, total) = progress_counts(plan);
    let header = format!("📋 {} · {done}/{total}", plan.title);
    // As wide as the widest row it draws (#3124): the header with its bar and
    // percentage, or whichever visible task runs longest. The card is a column
    // of short lines, so without the cap a plan called "Fix the offer card"
    // painted 900 points of surface for 300 points of words.
    let mut widths = vec![header_width(window, plan, &header)];
    for task in windowed_tasks(plan) {
        widths.push(task_row_width(window, task));
    }
    let col = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .min_w_0()
        .w_full()
        .max_w(px(card_width(widths)))
        // The message card's curve and fill (#3114), so the card does not change
        // family when the plan stops waiting and starts running.
        .rounded(px(MESSAGE_RADIUS))
        .bg(glass_fill(message_card_surface()))
        .border_1()
        .border_color(session_edge(palette::current().panel_hi))
        .child(progress_header_row(plan, header));
    task_rows(col, plan)
}

/// A historical checklist in the transcript. Unlike the live strip above the
/// editor, this card has no six-row window and no interactive controls. Its
/// DOM id comes from the durable message, not from its position in the turn.
pub fn completed_plan_card(
    message_id: uuid::Uuid,
    plan: &CompletedPlanView,
    selection: Option<&SelectionContext>,
) -> Stateful<Div> {
    let mut card = div()
        .id(SharedString::from(format!("completed-plan-{message_id}")))
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        // A row of the transcript takes the message card's curve and fill
        // (#3114): it is drawn between two bubbles, so anything else reads as a
        // card from another window wedged into the history.
        .rounded(px(MESSAGE_RADIUS))
        .bg(glass_fill(message_card_surface()))
        .child(selectable_styled_text(
            format!("\u{2611} {}", plan.header()),
            small_bold_style(SMALL_TEXT_SIZE, palette::current().teal),
            Vec::new(),
            &[],
            selection,
        ));

    for task in &plan.tasks {
        // One line per task, spelled exactly as `copy_text` spells it, so a
        // drag over one title copies that title alone (#2678).
        card = card.child(selectable_styled_text(
            format!("  \u{2611} {}. {}", task.order, task.title),
            small_style(SMALL_TEXT_SIZE, palette::current().text_muted),
            Vec::new(),
            &[],
            selection,
        ));
    }

    card.child(selectable_styled_text(
        COMPLETED_PLAN_FOOTER.to_string(),
        small_style(SMALL_TEXT_SIZE, palette::current().text_faint),
        Vec::new(),
        &[],
        selection,
    ))
}

/// The task window: six rows, centred on the running task, or the first six
/// when nothing is running.
pub(crate) fn visible_window(total: usize, current: Option<usize>) -> (usize, usize) {
    const ROWS: usize = 6;
    if total <= ROWS {
        return (0, total);
    }
    match current {
        Some(i) => {
            let start = i.saturating_sub(ROWS / 2).min(total - ROWS);
            (start, ROWS)
        }
        None => (0, ROWS),
    }
}

/// The card's own step inside its border: `p_3`, both sides.
const CARD_PAD_X: f32 = 24.0;
/// The 1px border, both sides.
const CARD_EDGE: f32 = 2.0;
/// `gap_2`, the step a row keeps between its parts.
const ROW_GAP: f32 = 8.0;

/// The drawn track's width in points (#3131). The pane card's width budget
/// and the header's share it, so the card is sized for the bar it actually
/// draws.
const PROGRESS_TRACK_WIDTH: f32 = 60.0;
/// `px_3`, the padding inside one of the approval card's chips.
const CHIP_PAD_X: f32 = 24.0;
/// A few points of slack, so a measured line is never a pixel short of the box
/// that has to draw it and cut it with an ellipsis.
const CARD_SLACK: f32 = 6.0;
/// How tall the expanded pane checklist gets before it scrolls: about seven
/// rows of small type with the gaps between them (#3124).
const PANE_SCROLL_HEIGHT: f32 = 160.0;
/// Chrome the pane's plan card never owns: window title bar, transcript
/// padding, composer and footer. The wall's leaf rects are only measured at
/// prepaint, after the chrome is built, so the build-time height estimate
/// subtracts this from the viewport before sharing it out (#3458).
const PANE_HEIGHT_RESERVE: f32 = 240.0;
/// The card's own chrome above the scroll block: padding, the title row
/// with its drawn track, and the gaps between them (#3458).
const PANE_CARD_RESERVE: f32 = 110.0;
/// Two task rows: the floor the expanded scroll block never goes under, so
/// a short pane still shows the head and two tasks instead of nothing.
const PANE_MIN_SCROLL: f32 = 48.0;
/// A pane shorter than this is a strip: bar only, whatever its width (#3458).
const PANE_SHORT_HEIGHT: f32 = 280.0;
/// Between the two heights a pane reads a summary, never the full task
/// list: the expanded card would park more scroll block than pane (#3458).
const PANE_TIGHT_HEIGHT: f32 = 380.0;

/// The size the card's small type actually paints at (#3197).
///
/// Every row in this file draws with `text_xs()`, which is `rems(0.75)` and not
/// a constant: the paint size follows the window's rem, and the rem is the zoom
/// knob. Measuring at the fixed [`SMALL_TEXT_SIZE`] was right at the default
/// rem and short everywhere else, and a budget that is short squeezes a row
/// inside a card that had width to spare.
fn card_text_size(window: &Window) -> f32 {
    f32::from(window.rem_size()) * 0.75
}

/// The width one line paints at, shaped by the live text system in the card's
/// own family and size (#3124).
///
/// A card that spans the column leaves most of its surface empty when its rows
/// are short, so every card in this file caps itself at the width of its
/// longest row. That number has to come from the shaper: a character count is a
/// guess, and the guess is what cut a task title at forty characters inside a
/// pane with two thirds of its card still blank. A shaper that refuses the run
/// falls back to the same per-character estimate `sessions::text_width` uses,
/// which keeps the card placeable rather than collapsing it.
fn line_width(window: &Window, text: &str, size: f32) -> f32 {
    shaped_width(window, text, size, window.text_style().font())
}

/// The width one line paints at in bold (#3197). The card's header carries
/// `FontWeight::BOLD`, and a bold run is wider than the regular one it was
/// being measured with, so the budget came up short by that difference on the
/// one row that decides the card's width.
fn bold_line_width(window: &Window, text: &str, size: f32) -> f32 {
    let mut font = window.text_style().font();
    font.weight = FontWeight::BOLD;
    shaped_width(window, text, size, font)
}

/// One run through the shaper, in the family and weight it will paint with.
fn shaped_width(window: &Window, text: &str, size: f32, font: Font) -> f32 {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font,
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_text(
            SharedString::from(text.to_string()),
            px(size),
            &[run],
            None,
            None,
        )
        .ok()
        .and_then(|lines| lines.into_iter().next())
        .map(|line| f32::from(line.width()))
        .unwrap_or_else(|| text.chars().count() as f32 * size * 0.7)
}

/// What a card caps itself at: its widest row, plus the padding, the border and
/// the slack it draws in (#3124).
fn card_width(rows: impl IntoIterator<Item = f32>) -> f32 {
    rows.into_iter().fold(0.0_f32, f32::max) + CARD_PAD_X + CARD_EDGE + CARD_SLACK
}

/// The width of a card's header row: the line the caller wrote, then the drawn
/// track and the percentage at the trailing edge with the row's own 8 between
/// them (#2496, #3124, #3131).
///
/// The title is shaped in bold because that is how `progress_header_row` paints
/// it, and every part of the row is shaped at [`card_text_size`], the size
/// `text_xs` actually draws at (#3197).
fn header_width(window: &Window, plan: &PlanDocument, text: &str) -> f32 {
    let (_, _, percent) = progress(plan);
    let size = card_text_size(window);
    bold_line_width(window, text, size)
        + ROW_GAP
        + PROGRESS_TRACK_WIDTH
        + ROW_GAP
        + line_width(window, &format!("{percent}%"), size)
}

/// The width of one task row: the status mark, the gap, then the numbered
/// title. Both parts paint at `text_xs`, so both are measured at the size that
/// resolves to (#3197).
fn task_row_width(window: &Window, task: &PlanTask) -> f32 {
    let (mark, _) = task_mark(task);
    let size = card_text_size(window);
    line_width(window, mark, size) + ROW_GAP + line_width(window, &task_line(task), size)
}

/// The width of one approval chip: its label at the card's size, the padding
/// inside the pill, and the 1px edge on both sides (#3124, #3140).
///
/// The size has to be the one the chip draws with. Measuring at the answer's
/// body size while the chip drew at the card's would budget a pixel per
/// character of slack the label never needs, and the card is sized from this.
/// The chip paints at a rem-scaled `SMALL_TEXT_SIZE` rather than `text_xs`, so
/// it is the one row here that is measured at its zoom-scaled size and not at
/// [`card_text_size`] (#3197).
fn action_chip_width(window: &Window, label: &str) -> f32 {
    let zoom = f32::from(window.rem_size()) / BASE_REM;
    line_width(window, label, SMALL_TEXT_SIZE * zoom) + CHIP_PAD_X + CARD_EDGE
}

/// The width of the scope row (#3542): its chevron, then the one line it
/// prints while closed, shaped at the card's size like every other row. The
/// prose under an open row wraps and is never measured.
fn scope_row_width(window: &Window, peek: &str) -> f32 {
    f32::from(window.rem_size()) + ROW_GAP + line_width(window, peek, card_text_size(window))
}
