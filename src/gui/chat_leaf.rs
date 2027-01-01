//! The chat leaf's conversation state, one owner per fact.
//!
//! The window's own pane is the last one whose state still lives on
//! `Dashboard`: the split leaves are `PaneView` entities, so a frame that
//! touches one of them repaints that leaf, while anything that touches the
//! chat repaints the whole window (#2805). This module is where that state
//! moves to, one cohesive group at a time, so each step is a rename rather
//! than a rewrite.
//!
//! The groups, in the order they move:
//!
//! 1. [`Settle`] and [`Metrics`]: the reload handshake and the per-turn
//!    numbers waiting on it. Pure data, no window, no context. Moved.
//! 2. [`Turn`]: the live card, `busy`, the cancel handle, the prompt size and
//!    the handshake above, so the turn on screen and the ones parked under
//!    their own conversations (#2616) are one shape instead of two. Moved.
//! 3. [`ChatState`]: the transcript, its scroll handle and the follow flag.
//!    Moved.
//! 4. [`Composer`]: the field the user types in, the drafts, the queue and the
//!    flags the hint and the spinner read. Moved.
//! 5. The entity that draws all of it, which is the step that stops a window
//!    repaint from re-walking the conversation.

use std::collections::HashMap;
use std::time::Instant;

use gpui::{App, Entity, ScrollHandle, SharedString};
use opencrabs::ui_core::composer::DraftStore;
use opencrabs::ui_core::scroll::Follow;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::agent_bridge::PendingMessage;
use super::editor::Editor;
use super::transcript::{LiveTurn, TranscriptState, TurnMetrics};
use super::turn_swap::SETTLE_RECHECKS;

/// The reload handshake that keeps a finished turn's card on screen until the
/// ledger holds its rows.
///
/// A turn ends before its rows are written, so the card stays up and the
/// transcript is re-read until the session's row total reaches the count the
/// send expected (#2705). This is the whole state of that wait: what was
/// expected, how many reads it has cost, when the budget started and how many
/// late re-reads are left.
#[derive(Default)]
pub(crate) struct Settle {
    /// Rows the session must hold before the live card may be dropped. `None`
    /// means no turn is waiting on a write.
    pub(crate) expect: Option<usize>,
    /// Reads already spent on this turn, so a write that never lands costs a
    /// bounded number of them instead of a loop. `u32` on purpose (#3579): the
    /// field was `u8`, the retries were not paced, and the 256th store of
    /// `attempt + 1` overflowed. A debug window panicked there, and because the
    /// panic fired under the macOS dispatcher's C trampoline the unwind could
    /// not cross, the runtime aborted the whole process.
    pub(crate) retries: u32,
    /// When the current wait started. `None` between turns: the budget is
    /// measured from the first read that found the rows short, not from the
    /// send, because the write only exists once the turn has ended.
    pub(crate) deadline: Option<Instant>,
    /// Late re-reads already spent on this turn. Two is the whole allowance.
    pub(crate) rechecks: u8,
}

impl Settle {
    /// Arm the handshake for a send, a queue flush or a resumed turn.
    ///
    /// All three used to spell the same four lines out, and the count is the
    /// session's own row total plus the one the new turn appends: measured on
    /// the ledger, never on the windowed transcript, so a conversation longer
    /// than the display window still settles.
    pub(crate) fn begin(&mut self, row_total: usize) {
        self.retries = 0;
        self.deadline = None;
        self.rechecks = 0;
        self.expect = Some(row_total + 1);
    }

    /// Arm the handshake for a turn the user stopped (#3216).
    ///
    /// The stop writes three rows past the count the window last read: the
    /// question the turn opened, the answer row the turn owns from its start
    /// (#964), and the stop marker itself. All three were already written by
    /// the time the stop settles, so the first read that returns them is the
    /// write having landed. Lower-bound counting, the way `begin` does: a
    /// read that reaches the number proves the marker exists, because the
    /// marker is the last of the three to be written.
    ///
    /// This used to be no reload at all: the write runs on its own thread, so
    /// a read taken in the settle frame could beat it and draw the turn
    /// without its rows. But skipping the wait hid the exchange instead: the
    /// card stayed marked live, `persisted_turn_is_hidden` kept skipping the
    /// persisted copy, and the next send's `live.begin` repointed the only
    /// copy of the exchange on screen at a new question. The rows were in the
    /// ledger the whole time; only a session switch rebuilt them. The budget
    /// owns the wait instead, exactly as it does for a finished turn.
    pub(crate) fn begin_after_stop(&mut self, row_total: usize) {
        self.retries = 0;
        self.deadline = None;
        self.rechecks = 0;
        self.expect = Some(row_total + 3);
    }

    /// Note a read that found the rows short and say what happens next
    /// (#3579).
    ///
    /// This used to be four branches spelled out inside the reload, and one
    /// of them stored `attempt + 1` into a `u8` with no ceiling of its own:
    /// the only bound was the budget, and the retries re-read the ledger
    /// recursively with no timer, 255 of them inside 1.5 s. The decision now
    /// lives here, where a test can reach it, and the count is stored with
    /// `saturating_add` so no deadline can overflow it.
    ///
    /// - [`Short::Retry`]: the budget is still running, so one more read
    ///   follows a tick from now.
    /// - [`Short::Recheck`]: the budget ran out and a late re-read is still
    ///   allowed, the same as before.
    /// - [`Short::Keep`]: the live turn keeps the answer, bounded, the same
    ///   "never caught up" line as before.
    ///
    /// `in_flight` is a turn that is still running: short rows are then a
    /// turn still writing, not a missed write, so the wait is simply dropped
    /// and nothing is counted.
    pub(crate) fn short(&mut self, now: Instant, in_flight: bool) -> Short {
        if in_flight {
            self.expect = None;
            self.retries = 0;
            self.deadline = None;
            return Short::Dropped;
        }
        if let Some(deadline) = self.deadline
            && now < deadline
        {
            self.retries = self.retries.saturating_add(1);
            return Short::Retry;
        }
        if self.rechecks < SETTLE_RECHECKS {
            self.rechecks += 1;
            self.retries = 0;
            self.deadline = None;
            return Short::Recheck;
        }
        self.expect = None;
        self.retries = 0;
        self.deadline = None;
        Short::Keep
    }
}

/// What the window does after a read found the session short of the rows a
/// finished turn should have added (#3579). The verdict of [`Settle::short`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Short {
    /// A turn is still running, so there is nothing to wait for.
    Dropped,
    /// The budget is still running: read again a tick from now.
    Retry,
    /// The budget ran out: one more read after the recheck pause.
    Recheck,
    /// Nothing is left to try: the live turn keeps its answer on screen.
    Keep,
}

/// What each settled turn cost and how fast it answered (#2324).
///
/// In memory only, so a restarted window forgets instead of showing a
/// session's current numbers as if they belonged to an old turn. A row only
/// exists once the turn has persisted, so the numbers wait in `pending` for
/// the reload that lands the anchor they key on.
#[derive(Default)]
pub(crate) struct Metrics {
    /// Per-turn numbers, keyed by the anchor the row was given.
    pub(crate) by_anchor: HashMap<String, TurnMetrics>,
    /// Numbers for turns that just settled, waiting for their rows. One slot
    /// per session: a reload for another conversation must not claim them,
    /// and a split can settle two panes before either reload comes back
    /// (#2632).
    pub(crate) pending: HashMap<Uuid, TurnMetrics>,
}

/// The turn a conversation is running, and the same turn parked under a
/// conversation the window is not painting (#2616).
///
/// One struct for both, because both hold exactly the same facts: the card,
/// whether anything is still moving, the handle that stops it, the prompt size
/// the provider last reported, and the reload handshake waiting for its rows.
/// The window used to keep the visible half in five loose fields and the
/// parked half in a near-identical `StashedTurn`, with `swap_visible_turn`
/// copying field by field between them through nine parameters. Moving the
/// whole value is the same swap with none of the copying, and it is the state
/// the chat leaf owns from here on (#2805).
#[derive(Default)]
pub(crate) struct Turn {
    /// The turn in flight: question, stream, tool rows, notices. It renders
    /// as the transcript's last entry and clears once the DB holds the rows,
    /// so a slow or silent turn never looks like an empty conversation.
    pub(crate) live: LiveTurn,
    /// A turn is running: sends queue instead of starting a second one.
    pub(crate) busy: bool,
    /// The running turn's cancellation token, so Esc twice stops it the way
    /// the TUI's second Esc does. `None` when no turn is in flight.
    pub(crate) cancel: Option<CancellationToken>,
    /// Prompt tokens the provider last reported (`ProgressEvent::TokenCount`
    /// and the finished turn's own `context_tokens`). `None` until the first
    /// answer, which is why the TUI shows a dash there too.
    pub(crate) ctx_tokens: Option<u32>,
    /// The reload handshake that keeps a finished turn's card up until the
    /// ledger holds its rows (#2705).
    pub(crate) settle: Settle,
}

impl Turn {
    /// A turn already running in a conversation the window is not painting:
    /// a recovered turn at boot (#2627) and a completion that resumed a
    /// session nobody is looking at (#2704).
    ///
    /// Both park the same shape, so both build it here instead of spelling out
    /// five fields and hoping the next one added to `Turn` is remembered.
    pub(crate) fn running(live: LiveTurn, cancel: CancellationToken) -> Self {
        Self {
            live,
            busy: true,
            cancel: Some(cancel),
            ..Self::default()
        }
    }
}

/// The conversation on screen: its rows, the viewport they scroll in, and
/// whether that viewport keeps following their bottom (#2805).
///
/// These three move together because every reader that touches one of them is
/// asking about the conversation itself: a reload lands rows, a send measures
/// the row total, a wheel releases the follow. None of them decides which
/// conversation the window is on, which is why the session id the rail, the
/// split fill and the plan strip read lives on `Dashboard::chat_session` as a
/// mirror instead of behind this value.
#[derive(Default)]
pub(crate) struct ChatState {
    /// The turns on screen and the stored rows they were built from.
    pub(crate) transcript: TranscriptState,
    /// The viewport the transcript scrolls in.
    pub(crate) scroll: ScrollHandle,
    /// Whether the transcript keeps following its newest row (#2685). A one
    /// shot snap could not: it is consumed by the next layout, and every row
    /// that lands afterwards is out of view. It is released when the reader
    /// scrolls up and re-armed when they send, open or come back (#2698).
    pub(crate) follow: Follow,
}

impl ChatState {
    /// The conversation these rows belong to, or `None` before any selection.
    pub(crate) fn session(&self) -> Option<Uuid> {
        self.transcript.session
    }

    /// The session's true row total, measured on the ledger and not on the
    /// display window, so a conversation longer than `WINDOW` still settles
    /// (#2705).
    pub(crate) fn row_total(&self) -> usize {
        self.transcript.row_total()
    }
}

/// The stored user row an in-place rewrite replaces (#2826).
///
/// Confirming the field drops everything after that row and sends the new
/// text, so the conversation continues from the point the reader picked. It
/// carries the
/// sequence rather than a position, because the rows on screen are a window
/// over a longer conversation and an index would point at the wrong row the
/// moment older history loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EditTarget {
    /// The stored row being replaced.
    pub(crate) id: Uuid,
    /// The conversation it belongs to. A send in any other conversation is
    /// not this edit.
    pub(crate) session: Uuid,
    /// The row's own sequence: the truncation keeps it and drops what is
    /// after it. A live row has none (#2925): the turn that owns it is still
    /// writing, so there is nothing stored to cut and the rewrite stops the
    /// turn and speaks for the exchange from there.
    pub(crate) sequence: Option<i32>,
}

/// A stored user row open for an in-place rewrite (#2826).
///
/// The field lives inside the row, not in the composer: the pencil opens it,
/// Enter or the check confirms it, the cross closes it. The target is what the
/// confirm truncates and resends, so the row under the pencil is the one that
/// gets replaced even if history moved while the field was open.
pub(crate) struct InlineEdit {
    /// Which row and which conversation the rewrite replaces.
    pub(crate) target: EditTarget,
    /// The field drawn inside the row.
    pub(crate) editor: Entity<Editor>,
}

/// The composer on screen and the messages waiting behind it (#2805).
///
/// The field the user types in, the drafts kept per conversation, the queue the
/// strip shows and the handful of flags the hint and the spinner read. They
/// belong together because every one of them answers the same question: what
/// does the next send do.
///
/// `history` is deliberately not here. It is one handle cloned into the window
/// and every split pane, so a message sent in one is recalled in all of them in
/// real time; moving it into this leaf would make every other leaf reach
/// through this one to get it.
pub(crate) struct Composer {
    /// The window's own message field. Typing goes to it while it holds focus,
    /// and its `Sent` events arrive through the subscription `main` makes.
    pub(crate) editor: Entity<Editor>,
    /// Half-typed text keyed by the conversation it was typed in, so switching
    /// away and back returns the same draft instead of throwing it away.
    pub(crate) drafts: DraftStore,
    /// Text typed before there is a conversation to key it to: while the agent
    /// stack is still booting, or before the first session exists. Everything
    /// else waits in `agent_bridge`'s per-session queue, the one the agent
    /// drains between tool calls; a second list here let the strip show
    /// messages the agent could not see, so they never went out (#2629).
    pub(crate) unsent: Vec<PendingMessage>,
    /// Whether the queue strip is showing every message or only its head. Five
    /// rows push the conversation off the screen, so past two the strip folds
    /// and a click opens it (#2629).
    pub(crate) queue_expanded: bool,
    /// Set when the agent stack failed to come up; sends are refused.
    pub(crate) agent_error: Option<String>,
    /// The hint last painted on the composers, so a tick only touches them when
    /// the state actually changed (#2630).
    pub(crate) hint_painted: Option<SharedString>,
    /// Poll ticks counted since the last repaint a live turn asked for. The
    /// spinner and the clock are the only things moving in that branch, and
    /// rebuilding every pane's transcript twenty times a second to advance them
    /// is what made a split screen crawl (#2688).
    pub(crate) anim_tick: u64,
}

impl Composer {
    /// Built around the field `main` creates. An entity has no default, so this
    /// value cannot either; everything else starts empty.
    pub(crate) fn new(editor: Entity<Editor>) -> Self {
        Self {
            editor,
            drafts: DraftStore::new(),
            unsent: Vec::new(),
            queue_expanded: false,
            agent_error: None,
            hint_painted: None,
            anim_tick: 0,
        }
    }

    /// Paint the hint under the caret: the window's own field and each split
    /// pane's, so a pane that takes the keyboard already says the right thing.
    /// Only a real state change touches them, because the placeholder is an
    /// edit on every composer and a tick that repaints them all is a tick that
    /// steals the frame (#2630).
    ///
    /// The panes come in as an argument: this leaf owns the window's field, not
    /// the split tree, so the window hands it the fields it cannot reach.
    ///
    /// These are the field's own keys, not the task's (#3102). What the
    /// conversation needs is a card above the composer; what the field does is
    /// written where the caret is.
    pub(crate) fn sync_composer_hint(
        &mut self,
        hint: SharedString,
        panes: &[Entity<Editor>],
        cx: &mut App,
    ) {
        if self.hint_painted.as_ref() == Some(&hint) {
            return;
        }
        self.hint_painted = Some(hint.clone());
        self.editor
            .update(cx, |ed, cx| ed.set_placeholder(hint.clone(), cx));
        for editor in panes {
            editor.update(cx, |ed, cx| ed.set_placeholder(hint.clone(), cx));
        }
    }
}

#[cfg(test)]
mod settle_tests {
    use super::{Settle, Short};
    use crate::turn_swap::{SETTLE_BUDGET, SETTLE_RECHECKS, SETTLE_TICK};
    use std::time::Instant;

    /// A handshake armed for a send, with its budget already running from
    /// `now`, which is where the first short read leaves it.
    fn armed_at(now: Instant) -> Settle {
        let mut settle = Settle::default();
        settle.begin(7);
        settle.deadline = Some(now + SETTLE_BUDGET);
        settle
    }

    /// The 2026-12-31 crash (#3579): the count was a `u8` and the 256th
    /// short read stored `attempt + 1` into it. Every read past 255 is a
    /// retry like any other now, and the count is still the truth afterwards.
    #[test]
    fn the_count_survives_the_256th_short_read() {
        let now = Instant::now();
        let mut settle = armed_at(now);
        settle.retries = 255;
        assert_eq!(settle.short(now, false), Short::Retry);
        assert_eq!(settle.retries, 256);

        settle.retries = u32::MAX - 1;
        assert_eq!(settle.short(now, false), Short::Retry);
        assert_eq!(settle.retries, u32::MAX);

        // Saturated, not wrapped: a count that fell back to zero would read
        // as the turn's first retry in the log.
        assert_eq!(settle.short(now, false), Short::Retry);
        assert_eq!(settle.retries, u32::MAX);
    }

    /// Short rows under a running turn are a turn still writing, not a
    /// missed write: the wait is dropped and nothing is counted.
    #[test]
    fn a_running_turn_drops_the_wait_without_counting() {
        let now = Instant::now();
        let mut settle = armed_at(now);
        assert_eq!(settle.short(now, true), Short::Dropped);
        assert_eq!(settle.retries, 0);
        assert_eq!(settle.expect, None);
        assert_eq!(settle.deadline, None);
    }

    /// The whole ladder for a turn whose rows never land: retries while the
    /// budget runs, then one recheck per allowance, each with the budget
    /// re-armed for its own read, then the live turn is kept and the wait is
    /// over.
    #[test]
    fn a_turn_that_never_lands_climbs_the_whole_ladder_and_stops() {
        let start = Instant::now();
        let mut settle = armed_at(start);

        // In budget: every short read is a retry and the expectation stays.
        for _ in 0..3 {
            assert_eq!(settle.short(start, false), Short::Retry);
        }
        assert_eq!(settle.retries, 3);
        assert_eq!(settle.expect, Some(8));

        // Out of budget: the rechecks, with the expectation kept so the late
        // read still knows what it is looking for.
        let late = start + SETTLE_BUDGET + SETTLE_TICK;
        for spent in 1..=u32::from(SETTLE_RECHECKS) {
            assert_eq!(settle.short(late, false), Short::Recheck);
            assert_eq!(u32::from(settle.rechecks), spent);
            assert_eq!(settle.expect, Some(8));
            assert_eq!(settle.deadline, None);
        }

        // The allowance is spent: the live turn is kept and the wait ends.
        assert_eq!(settle.short(late, false), Short::Keep);
        assert_eq!(settle.expect, None);
        assert_eq!(settle.retries, 0);
        assert_eq!(settle.deadline, None);
    }

    /// A recheck's read arms a fresh budget, so a write that lands during it
    /// has the whole budget to show up, exactly as before the counter moved.
    #[test]
    fn a_recheck_read_runs_under_a_fresh_budget() {
        let start = Instant::now();
        let mut settle = armed_at(start);
        let late = start + SETTLE_BUDGET + SETTLE_TICK;
        assert_eq!(settle.short(late, false), Short::Recheck);
        assert_eq!(settle.deadline, None);
        settle.deadline = Some(late + SETTLE_BUDGET);
        assert_eq!(settle.short(late, false), Short::Retry);
        assert_eq!(settle.retries, 1);
    }

    /// The tick is what makes the budget the real bound (#3579). Before it,
    /// a read cost about six milliseconds and five seconds were close to nine
    /// hundred SQLite reads for one stuck turn. The budget must span a
    /// bounded, modest number of ticks, and a tick must be long enough that
    /// the arithmetic above stays true on a slow machine.
    #[test]
    fn the_budget_buys_a_bounded_number_of_reads() {
        let reads = SETTLE_BUDGET.as_millis() / SETTLE_TICK.as_millis();
        assert!(
            reads >= 10,
            "a tick this long starves a late write: {reads} reads"
        );
        assert!(
            reads <= 200,
            "a tick this short is the unpaced loop again: {reads} reads"
        );
        // A stopped pane already polls its marker at this cadence (#3444):
        // the same ledger, the same row, the same pace.
        assert_eq!(SETTLE_TICK, crate::turn_swap::STOP_SETTLE_TICK);
    }
}
