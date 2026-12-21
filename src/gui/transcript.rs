//! The transcript: the selected session's stored conversation, rendered the
//! way the TUI renders it. Three hard rules carry over from the TUI's own
//! message pipeline:
//!
//! 1. Only the newest `WINDOW` rows are read, `LIMIT` pushed into SQL via
//!    `find_recent_by_session`, and the hidden count comes from
//!    `count_by_session`. Reading a 10k-message session no longer pulls the
//!    whole history to show the tail of it (`DISPLAY_MESSAGE_WINDOW` in
//!    `tui/app/messaging.rs` is the same contract).
//! 2. Assistant rows are expanded into text / thinking / tool-ledger blocks
//!    by the crate's own parsers (`tui::app::ledger_scan`,
//!    `tui::app::reasoning_split`), the exact grammar the TUI uses. The gui
//!    mirrors the TUI; it does not fork its parsers.
//! 3. Answer text renders as markdown (`gui/markdown.rs`), not raw lines.
//!
//! Phase-0 lessons still bind: 4 MB fetch thread, no migrations, char-safe
//! truncation everywhere (#2271).

use super::icon::{collapse_icon, disclosure_icon};
use crate::palette;
use crate::topic_icons;
use opencrabs::services::message::{CompletedPlanPayload, PLAN_COMPLETED_ROLE, TURN_STOPPED_ROLE};
use opencrabs::ui_core::card::{CARD_RADIUS, concentric_radius, glass_fill};
use opencrabs::ui_core::copy_select::{self, TextPoint};
use opencrabs::ui_core::links::{self, ClickTarget};
use opencrabs::ui_core::message_reader;
use opencrabs::ui_core::plan_history::CompletedPlanView;
use opencrabs::ui_core::rail;
use opencrabs::utils::is_internal_system_message;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    AbsoluteLength, AnyElement, App, ClickEvent, Div, HighlightStyle, Image, ImageFormat,
    MouseButton, MouseDownEvent, ObjectFit, Pixels, Point, Rems, ScrollHandle, SharedString,
    Stateful, Styled, StyledText, TextLayout, TextStyle, Window, div, img, point, prelude::*, px,
    rems, rgb, rgba,
};

use opencrabs::channels::voice::spoken;
use opencrabs::db::Database;
use opencrabs::db::models::Message;
use opencrabs::db::repository::message::MessageRepository;
use opencrabs::db::repository::message_reaction::MessageReactionRepository;
use opencrabs::db::repository::session::SessionRepository;
use opencrabs::tui::app::ledger_scan::next_ledger;
use opencrabs::tui::app::reasoning_split::{self, Segment, is_intermediate, split_segments};
// The fold header's wording is the TUI's own (#759), re-exported from the lib
// rather than re-spelled here: two dialects of the same line would drift the
// moment either client changed one.
use opencrabs::tui::render::{
    TurnSummary, format_turn_header, format_turn_spinner_meta, is_deliverable_report,
};

use crate::attachment_view;
use crate::editor::{Attachment, marker_paths, strip_markers};
use crate::markdown;

impl markdown::MdPalette for palette::Palette {
    fn tint(&self, tint: markdown::MdTint) -> u32 {
        match tint {
            markdown::MdTint::Strong => self.text_strong,
            markdown::MdTint::Blue => self.blue,
            markdown::MdTint::PanelHi => self.panel_hi,
            markdown::MdTint::Faint => self.text_faint,
            markdown::MdTint::Muted => self.text_muted,
        }
    }
}

/// Newest rows shown per load, matching the TUI display window. Older
/// history stays behind the `Marker` block.
const WINDOW: usize = 200;

/// Lines of one working-out body a folded turn draws before it hands the rest
/// to the reader (#2805). The pane builds one element per line, so a window
/// that holds a 1.6 MB row built tens of thousands of them on every keystroke:
/// the newest 200 rows of the largest local session measure 64,827 lines, and
/// the composer paid that on every character typed. The TUI never shows more
/// than an excerpt of its working-out for the same reason; expanding the turn
/// is what asks for the whole thing. A final or deliverable answer that stays
/// visible in a folded turn always draws in full (#2855), and a message the
/// reader typed is never cut at all (#3053).
const MSG_EXCERPT_LINES: usize = 20;

/// Drop the blank lines a body ends on, before anything reads its length.
///
/// A stored body can carry hundreds of blank lines after its last line of
/// text. Nothing draws them, but the row still lays them out, so the row ends
/// on emptiness and a scroll pinned to its bottom shows the empty tail instead
/// of the message. That is what the reader saw as a black chat (#2981), and it
/// is why a turn card beside it kept painting: a card ends on its own content.
///
/// A blank line carries nothing, so dropping it costs the reader no text and
/// hides no line behind the excerpt marker.
///
/// The whitespace at the very end goes with the blank run. Trimming line
/// terminators alone stops at the first space, so a body that ended on
/// `\n   \n   ` kept every blank line it had: each of those lines draws
/// nothing, the row still lays them out, and the tail stays empty. Only
/// trailing whitespace goes, so no line that carries a character loses one.
fn without_trailing_blanks(content: &str) -> &str {
    content.trim_end()
}

/// Cut a body at `max` lines and report how many lines were left out. The cut
/// is always announced with its own count: a silent one reads as eaten content
/// (the #904 trap).
fn excerpt_lines(content: &str, max: usize) -> (std::borrow::Cow<'_, str>, usize) {
    let mut seen = 0usize;
    for (i, ch) in content.char_indices() {
        if ch != '\n' {
            continue;
        }
        seen += 1;
        if seen == max {
            let hidden = content[i + 1..].lines().count();
            if hidden == 0 {
                return (std::borrow::Cow::Borrowed(content), 0);
            }
            return (std::borrow::Cow::Borrowed(&content[..i]), hidden);
        }
    }
    (std::borrow::Cow::Borrowed(content), 0)
}

/// Char-safe truncation for collapsed content (#2271: never slice bytes).
fn fit(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for c in s.chars().take(max_chars) {
        out.push(c);
    }
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

/// One expanded tool call: description, whether it succeeded, and whether it
/// has finished at all. The last flag only matters while a turn runs: a call
/// that has started and not returned is neither success nor failure, and
/// drawing it as one would lie about a tool that is still working.
#[derive(Clone)]
pub struct ToolCall {
    /// The tool's own name (`bash`, `read_file`), kept so a completion event
    /// finds the row its start opened. Empty for ledger-parsed calls, which
    /// are already finished and never need matching.
    pub name: String,
    pub description: String,
    pub success: bool,
    pub done: bool,
    /// Set only on a detached background command's row. The TUI's finish event
    /// names the task it settles (`app::state`), so the row carries the same
    /// id and a finish finds its own row instead of the newest open one. Every
    /// other row is `None`: a provider call or a ledger entry has no task.
    pub task_id: Option<String>,
}

impl ToolCall {
    /// A call that has started and not returned yet: the live turn's row.
    pub fn running(name: String, description: String) -> Self {
        Self {
            name,
            description,
            success: false,
            done: false,
            task_id: None,
        }
    }

    /// A detached background command's row: still running, keyed by the id its
    /// finish will name. The description says `detached` so a row that outlives
    /// the turn cannot be mistaken for a call that is blocking it.
    pub fn detached(task_id: String, label: String) -> Self {
        Self {
            name: "bash".to_string(),
            description: format!("detached · {label}"),
            success: false,
            done: false,
            task_id: Some(task_id),
        }
    }
}

/// Settle the row the start of `task_id` drew: `true` when a row was found.
///
/// Matching by id, never by name or position: parallel calls in one turn mean
/// "the newest open bash row" can belong to a different command. A finish with
/// no row is not an error (the turn may have been reloaded), so the caller only
/// logs it.
pub fn settle_detached(
    tools: &mut [ToolCall],
    task_id: &str,
    success: bool,
    elapsed_secs: f32,
) -> bool {
    let Some(call) = tools
        .iter_mut()
        .find(|c| c.task_id.as_deref() == Some(task_id))
    else {
        return false;
    };
    call.done = true;
    call.success = success;
    call.description.push_str(&format!(" · {elapsed_secs:.1}s"));
    true
}

/// A click listener the view attaches to one fold header. The view cannot
/// build these itself: they need the owning view's `cx`, so the caller mints
/// one per turn anchor and hands them in.
///
/// `Rc` and not `Box`: a transcript can carry the same path in more than one
/// message, and each of those tiles has to open the file. One handler per
/// unique path, cloned per tile, keeps a re-sent picture clickable (#2395).
/// gpui's `on_click` takes an `impl Fn` and `Rc<dyn Fn>` does not implement
/// `Fn`, so a tile forwards through a small closure of its own.
pub type ClickHandler = std::rc::Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A right press on a row. Minted by the window for the same reason as
/// [`ClickHandler`]: only the owning view can build one (#2613).
pub type PressHandler = std::rc::Rc<dyn Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static>;

/// A wheel tick over the transcript, so a reader can release the follow by
/// hand and get it back by scrolling down (#2698). Minted by the owning view
/// for the same reason as [`ClickHandler`]: only it holds the state to change.
pub type ScrollHandler =
    std::rc::Rc<dyn Fn(&gpui::ScrollWheelEvent, &mut Window, &mut App) + 'static>;

/// A rendered piece of the conversation. The TUI's `DisplayMessage` kinds,
/// narrowed to what the gui pane draws.
/// What a forwarded row shows above its text (#2608): the source session's
/// name, frozen when the copy was written, and whether this row opens the
/// batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForwardMark {
    pub label: String,
    /// Every row of one multi-select forward shares it.
    pub batch: uuid::Uuid,
    /// The batch's first row carries the header; the rest only continue the
    /// accent bar, so N rows read as one block instead of N stacked headers.
    pub first: bool,
}

/// The line above a forwarded block. Pure, so the wording is pinned by test
/// rather than by the div that draws it.
pub fn forward_header(label: &str) -> String {
    let label = label.trim();
    if label.is_empty() {
        "Forwarded message".to_string()
    } else {
        format!("Forwarded from {label}")
    }
}

pub enum Block {
    /// A user or assistant text turn; assistant content renders markdown.
    Msg {
        role: String,
        content: String,
        time: String,
        /// The "(tool calls only)" filler a ledger-only row needs. It is
        /// structure, not text the model wrote, so it must never be promoted
        /// to the turn's final answer and left exposed by the fold.
        placeholder: bool,
        /// The stored row this block came from, so a click on it can name the
        /// message instead of a position that shifts as history loads
        /// (#2608). `None` for the live turn, whose row is not written yet.
        message_id: Option<uuid::Uuid>,
        /// Set on a forwarded copy: who forwarded it and whether it opens a
        /// batch (#2608).
        forward: Option<ForwardMark>,
    },
    /// Model thinking or intermediate narration, dim and collapsed.
    Thinking { content: String },
    /// A tool ledger: calls with their status.
    Tools { calls: Vec<ToolCall> },
    /// A durable, read-only completed checklist. The database UUID keeps its
    /// identity stable across reloads; the shared view keeps GUI and TUI text
    /// identical without exposing the stored JSON.
    CompletedPlan {
        message_id: uuid::Uuid,
        plan: CompletedPlanView,
    },
    /// History marker: the rows the window hid.
    Marker { hidden: usize },
}

/// The parts of a settled turn the Telegram card carries and the shared
/// turn header deliberately does not (#744 keeps ctx out of the terminal
/// header): the context the turn ran with, and its output rate.
///
/// The numbers are stamped onto the turn's assistant row at settle (#2985),
/// so a restarted window rebuilds the same card from the database. A turn
/// whose settle never wrote anything (a stop drops the turn future) has no
/// stamped row to read, and the live map still answers for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnMetrics {
    /// Prompt tokens the model saw on the turn's final call.
    pub ctx_used: u32,
    /// The conversation's context window at the time.
    pub ctx_max: u32,
    /// Provider-reported output rate for the turn; `None` when it could not be
    /// measured. This is the turn's own rate, not the session's live one the
    /// status bar prints (#2632).
    pub tps: Option<f64>,
    /// How many calls the turn made, counted the way the live card counts
    /// them. A persisted row can lose its ledger (the tool-only rows prove
    /// it), and the settled card then claimed a turn did no work at all. This
    /// is the number the user watched, so it is the floor the card prints
    /// (#2632).
    pub tool_calls: usize,
}

impl TurnMetrics {
    /// The record a turn that ran leaves behind, or `None` when it measured
    /// nothing of its own (#2953).
    ///
    /// A stop ends a turn that did real work, so it keeps the numbers it read
    /// instead of dropping them. The guard is the one a failure already uses:
    /// no tokens means the provider never streamed, so there is no reading of
    /// this turn's own and borrowing the previous turn's budget would be a
    /// lie. A rate of zero is not a rate, so it stays `None` rather than
    /// printing `0 tok/s`.
    pub fn measured(
        tokens: u32,
        ctx_used: Option<u32>,
        ctx_max: u32,
        tps: f32,
        tool_calls: usize,
    ) -> Option<Self> {
        if tokens == 0 {
            return None;
        }
        let used = ctx_used?;
        Some(Self {
            ctx_used: used,
            ctx_max,
            tps: Some(f64::from(tps)).filter(|t| *t > 0.0),
            tool_calls,
        })
    }

    /// The numbers a turn's own rows carry, or `None` when they carry none
    /// (#2985).
    ///
    /// The newest assistant row is the one the agent stamped when the turn
    /// settled, so it speaks for the whole turn and an unstamped one is not
    /// filled from an older row: that is how a rebuilt card ended up printing
    /// one turn's count over another turn's calls. A NULL window means the
    /// turn has no record, which is the answer a row predating the column and
    /// a turn that never reached its settle both give. The same rule the ACP
    /// replay already applies to usage, for the same reason.
    pub fn from_row(rows: &[Message]) -> Option<Self> {
        let settled = rows.iter().rev().find(|m| m.role == "assistant")?;
        // The prompt size the provider reported for the turn's final call, the
        // same figure the live card measured its ctx against.
        let ctx_used = u32::try_from(settled.input_tokens?).ok()?;
        let ctx_max = u32::try_from(settled.ctx_window?).ok()?;
        Some(Self {
            ctx_used,
            ctx_max,
            // A stored zero is not a rate, for the same reason `measured`
            // refuses one: the guard that refused it live must not be undone
            // by a round trip through the database.
            tps: settled.tokens_per_sec.filter(|t| *t > 0.0),
            tool_calls: usize::try_from(settled.tool_calls.unwrap_or_default()).unwrap_or(0),
        })
    }

    /// The card's stats: the budget behind its brain and the rate behind its
    /// bolt, each a segment of its own (#3046). The wording still comes from
    /// `format_ctx_footer`, so the two surfaces cannot drift into different
    /// spellings of the same number (#2324 D2).
    pub fn segments(&self) -> Vec<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(segment) = ctx_segment(self.ctx_used, self.ctx_max) {
            parts.push(segment);
        }
        if let Some(segment) = self.tps.and_then(rate_segment) {
            parts.push(segment);
        }
        parts
    }
}

/// `\u{1f9e0} ctx: 74K/200K 37%`: the budget, marked the way the card's head
/// marks it (#3046). The words are the shared Telegram formatter's, so the two
/// surfaces cannot drift into different spellings of the same number (#2324
/// D2); the brain is this surface's own, because the head is read at a glance
/// and a bare `ctx:` reads as prose.
///
/// No rate, no zero. The rate is its own segment now (#3046), and a session
/// with no usage record must not print `0/200K 0%`, which reads as a measured
/// empty budget rather than as no measurement at all.
fn ctx_segment(used: u32, max: u32) -> Option<String> {
    (max > 0 && used > 0).then(|| {
        let budget = opencrabs::utils::string::format_ctx_footer(used, max, None);
        format!("\u{1f9e0} {budget}")
    })
}

/// `\u{26a1}\u{fe0f} 285 tok/s`: the streaming rate as a segment of its own
/// (#3046). It used to ride inside the ctx segment behind a pipe, so one
/// statistic looked like an appendix of another and the rate had no slot to
/// disappear from on its own. `None` when there is no credible measurement, so
/// the line closes up instead of printing `0 tok/s`.
fn rate_segment(tps: f64) -> Option<String> {
    (tps > 0.0).then(|| format!("\u{26a1}\u{fe0f} {tps:.0} tok/s"))
}

/// One stats line: each segment divided from the next by the same dot (#3046).
/// Both cards build their footer through here, so the running card and the
/// finished one cannot punctuate the same numbers two ways, and a segment that
/// has nothing to say removes itself without leaving a separator behind.
fn stats_line(parts: Vec<String>) -> Option<String> {
    (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
}

/// One conversation turn, folded the way the TUI folds it (#758/#759): the
/// question and the answer stay, the working-out hides behind a header line.
pub struct Turn {
    /// `\u{2713} 4 steps \u{b7} 9 tool calls \u{b7} 1m 20s`, or `None` for a turn
    /// that did no work (a plain question and answer earns no card at all).
    /// The card's head prints its own verdict and its footer prints the numbers
    /// (#2632), so this string is the marker that the turn worked and the
    /// terminal's own wording, kept for the TUI-shaped readers and the tests.
    pub header: Option<String>,
    /// What the turn did: its calls, failures and wall time. The footer prints
    /// these next to the ctx budget, the way the live card does (#2632).
    pub summary: TurnSummary,
    /// The turn's own ctx, rate and call count, read from the row the agent
    /// stamped at settle or, for a turn that never settled, from what this
    /// process still remembers (#2985). Drawn after the header, in the
    /// Telegram card's wording.
    pub metrics: Option<TurnMetrics>,
    /// Stable identity across reloads, the same key the TUI uses (#2155):
    /// role plus the second the turn opened. The expanded set is keyed by it
    /// so an opened turn survives a transcript reload.
    pub anchor: String,
    pub blocks: Vec<Block>,
    /// The turn's final answer, the one assistant block the fold never hides.
    pub final_idx: Option<usize>,
    /// Which topic this turn came from, `None` outside a merged `All` view
    /// (#2762). The transcript draws a divider whenever the label changes, so
    /// a forum read whole labels its rows the way Telegram does instead of
    /// showing one undifferentiated stream.
    pub origin: Option<String>,
}

/// One entry in the live card's body, in the order it happened. The Telegram
/// status block grows this way: tool rows, narration and reasoning land inside
/// ONE card as the turn runs (#2442).
pub enum LiveEntry {
    /// Index into [`LiveTurn::tools`]. A completion settles that row, so it
    /// never appends a second entry for the same call.
    Tool(usize),
    /// Text the model said between tool calls, drawn as markdown.
    Narration(String),
    /// Reasoning, dimmed and capped, inside the card rather than as a loose
    /// "thinking" line under it.
    Reasoning(String),
}

/// The turn in flight: the question just sent, the model's streamed answer,
/// the tool rows it opened and any notice. It renders as the conversation's
/// last entry, not in a panel above the editor, so the answer appears exactly
/// where the conversation ends, the way the TUI's live turn does.
///
/// It is provisional by design: once the turn's rows persist, the DB load
/// takes over and this clears. Until then it is the only thing keeping a
/// slow or silent turn from looking like an empty session.
#[derive(Default)]
pub struct LiveTurn {
    /// The question just sent, echoed until the row lands.
    pub user: Option<String>,
    /// The provider is thinking, before the first token arrives.
    pub thinking: bool,
    /// Reasoning the provider streamed before (and between) answer text.
    /// The TUI shows it live; ignoring it made a reasoning-heavy turn look
    /// silent until the final answer landed in one burst.
    pub reasoning: String,
    /// Streamed answer text, appended chunk by chunk.
    pub stream: String,
    /// Tool calls this turn opened, in order, with their live status.
    pub tools: Vec<ToolCall>,
    /// The card's body in order: tools, narration and reasoning interleaved
    /// exactly as they happened, so the block combines in place (#2442).
    pub entries: Vec<LiveEntry>,
    /// Errors and queue notices: amber, never folded.
    pub notices: Vec<String>,
    /// Queued messages the agent took between tool calls, in the order they
    /// landed. Drawn as user rows in the live turn until the reload has them (#2441).
    pub injected: Vec<String>,
    /// The final answer once the turn reports `Done`. Kept on screen until
    /// the reload proves the row is persisted, so a turn that streamed
    /// nothing still shows its answer instead of blanking the pane.
    pub settled: Option<String>,
    /// The user stopped this turn (#2811). A stopped turn reports neither
    /// `Done` nor `Failed`: the turn's future is dropped where it stood, so
    /// nothing else on the card would say it was cut short. The flag freezes
    /// the head on a stop glyph instead of a spinner for a turn nobody is
    /// running, and the reload reads the same fact back from its own row.
    pub stopped: bool,
    /// When the stop landed, on the same `Instant` base as `started`. Set once
    /// by [`LiveTurn::stop`], and the clock reads to here instead of to now, so
    /// a stopped card holds its second instead of counting on (#2849).
    pub stopped_at: Option<std::time::Instant>,
    /// Output tokens produced this turn, counted with the same tokenizer the
    /// TUI runs over every chunk (`brain::tokenizer`), so the live counter and
    /// the TUI's agree instead of being two estimates.
    pub tokens: u32,
    /// The turn's streaming rate, measured by the same tracker the terminal
    /// footer runs (#2703). It holds the active streaming seconds (tool runs,
    /// approval waits and between-response round-trips excluded) and keeps the
    /// last finalized rate across idle, so the footer shows the previous turn's
    /// number instead of blanking.
    tps: opencrabs::ui_core::rate::StreamingTpsTracker,
    /// When the turn opened. The status line's clock reads from here, which is
    /// the only reason a silent provider no longer looks like a frozen window.
    pub started: Option<std::time::Instant>,
    /// Chunks seen, bytes streamed, and how long the first chunk took. Kept so
    /// the turn's one-line log receipt can prove whether the provider actually
    /// streamed, instead of that being guessed from a screenshot.
    pub chunks: usize,
    pub chunk_bytes: usize,
    pub first_chunk: Option<std::time::Duration>,
    /// When the question was sent, wall clock: the live bubble's timestamp, so
    /// a fresh turn reads the same as the row it becomes.
    pub sent_at: Option<chrono::DateTime<chrono::Local>>,
    /// Whether a reload has already read this turn's question back out of the
    /// DB. Set once, never before the row exists, so the card can stop asking
    /// whether the newest persisted turn is its own: it has seen it land.
    /// The question itself stays here, because the card is what draws it
    /// while the persisted copy is skipped.
    pub landed: bool,
    /// When the answer's first chunk arrived. Stamped once, not per repaint,
    /// or the timestamp would drift every frame.
    pub answer_at: Option<chrono::DateTime<chrono::Local>>,
}

impl LiveTurn {
    /// Nothing in flight: the transcript draws only what the DB holds.
    ///
    /// A notice alone is not in flight. It is a line ABOUT a turn (a model
    /// switch, a slash reply, a rename that failed), and it carries no
    /// question and no work, so the card must not be drawn over it: doing so
    /// showed "OpenCrabs is thinking" with a spinner and a zeroed ctx footer
    /// the instant anyone switched models, when nothing had been sent (#2895).
    /// The amber line still draws; only the card is gone.
    pub fn is_empty(&self) -> bool {
        self.notices.is_empty() && !self.has_turn_content()
    }

    /// Anything the live card is for: a question, work in flight, or a
    /// verdict. Everything `is_empty` counted except the notices, so the two
    /// answers cannot drift apart.
    pub fn has_turn_content(&self) -> bool {
        self.user.is_some()
            || self.thinking
            || !self.stream.is_empty()
            || !self.tools.is_empty()
            || !self.entries.is_empty()
            || !self.injected.is_empty()
            || self.settled.is_some()
            || self.stopped
    }

    /// The model has not said anything yet: no reasoning, no text, no tool
    /// call, no queued message taken. A stop inside that window can hand the
    /// question back to the composer, because there is no answer to lose
    /// (#2635).
    pub fn untouched(&self) -> bool {
        self.stream.is_empty()
            && self.reasoning.is_empty()
            && self.tools.is_empty()
            && self.entries.is_empty()
            && self.injected.is_empty()
            && self.settled.is_none()
    }

    /// The card a hand-back leaves behind (#3444). The question went back to
    /// its field and the card was cleared, so it holds no question, no start
    /// and no verdict. A hidden prompt leaves the question off too (#3269),
    /// but that card is a running turn with its start set, so a plain stop of
    /// one is still a stop, never a hand-back.
    pub fn handed_back(&self) -> bool {
        self.user.is_none() && self.started.is_none() && !self.stopped
    }

    /// Start a fresh turn: the previous one is gone, so only the question
    /// carries over. Notices go with it, or a stale "agent offline" would
    /// outlive the failure it described.
    pub fn begin(&mut self, user: String) {
        self.clear();
        // A card draws the question the reader asked, never the note that told
        // the model it was spoken (#3092). Stripping here covers both ways a
        // turn starts, because `resume` is this call plus the ledger flag.
        // The compaction strip rides the same seam: a question or a seeded
        // resume question that carries the banner pasted inside it never paints
        // the summary on the live card (2026-11-26 GUI leak).
        let user = spoken::without_prefix(&user).to_string();
        let user = opencrabs::utils::strip_embedded_compaction(&user).unwrap_or(user);
        self.started = Some(std::time::Instant::now());
        self.sent_at = Some(chrono::Local::now());
        // A hidden prompt paints no question (#3269). The window mints turns of
        // its own with `[SYSTEM:` seeds (the first-run welcome), and the ledger
        // reader already skips those rows (#2756); the live card has to read
        // the same rule, or the whole scaffold flashes on screen until the
        // answer replaces it.
        if opencrabs::utils::is_internal_system_message(&user) {
            return;
        }
        self.user = Some(user);
    }

    /// Start a turn the ledger already owns: a restart resumed it (#2740).
    ///
    /// The question's row was written before the previous process died, so this
    /// card is drawing an exchange the rows can also produce. Saying so once, up
    /// front, is the whole point: without it the card stamps the resume time,
    /// the time window in [`newest_live_turn_matches`] misses a row that can be
    /// minutes older, and the question is painted twice, once from the row and
    /// once from the echo.
    pub fn resume(&mut self, user: String) {
        self.begin(user);
        self.landed = true;
    }

    /// The user stopped this turn: the card says so, and its clock stops here.
    ///
    /// The stop instant is taken once. Every repaint after it reads the same
    /// second, which is what a stopped card is worth: a number that keeps
    /// climbing claims a turn that is still running (#2849).
    pub fn stop(&mut self) {
        self.stopped = true;
        self.freeze();
    }

    /// The turn is over: stop the clock where it ended, without claiming the
    /// turn was stopped (#2954).
    ///
    /// `stopped` is the verdict. It drives the stop glyph, the "Stopped" lead
    /// and the dropped activity row, so a turn that finished normally must
    /// never set it. Only the clock needs freezing: without this the live card
    /// kept counting until the reload proved the row had landed, so the number
    /// the reader watched ran past the span the turn actually took.
    ///
    /// The end is set once. A later stop keeps the moment the work ended.
    pub fn freeze(&mut self) {
        if self.stopped_at.is_none() {
            self.stopped_at = Some(std::time::Instant::now());
        }
    }

    /// The DB has the turn: drop the live copy.
    pub fn clear(&mut self) {
        self.user = None;
        self.injected.clear();
        self.thinking = false;
        self.reasoning.clear();
        self.stream.clear();
        self.tools.clear();
        self.entries.clear();
        self.notices.clear();
        self.settled = None;
        self.stopped = false;
        self.stopped_at = None;
        self.tokens = 0;
        self.started = None;
        self.chunks = 0;
        self.chunk_bytes = 0;
        self.first_chunk = None;
        self.sent_at = None;
        self.answer_at = None;
        self.landed = false;
        // The accumulator belongs to the turn that just ended; the finalized
        // rate deliberately survives, so an idle footer keeps the number
        // instead of blanking until the next turn streams.
        self.tps.reset_window();
    }

    /// Active streaming seconds so far, including the open window. Measured
    /// to the LAST chunk, never to now, so idle ticks cannot inflate it.
    pub fn streaming_active_secs(&self) -> f64 {
        self.tps.active_secs()
    }

    /// Finish the turn's rate (#2325): prefer the service's own
    /// `tokens_per_second` (provider-reported tokens over summed active
    /// streaming time, the number the Telegram card prints), else the local
    /// active-window estimate, and reset the accumulator. A turn that produced
    /// nothing keeps the previous number rather than reporting a fake zero.
    pub fn finalize(&mut self, authoritative: Option<f64>) {
        self.tps.finalize(self.tokens, authoritative);
    }

    /// Seconds the turn ran; zero before one has.
    ///
    /// Measured to the stop when there is one, never to now, so the clock
    /// freezes with the rate and the card cannot count for a turn nobody is
    /// running (#2849).
    pub fn elapsed_secs(&self) -> u64 {
        let Some(start) = self.started else {
            return 0;
        };
        let until = self.stopped_at.unwrap_or_else(std::time::Instant::now);
        until.saturating_duration_since(start).as_secs()
    }

    /// Output tokens per second, measured the way every other surface measures
    /// it (#2325): this turn's tokens over its ACTIVE streaming seconds, never
    /// over wall clock, so a tool run cannot drag the number down. When no
    /// window is open the last finalized rate is returned, which is what keeps
    /// an idle footer from blanking the moment a turn settles.
    pub fn tokens_per_sec(&self) -> f32 {
        // The same guard the service and the terminal use (#2703): a window
        // that collapsed below the floor, or a rate over the ceiling, is not a
        // measurement, so the last credible number stays on screen instead.
        opencrabs::ui_core::rate::credible_rate(self.tokens, self.tps.active_secs())
            .or(self.tps.last_tps)
            .map_or(0.0, |t| t as f32)
    }

    /// Count one answer chunk: text plus its tokens, stamped with the instant
    /// it arrived. Counting here keeps the live counter honest for every
    /// caller (a chunk that never renders still cost the tokens).
    ///
    /// The stamp is a parameter rather than a `now()` read because `drain`
    /// hands the GUI a whole batch at once (#2703). Reading the clock in here
    /// stamped every chunk in the batch with one instant, collapsed the window
    /// the rate is measured over, and is how 4640 tok/s reached the status bar.
    pub(crate) fn note_chunk_at(&mut self, text: &str, now: std::time::Instant) {
        let tokens = opencrabs::brain::tokenizer::count_tokens(text) as u32;
        self.tokens = self.tokens.saturating_add(tokens);
        self.chunks += 1;
        self.chunk_bytes += text.len();
        if self.first_chunk.is_none() {
            self.first_chunk = self.started.map(|t| t.elapsed());
        }
        if self.answer_at.is_none() {
            self.answer_at = Some(chrono::Local::now());
        }
        if tokens > 0 {
            self.tps.advance(now);
        }
        self.stream.push_str(text);
        // The answer bubble is drawn from this buffer and is never passed
        // through the ledger walk the persisted rows get (#3217), so a
        // provider that writes its tool envelope into answer text put the raw
        // `<!-- tools-v2: [{...}] -->` block, tool output included, straight
        // on screen. Stripped over the whole buffer, not over `text` alone: a
        // marker arrives split across chunks, and a per-chunk pass would leave
        // a half of it behind on either side. The same pass drops the
        // `<!-- phantom_blocked=1 -->` iterations the service discarded.
        //
        // Three streaming rules keep the pass honest with the buffer it
        // replaces (CI 46098029217, transcript tests):
        // 1. The pass only runs when a `<!--` is in the buffer. The strip
        //    trims, and a plain chunk like " Done." would get that trim
        //    rubbed onto the answer through the replace below.
        // 2. phantom_blocked runs BEFORE the comment sweep: the sweep eats
        //    the marker lines themselves, and the blocked-section walk would
        //    then find no markers and keep the discarded body.
        // 3. A trailing unclosed `<!--` is held back verbatim. The sweep
        //    strips an unclosed comment to the end of the buffer, so a
        //    ledger split across chunks would lose its head on this chunk
        //    and leak its tail on the next one. Held back, it completes on
        //    a later chunk and strips whole.
        if self.stream.contains("<!--") {
            // The last `<!--` with no `-->` after it is an unclosed trailing
            // comment: held back, never sliced.
            let held = self
                .stream
                .rfind("<!--")
                .filter(|at| self.stream.rfind("-->").is_none_or(|close| close < *at));
            let (strippable, pending) = match held {
                // `get` over byte offsets: a cut that cannot land
                // mid-character leaves the buffer alone (byte-slice ratchet).
                Some(at) => match (self.stream.get(..at), self.stream.get(at..)) {
                    (Some(head), Some(tail)) => (head, Some(tail)),
                    _ => (self.stream.as_str(), None),
                },
                None => (self.stream.as_str(), None),
            };
            let clean = opencrabs::utils::sanitize::strip_comment_markers(
                &opencrabs::utils::sanitize::strip_phantom_blocked(strippable),
            );
            match pending {
                Some(pending) => self.stream = format!("{clean}{pending}"),
                None => {
                    if clean != self.stream {
                        self.stream = clean;
                    }
                }
            }
        }
        // The provider reports the same narration twice: once as intermediate
        // text and once as streamed chunks. `push_narration` drains the
        // streamed copy only when the paragraph arrives SECOND, so the other
        // order left the whole paragraph sitting in the stream, and the answer
        // bubble below the card then repeated the prose the card was already
        // previewing at its top. One paragraph, drawn twice, above and below
        // the same card (#3023).
        //
        // The test is exact equality on the trimmed buffer, never a prefix: a
        // half arrived chunk must not clear the answer, and the stream only
        // becomes equal to the paragraph once its last chunk has landed. An
        // answer that follows the paragraph appends to an empty buffer, so no
        // answer text can be swallowed here.
        let replays_narration = matches!(
            self.entries.last(),
            Some(LiveEntry::Narration(newest)) if self.stream.trim() == newest.trim()
        );
        if replays_narration {
            crate::logging::debug("live card: stream was a replay of the narration, drained");
            self.stream.clear();
        }
    }

    /// Append narration that may already have arrived as streamed chunks.
    /// The provider reports intermediate text both ways, and appending both
    /// is what put the same paragraph on screen twice. A suffix match is
    /// enough: the streamed copy of the same text always ends the buffer.
    pub fn push_narration(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        // The provider reports the same narration twice: streamed as chunks and
        // again as intermediate text. When the streamed copy is what ends the
        // pending stream, this text IS that copy, so it moves into the card
        // instead of being drawn twice (#2442).
        //
        // The copy is CUT from wherever it sits, not only from the end (#3043).
        // Matching the end alone left the paragraph on screen twice whenever it
        // arrived in the other order or the stream carried anything after it:
        // the card's line said the sentence and the answer bubble under the
        // card said it again. Cutting the one copy the card now owns leaves
        // whatever the turn really answered, and nothing of the paragraph.
        if let Some(at) = self.stream.find(text) {
            // `get` hands back None unless both ends land on a char boundary,
            // so a cut that cannot land mid-character leaves the stream alone
            // instead of panicking. The byte-slice ratchet wants the same
            // thing: no `str[a..b]` on a live buffer.
            let cut = self
                .stream
                .get(..at)
                .zip(self.stream.get(at + text.len()..))
                .map(|(head, tail)| format!("{head}{tail}"));
            if let Some(kept) = cut {
                self.stream = kept.trim().to_string();
            }
        }
        self.push_narration_entry(text);
    }

    /// Put one narration paragraph in the card, unless the newest narration
    /// entry already ends with it.
    ///
    /// The ledger marker is stripped here so the card never paints one
    /// (#3217): a newer provider narrates its tool envelope inline instead of
    /// keeping it to the tool channel, and the persisted rows already lose it
    /// through `next_ledger`. The live card had no such pass, so the raw
    /// `<!-- tools-v2: [{...}] -->` block with the tool's own output inside
    /// reached the bubble. A paragraph that is nothing but a ledger is the
    /// tool's working-out, not the crab's words, so it adds no row at all.
    /// `<!-- phantom_blocked=1 -->` sections go the same way: they are the
    /// service's discarded iterations and were never meant for a reader.
    fn push_narration_entry(&mut self, text: &str) {
        let clean = opencrabs::utils::sanitize::strip_phantom_blocked(
            &opencrabs::utils::sanitize::strip_comment_markers(text),
        );
        let text = clean.trim();
        if text.is_empty() {
            return;
        }
        if let Some(LiveEntry::Narration(last)) = self.entries.last()
            && last.trim_end().ends_with(text)
        {
            return;
        }
        self.entries.push(LiveEntry::Narration(text.to_string()));
    }

    /// Whatever streamed since the last tool boundary was narration, not the
    /// answer, so it moves into the card and the answer bubble starts clean.
    fn flush_stream_into_narration(&mut self) {
        let text = self.stream.trim().to_string();
        self.stream.clear();
        self.push_narration_entry(&text);
    }

    /// A tool started: the narration before it joins the card first, then the
    /// row takes its place in the card's own order. The count lives in the
    /// footer, so a call is never listed twice.
    pub fn push_tool(&mut self, call: ToolCall) {
        self.flush_stream_into_narration();
        self.entries.push(LiveEntry::Tool(self.tools.len()));
        self.tools.push(call);
    }

    /// The service threw away text it had already streamed (#3021).
    ///
    /// A phantom iteration, a gaslighting preamble or a thinking-loop timeout
    /// is discarded server side, but it reached this card first. The answer
    /// bubble is drawn from `stream`, and [`Self::answer`] prefers it over
    /// `settled`, so without this the discarded working-out sat on screen as
    /// the answer until the turn settled and the reload erased it. The terminal
    /// has always drained its buffer on the same event (`tui/app/state.rs`),
    /// which is why the leak only showed on the desktop.
    ///
    /// `bytes` is the length of the leading text the service discarded, cut to
    /// a char boundary the way the terminal cuts it, so a partial strip keeps
    /// the draft that followed the preamble. A strip that leaves nothing
    /// streaming means the whole iteration was a lie, so the reasoning and the
    /// card rows it added go too, back to the last tool row: narration before a
    /// call belongs to a call that really ran and stays. The token and chunk
    /// counters keep their numbers, because the provider really did produce and
    /// bill them.
    pub fn strip_streamed(&mut self, bytes: usize) {
        let mut cut = bytes.min(self.stream.len());
        while cut > 0 && !self.stream.is_char_boundary(cut) {
            cut -= 1;
        }
        self.stream.drain(..cut);
        if !self.stream.is_empty() {
            return;
        }
        self.reasoning.clear();
        while matches!(
            self.entries.last(),
            Some(LiveEntry::Reasoning(_) | LiveEntry::Narration(_))
        ) {
            self.entries.pop();
        }
    }

    /// The same guard for reasoning, which travels as `IntermediateText`.
    ///
    /// The clock is a parameter for the same reason as [`Self::note_chunk_at`]
    /// (#2703): reasoning arrives inside a drained batch, so a clock read in
    /// here would measure the fold loop instead of the stream and collapse the
    /// rate window. The stamp travels from the bridge with the event.
    pub fn push_reasoning_at(&mut self, text: &str, now: std::time::Instant) {
        // Reasoning is model output too, so it carries the same risk of a tool
        // envelope written into it (#3217). The card paints this text, and a
        // ledger inside it leaked exactly the way the answer bubble did.
        let reasoning = opencrabs::utils::sanitize::strip_phantom_blocked(
            &opencrabs::utils::sanitize::strip_comment_markers(text),
        );
        let text = reasoning.trim();
        if text.is_empty() {
            return;
        }
        if self.reasoning.trim_end().ends_with(text) {
            self.thinking = false;
            return;
        }
        if !self.reasoning.trim_end().is_empty() {
            self.reasoning.push_str("\n\n");
        }
        self.note_reasoning_at(text, now);
    }

    /// Count one reasoning chunk, stamped with the instant it arrived.
    ///
    /// Reasoning advances the streaming window the same way the answer does,
    /// because it is model output and the window must cover the time it took.
    /// The stamp is injected for the same reason as `note_chunk_at` (#2703):
    /// the GUI folds a drained batch in one loop, so a clock read here would
    /// measure the loop rather than the stream. The terminal reads its clock
    /// per event because its bridge mints `StreamingOutputTokens` one at a
    /// time (`cli/ui.rs`); the GUI has no such event and must carry arrival.
    pub(crate) fn note_reasoning_at(&mut self, text: &str, now: std::time::Instant) {
        let tokens = opencrabs::brain::tokenizer::count_tokens(text) as u32;
        self.tokens = self.tokens.saturating_add(tokens);
        if self.first_chunk.is_none() {
            self.first_chunk = self.started.map(|t| t.elapsed());
        }
        self.thinking = false;
        if tokens > 0 {
            self.tps.advance(now);
        }
        self.reasoning.push_str(text);
        match self.entries.last_mut() {
            Some(LiveEntry::Reasoning(open)) => open.push_str(text),
            _ => self.entries.push(LiveEntry::Reasoning(text.to_string())),
        }
    }

    /// The answer text on screen right now: the stream if any arrived, else
    /// the settled response. `None` when the turn has produced nothing.
    pub fn answer(&self) -> Option<&str> {
        if !self.stream.trim().is_empty() {
            Some(self.stream.as_str())
        } else {
            self.settled.as_deref().filter(|t| !t.trim().is_empty())
        }
    }

    /// The prose still arriving, and nothing else (#3190): the chunks the
    /// turn is sending right now, gone the moment it settles. The card is
    /// where that prose belongs while the turn runs, so the body paints it
    /// in place and the bubble under the card is left for the settled
    /// answer alone.
    ///
    /// A spoken block is hidden here (#3222). For most of a turn it has no
    /// closing `>>`, so the settled-reply parse cannot see it and the raw
    /// `<<SPOKEN:` reached the screen. The stream itself is untouched, so the
    /// synthesizer still finds the block when the turn ends.
    pub fn pending(&self) -> Option<Cow<'_, str>> {
        if self.settled.is_some() {
            return None;
        }
        if self.stream.trim().is_empty() {
            None
        } else {
            Some(spoken::while_streaming(self.stream.as_str()))
        }
    }

    /// The paragraphs the crab actually spoke between tool calls, in order.
    ///
    /// They live in the card's body, which is folded by default, so a turn
    /// with 27 tool calls read as a header and a count while the rail's
    /// one-line preview quoted the sentence the reader could not find in the
    /// chat. The prose is the turn's own words, not working-out, so the pane
    /// prints it beside the card instead of hiding it behind a click.
    pub fn narration(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter_map(|entry| match entry {
            LiveEntry::Narration(text) => Some(text.as_str()),
            _ => None,
        })
    }
}

/// Turns the transcript draws before it leaves the rest behind a marker
/// (#2805).
///
/// Every drawn block is an element the layout pass has to measure and shape,
/// and a keystroke in the composer re-renders this view, so the window that
/// was loaded (200 rows, ~100 turns) was also the window that was built on
/// every character typed. The terminal draws only what its viewport holds; the
/// GUI draws this many turns and loads the next window on ctrl+o, which is the
/// same shape as `load_more_history` in `tui/app/messaging.rs`.
const TURN_WINDOW: usize = 24;

/// The transcript's live state, owned by the window's view.
#[derive(Default)]
pub struct TranscriptState {
    /// The session whose messages are on screen; `None` before any selection.
    pub session: Option<uuid::Uuid>,
    /// Rows the window hid, announced above the transcript.
    pub hidden: usize,
    /// Extra turn windows the reader asked for with ctrl+o (#2805). The drawn
    /// window is `TURN_WINDOW + older_loaded`, clamped to what was loaded.
    pub older_loaded: usize,
    pub turns: Vec<Turn>,
    /// Anchors the user has opened. Folding is the default, so absence means
    /// folded, exactly like `turn_is_folded` in the TUI.
    pub expanded: HashSet<String>,
    /// Turns whose details are shown in full, past the first expansion: the
    /// reasoning is no longer cut short. The second ctrl+o sets it, as the TUI's
    /// second press does (#2440).
    pub details: HashSet<String>,
    /// Whether the live card's body is open. Folding is the default, exactly
    /// like a settled turn, and a click on the card or ctrl+o toggles it
    /// (#2442).
    pub live_expanded: bool,
    /// Set when the fetch failed; the pane says why instead of lying empty.
    pub error: Option<SharedString>,
    /// The stored rows the turns were built from. Kept so a forward can copy
    /// the picked messages themselves, not the blocks they were rendered as
    /// (#2608): a block carries text, not the row's id or provenance.
    pub rows: Vec<Message>,
    /// The reactions each loaded row carries, keyed by message id (#2825).
    /// Read once with the rows and updated in place by a toggle, so a chip
    /// never costs a query on the paint path.
    pub reactions: HashMap<uuid::Uuid, Vec<(String, usize)>>,
    /// The exchange a stop-flush wiped, kept drawn until the ledger proves it
    /// holds it (#3334). `live.begin` on the flush turn is the only copy of
    /// the stopped exchange dying, and the stop rows race the reload the
    /// Cancelled arm just spawned, so this snapshot is what keeps the
    /// exchange above the turn the flush opens. Cleared by the reload guard
    /// the moment a read returns the question and the answer text; a session
    /// switch away parks it, a switch back re-checks it against the rows.
    pub pending_stopped: Option<PendingStopped>,
}

impl TranscriptState {
    /// Fold or unfold one settled turn on whichever surface owns this state.
    pub fn toggle_turn(&mut self, anchor: &str) {
        if !self.expanded.remove(anchor) {
            self.expanded.insert(anchor.to_string());
        } else {
            // Reopening starts at the first expansion, not full details (#2440).
            self.details.remove(anchor);
        }
    }

    /// The session's true row total: the rows on screen plus the ones the
    /// window hid, which is the count `load_recent` reads straight from the
    /// ledger (#2705).
    ///
    /// This is what a settle test has to measure. The windowed turn count
    /// stops growing once a session passes `WINDOW`, so a turn that appends
    /// rows could never be seen to land.
    pub fn row_total(&self) -> usize {
        self.hidden + self.rows.len()
    }

    /// How many loaded turns the drawn window leaves behind (#2805).
    pub fn hidden_turns(&self) -> usize {
        self.turns
            .len()
            .saturating_sub(TURN_WINDOW.saturating_add(self.older_loaded))
    }

    /// Load the next window of turns. Returns false when nothing is left, so
    /// the caller can fall through to its own meaning for the chord.
    pub fn load_older(&mut self) -> bool {
        if self.hidden_turns() == 0 {
            return false;
        }
        self.older_loaded = self.older_loaded.saturating_add(TURN_WINDOW);
        true
    }

    /// Newest turn's anchor: the one ctrl-o acts on, as in the TUI where
    /// ctrl+o toggles the newest turn only.
    pub fn newest_anchor(&self) -> Option<&str> {
        self.turns.last().map(|t| t.anchor.as_str())
    }

    /// The turns the drawn window holds (#2805): what a frame builds and what
    /// a listener can reach. The older turns wait behind the marker, so minting
    /// a click for one would be work thrown away at the layout pass.
    pub fn drawn_turns(&self) -> &[Turn] {
        let drawn = TURN_WINDOW
            .saturating_add(self.older_loaded)
            .min(self.turns.len());
        &self.turns[self.turns.len() - drawn..]
    }

    /// The ids of every stored row on screen, so the window can mint a click
    /// and a right-press listener per row (#2613). Live rows carry no id and
    /// are absent by construction: they are not selectable.
    pub fn message_ids(&self) -> Vec<uuid::Uuid> {
        self.rows.iter().map(|m| m.id).collect()
    }

    /// Every anchor on screen, so the caller can mint one click listener each.
    pub fn anchors(&self) -> Vec<String> {
        self.drawn_turns()
            .iter()
            .map(|t| t.anchor.clone())
            .collect()
    }

    /// Every attachment the tiles can open, in the marker's own path form and
    /// without repeats. The caller mints one click listener per entry for the
    /// same reason it does for anchors: only its own `cx` can build one, and a
    /// tile must open its own file, not whichever was planned last.
    pub fn attachment_paths(&self) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for turn in self.drawn_turns() {
            for block in &turn.blocks {
                if let Block::Msg { content, .. } = block {
                    for path in marker_paths(content) {
                        let key = path.to_string_lossy().to_string();
                        if !seen.contains(&key) {
                            seen.push(key);
                        }
                    }
                }
            }
        }
        seen
    }
}

/// Every path whose tile must carry a click handler: the stored turns, plus
/// the rows the live turn draws through that same block renderer. Only stored
/// rows were counted before, so a picture sent a second ago was tiled but dead
/// until the turn settled and its row got written (#2395).
pub fn attachment_paths_with_live(state: &TranscriptState, live: &LiveTurn) -> Vec<String> {
    let mut keys = state.attachment_paths();
    for text in live.user.iter().chain(live.injected.iter()) {
        for path in marker_paths(text) {
            let key = path.to_string_lossy().to_string();
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// One transcript read: the rows, the total the family holds, and which topic
/// each row came from when the read merged several sessions (#2762).
pub struct Loaded {
    pub rows: Vec<Message>,
    pub total: i64,
    /// Row id to topic label. Empty for a single session, which is every read
    /// that is not a forum's `All` view.
    pub origins: HashMap<uuid::Uuid, String>,
    /// The reactions the loaded rows carry, keyed by message id (#2825). Rows
    /// nobody reacted to are absent rather than present and empty.
    pub reactions: HashMap<uuid::Uuid, Vec<(String, usize)>>,
}

/// Every reaction on the rows one read loaded, in a single query (#2825).
///
/// A transcript read is the only place the map is built: a toggle edits the
/// entry it touched, so drawing a chip never goes back to the ledger.
///
/// A failure here never fails the read. `spawn_bootstrap` runs the migrations
/// on its own thread while the window is already loading its first transcript
/// (`main.rs`), so the sidecar table can be one migration behind the window:
/// "no such table: message_reactions" arrived on the first paint of a build
/// that added the table and blanked the pane with an error line instead of the
/// conversation. Reactions are a decoration on the row, so a read that cannot
/// answer is an empty map and the next load draws the chips. The neighboring
/// sidecar reads in `main.rs` (`favorites`, `topics`, `closed`, `parents`,
/// `topic_icons`) take the same posture for the same reason.
async fn reactions_for(
    db: &Database,
    rows: &[Message],
) -> HashMap<uuid::Uuid, Vec<(String, usize)>> {
    let ids: Vec<uuid::Uuid> = rows.iter().map(|m| m.id).collect();
    match MessageReactionRepository::new(db.pool().clone())
        .for_messages(&ids)
        .await
    {
        Ok(reactions) => reactions,
        Err(e) => {
            crate::logging::error(&format!("reactions load: {e:#}"));
            HashMap::new()
        }
    }
}

/// Drop every row after a point in one session (#2826), off the UI thread the
/// same way [`load_recent`] reads: a worker thread carrying its own runtime, so
/// the window's executor never blocks on the pool.
///
/// The row at `sequence` survives, because the edit replaces it and the resend
/// speaks for everything that followed. Returns how many rows went.
pub async fn truncate_after(
    db_path: std::path::PathBuf,
    session_id: uuid::Uuid,
    sequence: i32,
) -> Result<usize, String> {
    let (tx, rx) = futures::channel::oneshot::channel::<Result<usize, String>>();
    let spawned = super::agent_bridge::spawn_worker("transcript-truncate", move |runtime| {
        let result = runtime
            .block_on(async {
                let db = Database::connect(&db_path).await?;
                let repo = MessageRepository::new(db.pool().clone());
                repo.delete_after(session_id, sequence).await
            })
            .map_err(|e| format!("{e:#}"));
        let _ = tx.send(result);
    });
    match spawned {
        Ok(_) => match rx.await {
            Ok(result) => result,
            Err(_) => Err("truncate thread dropped its result".into()),
        },
        Err(e) => Err(format!("truncate thread failed to spawn: {e}")),
    }
}

/// The order a topic family's rows are drawn in (#3018).
///
/// `created_at` places rows from different sessions in one stream. Within a
/// session it cannot order a turn: the assistant row is created at turn start
/// and updated in place, so it carries the same second as the question it
/// answers. Breaking that tie on `id` is a coin flip, and the losing side puts
/// the answer above its question, which leaves the question at the bottom of
/// the transcript in a turn of its own. `sequence` is the per-session order
/// the single-session read already uses, so it decides the tie; `id` stays as
/// the last resort for two different sessions stamped the same second.
fn family_row_order(m: &Message) -> (chrono::DateTime<chrono::Utc>, i32, uuid::Uuid) {
    (m.created_at, m.sequence, m.id)
}

/// Fetch the newest window of the conversation plus the session's total row
/// count, on a worker thread with a real stack (crash receipt in `main.rs`).
/// `Database::connect` runs pragmas only, never migrations.
///
/// A session that has topics comes back as its whole family: the parent plus
/// every topic under it, merged by time, with each row's topic recorded in
/// [`Loaded::origins`] (#2762). That is what `All` shows. A topic opened on its
/// own has no children, so it reads alone and carries no labels at all.
pub async fn load_recent(
    db_path: std::path::PathBuf,
    session_id: uuid::Uuid,
) -> Result<Loaded, String> {
    let (tx, rx) = futures::channel::oneshot::channel::<Result<Loaded, String>>();
    let spawned = super::agent_bridge::spawn_worker("transcript-fetch", move |runtime| {
        let result = runtime
            .block_on(async {
                let db = Database::connect(&db_path).await?;
                let repo = MessageRepository::new(db.pool().clone());
                let sessions = SessionRepository::new(db.pool().clone());
                let family = sessions.family_of(session_id).await?;
                // One row in the family is the ordinary read this
                // function has always made.
                if family.len() <= 1 {
                    let rows = repo.find_recent_by_session(session_id, WINDOW).await?;
                    let total = repo.count_by_session(session_id).await?;
                    let reactions = reactions_for(&db, &rows).await;
                    return Ok::<_, anyhow::Error>(Loaded {
                        rows,
                        total,
                        origins: HashMap::new(),
                        reactions,
                    });
                }
                let ids: Vec<uuid::Uuid> = family.iter().map(|(id, _)| *id).collect();
                let mut total: i64 = 0;
                for id in &ids {
                    total += repo.count_by_session(*id).await?;
                }
                // One conversation, one window (#2805). A window per
                // member drew 3,627 rows for a 44-member family into a
                // pane built to show 200, and every one of them was
                // rebuilt on every keystroke.
                let mut rows = repo.find_recent_by_sessions(&ids, WINDOW).await?;
                let labels: HashMap<uuid::Uuid, String> = family
                    .iter()
                    .filter_map(|(id, title)| topic_family_label(title).map(|label| (*id, label)))
                    .collect();
                let mut origins: HashMap<uuid::Uuid, String> = HashMap::new();
                for row in &rows {
                    if let Some(label) = labels.get(&row.session_id) {
                        origins.insert(row.id, label.clone());
                    }
                }
                // Same order the TUI's reader gets from SQL (#3018).
                // `created_at` places rows from different topics in
                // one stream, but it cannot order a turn: the answer
                // row is created at turn start, so it is stamped the
                // same second as the question it answers. `sequence`
                // is the per-session order the single-session read
                // already trusts, and `id` only keeps two different
                // sessions stamped the same second stable.
                rows.sort_by_key(family_row_order);
                let reactions = reactions_for(&db, &rows).await;
                Ok::<_, anyhow::Error>(Loaded {
                    rows,
                    total,
                    origins,
                    reactions,
                })
            })
            .map_err(|e| format!("{e:#}"));
        let _ = tx.send(result);
    });
    let result = match spawned {
        Ok(_) => match rx.await {
            Ok(result) => result,
            Err(_) => Err("transcript fetch thread dropped its result".into()),
        },
        Err(e) => Err(format!("transcript fetch thread failed to spawn: {e}")),
    };
    result.map_err(|e| read_failed(session_id, e))
}

/// One line whenever a read comes back with nothing (#2981).
///
/// A failed read replaces a whole conversation with a single notice, and that
/// notice was the only thing on screen, so an occurrence looked like a chat
/// that went completely black. Nothing logged the failure, which left the
/// report with no witness beside it. The message is passed through untouched,
/// so the caller still shows exactly what it showed before.
fn read_failed(session: uuid::Uuid, error: String) -> String {
    crate::logging::warn(&format!("transcript read failed for {session}: {error}"));
    error
}

/// What a stored session title reads as once the bookkeeping is off it. `All`
/// labels every row with this, and the label names the conversation the row
/// came from, never the transport (#2766): a topic reads `Memes`, and a row
/// from the base chat reads `OpenCrabs Dev`. Before this the platform word and
/// its key came through whole, so every divider printed `Telegram: OpenCrabs
/// Dev / Memes [chat:-100:topic:42]` above the rows it was labelling.
fn topic_family_label(title: &str) -> Option<String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(topic) = rail::topic_name(Some(trimmed)) {
        return Some(topic);
    }
    Some(rail::chat_name(Some(trimmed)))
}

/// A model-switch receipt used to be persisted with the user role. Draw the
/// legacy rows as the harness warning they are, so an old chat does not keep
/// them in user bubbles after the writer is fixed.
fn is_model_change_notice(content: &str) -> bool {
    let text = content.trim();
    text.starts_with("[Model changed to ") && text.ends_with(']')
}

/// The durable checklist row as the transcript draws it, or nothing when the
/// row is not one.
///
/// A turn that finishes a plan writes this row at settle and hands the record
/// back on its response, which is how the terminal shows the card without a
/// second read (#2255). The window appends a finished turn from its own live
/// state instead of refetching the window (#3032), and live state holds no
/// database rows: without this the card only appeared once something else
/// triggered a reload, so it vanished from the conversation it had just
/// finished in.
pub fn completed_plan_block(message: &Message) -> Option<Block> {
    if message.role != PLAN_COMPLETED_ROLE {
        return None;
    }
    let payload = CompletedPlanPayload::from_message(message)?;
    Some(Block::CompletedPlan {
        message_id: message.id,
        plan: CompletedPlanView::new(&payload.plan),
    })
}

/// Expand ONE stored row into its renderable blocks. Mirrors
/// `TuiApp::expand_message` (`tui/app/messaging.rs`): compaction markers are
/// context and never shown; tool ledgers become `Tools` blocks; reasoning
/// segments and intermediate narration become `Thinking`; plain rows stay
/// `Msg`. The `before[..ledger.start]` slices are byte-indexed but the scanner
/// only reports marker offsets it verified sit on line starts, so every offset
/// it returns is a char boundary (#1587 grammar).
fn row_blocks(m: &Message, forward: Option<ForwardMark>) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    if m.role == PLAN_COMPLETED_ROLE {
        if let Some(block) = completed_plan_block(m) {
            blocks.push(block);
        }
        return blocks;
    }
    if m.content.starts_with("[CONTEXT COMPACTION") {
        return blocks;
    }
    // Non-assistant rows strip pasted summaries here. Assistant rows must walk
    // raw tool ledgers first: a banner inside a JSON output field is tool data,
    // not the start of compaction scaffold (#3274).
    let content = if m.role == "assistant" {
        m.content.clone()
    } else {
        opencrabs::utils::strip_embedded_compaction(&m.content).unwrap_or_else(|| m.content.clone())
    };
    // A hidden prompt is not a conversation row (#2756). Rows written before
    // the display line existed still hold the `[SYSTEM: ...]` scaffolding, and
    // a row persisted while a turn was in flight can too; neither may render.
    if m.role == "user" && is_internal_system_message(&content) {
        return blocks;
    }
    if m.role != "assistant" {
        let role = if m.role == "user" && is_model_change_notice(&content) {
            "system"
        } else {
            m.role.as_str()
        };
        // The TUI strips tool ledgers and reasoning markers for every role
        // (tui/render/panes.rs:271-277); the desktop must read the same rule.
        // A queued user row can carry a glued `<!-- tools-v2: ... -->` tail
        // from a mid-turn drain, and without this it paints raw JSON.
        let content = if content.contains("<!--") {
            opencrabs::utils::strip_comment_markers(&content)
        } else {
            content
        };
        blocks.push(Block::Msg {
            role: role.to_string(),
            content: content.clone(),
            // A question a remote app sent says so beside its time (#3456).
            time: opencrabs::ui_core::remote_turn::stamp_with_origin(stamp(m), m.origin.as_deref()),
            placeholder: false,
            message_id: Some(m.id),
            forward,
        });
        return blocks;
    }
    let lower = content.to_lowercase();
    let has_db_thinking = m.thinking.as_deref().is_some_and(|t| !t.trim().is_empty());
    let has_tool_tag = content.contains("\u{fe0f}\u{20e3}") || content.contains("<tool_call>");
    let expandable = content.contains("<!-- tools")
        || content.contains("<!-- reasoning -->")
        // A blocked section is a marker the split knows how to fold, so the row
        // must reach it. Without this arm a phantom iteration persisted by a
        // model that streams its chain inline (no `<!-- reasoning -->` block,
        // no tool ledger) missed the split entirely and painted both markers
        // plus the narration it was supposed to withhold (#3052).
        || content.contains(reasoning_split::BLOCKED_OPEN)
        || lower.contains("<antthinking")
        || lower.contains("<think")
        || lower.contains("<mm:think")
        || has_db_thinking
        || has_tool_tag;
    if !expandable {
        let content = opencrabs::utils::strip_embedded_compaction(&content).unwrap_or(content);
        blocks.push(Block::Msg {
            role: "assistant".into(),
            content,
            time: stamp(m),
            placeholder: false,
            message_id: Some(m.id),
            forward,
        });
        return blocks;
    }
    let row_start = blocks.len();
    let mut before: &str = content.as_str();
    while let Some(ledger) = next_ledger(before) {
        if let Some(head) = before.get(..ledger.start) {
            let stripped = opencrabs::utils::strip_embedded_compaction(head);
            let text_before = stripped.as_deref().unwrap_or(head).trim();
            if !text_before.is_empty() {
                push_text(&mut blocks, text_before);
            }
            if stripped.is_some() {
                // A real prose banner still hides the rest of the row. Only a
                // banner inside an already-parsed ledger output is preserved.
                before = "";
                break;
            }
        }
        blocks.push(Block::Tools {
            calls: parse_calls(ledger.body, ledger.is_v2),
        });
        before = before.get(ledger.end..).unwrap_or_default();
    }
    let stripped_trailing = opencrabs::utils::strip_embedded_compaction(before);
    let trailing = stripped_trailing.as_deref().unwrap_or(before).trim();
    if !trailing.is_empty() {
        push_text(&mut blocks, trailing);
    }
    if has_db_thinking {
        let thinking = m.thinking.as_deref().unwrap_or_default().to_string();
        blocks.push(Block::Thinking { content: thinking });
    }
    if !has_db_thinking
        && trailing.is_empty()
        && blocks[row_start..]
            .iter()
            .all(|b| !matches!(b, Block::Msg { .. }))
    {
        // Tool-ledger-only row: the placeholder says so instead of a blank gap
        // between bubbles. Flagged so the fold never mistakes it for an answer.
        blocks.insert(
            row_start,
            Block::Msg {
                role: "assistant".into(),
                content: "\u{b7} (tool calls only)".into(),
                time: stamp(m),
                placeholder: true,
                message_id: Some(m.id),
                forward: None,
            },
        );
    }
    // `push_text` splits the stored row into working-out and answer blocks,
    // but only a block with its stored id gets the row's mouse handlers. Put
    // that id on the last answer block: before this, a tool-only placeholder
    // opened the menu while the ordinary completion beside it did nothing
    // (#2860). One block per stored row also keeps the GPUI element ids unique
    // when the parser produced more than one text segment.
    if let Some(answer) = blocks[row_start..].iter_mut().rev().find(|block| {
        matches!(
            block,
            Block::Msg {
                message_id: None,
                ..
            }
        )
    }) {
        let Block::Msg { message_id, .. } = answer else {
            unreachable!("the find predicate only matches message blocks")
        };
        *message_id = Some(m.id);
    }
    blocks
}

/// Split the stored rows into turns and fold-ready headers, the same shape
/// `tui::render::chat::turn_ranges` + `turn_summary` + `format_turn_header`
/// produce for the terminal. A turn opens at a user row and runs to the next
/// one, so the question, the working-out and the answer belong together.
///
/// Two kinds of user row do not open one: a forwarded copy, because a batch is
/// one block (#2608), and a continuation, because the agent took it mid-turn
/// and never stopped working (#2986). Both are still drawn, inside the turn
/// that was already running.
///
/// Returns the count of rows the window hid, and the turns in order.
///
/// `metrics` carries the per-turn ctx and rate this process still remembers,
/// keyed by turn anchor (#2324). It is the fallback, not the source: a turn
/// whose assistant row was stamped at settle rebuilds its numbers from that
/// row, so a restart no longer degrades every settled card to a bare clock
/// (#2985). The map only answers for a turn that never reached a settle.
///
/// `origins` is the per-row provenance of a merged `All` view (#2762): it maps
/// a row id to the topic that row lives in, so every turn carries the label its
/// first row was written under. A change of label is a hard turn boundary,
/// because without one the previous topic's answer would be drawn as the next
/// topic's output.
pub fn turns_with_origins(
    rows: &[Message],
    total: i64,
    metrics: &HashMap<String, TurnMetrics>,
    origins: &HashMap<uuid::Uuid, String>,
) -> (usize, Vec<Turn>) {
    let hidden = total.saturating_sub(rows.len() as i64).max(0) as usize;
    if rows.is_empty() {
        return (hidden, Vec::new());
    }
    // Same range rule as the TUI: a user row opens a turn, `i > start` keeps
    // back-to-back user rows in turns of their own.
    let mut bounds: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (i, m) in rows.iter().enumerate() {
        // A forwarded row is stored as `user` so the destination's next turn
        // never reads another session's answer as its own output, but it must
        // not open a turn of its own: every row of one batch belongs to the
        // same block, under one header (#2608).
        let continues_batch = i > 0
            && m.forward.is_some()
            && m.forward.as_ref().map(|f| f.batch) == rows[i - 1].forward.as_ref().map(|f| f.batch);
        // A message the agent took mid-turn is stored as `user` too, and for
        // the same reason it is not a boundary: the turn never ended, the live
        // card never closed, and the calls that follow belong to the card the
        // reader watched (#2986). Splitting here is what moved one busy
        // period's calls onto rows that owned none of them.
        let opens_turn = m.role == "user" && !continues_batch && !m.continuation;
        // A merged read sorts several topics into one stream, and the seam
        // between them is a boundary like any question is (#2762).
        let origin_changed = i > start && origins.get(&rows[i - 1].id) != origins.get(&m.id);
        if i > start && (origin_changed || opens_turn) {
            bounds.push((start, i));
            start = i;
        }
    }
    bounds.push((start, rows.len()));

    let mut out = Vec::with_capacity(bounds.len());
    // A forward batch is contiguous, so the row that opens it is the one whose
    // batch differs from the row before (#2608).
    let mut prev_batch: Option<uuid::Uuid> = None;
    for (s, e) in bounds {
        let mut blocks: Vec<Block> = Vec::new();
        for m in &rows[s..e] {
            let mark = m.forward.as_ref().map(|f| ForwardMark {
                label: f.label.clone(),
                batch: f.batch,
                first: prev_batch != Some(f.batch),
            });
            prev_batch = m.forward.as_ref().map(|f| f.batch);
            blocks.extend(row_blocks(m, mark));
        }
        // The final answer: the LAST assistant block that carries real text.
        // The "(tool calls only)" filler is excluded, exactly as the TUI's
        // `final_answer_idx` requires non-empty content.
        let final_idx = blocks.iter().enumerate().rev().find_map(|(i, b)| match b {
            Block::Msg {
                role,
                content,
                placeholder,
                ..
            } if role == "assistant" && !*placeholder && !content.trim().is_empty() => Some(i),
            _ => None,
        });
        // The turn's anchor and remembered numbers are read before the
        // summary so the tally the live card showed can floor it (#2632).
        let anchor = format!("{}@{}", rows[s].role, rows[s].created_at.timestamp());
        // The label the turn opens under. A turn cannot straddle two topics
        // (the boundary above forbids it), so the first row speaks for the
        // whole turn (#2762).
        let origin = origins.get(&rows[s].id).cloned();
        // The rows are the record: a turn's numbers survive a restart because
        // the agent stamped them at settle (#2985). The live map is the
        // fallback for a turn that never reached its settle, which is what a
        // stop leaves behind.
        let metrics = TurnMetrics::from_row(&rows[s..e]).or_else(|| metrics.get(&anchor).copied());
        let mut summary = TurnSummary::default();
        for b in &blocks {
            match b {
                Block::Tools { calls } => {
                    summary.tool_calls += calls.len();
                    summary.failed += calls.iter().filter(|c| !c.success).count();
                }
                Block::Msg { role, .. } if role == "error" => summary.has_error = true,
                Block::Msg { role, .. } if role == TURN_STOPPED_ROLE => summary.stopped = true,
                _ => {}
            }
        }
        // Prefer the duration stamped at turn end (#964, #2323), the same
        // order `tui::render::chat::turn_summary` uses. The assistant row is
        // created at turn START and updated in place, so subtracting stored
        // timestamps collapses to zero for almost every turn: that subtraction
        // was the whole reason a settled turn lost its timer.
        if let Some(secs) = rows[s..e].iter().rev().find_map(|m| m.duration_secs) {
            summary.duration_secs = secs.max(0);
        } else if let (Some(first), Some(last)) = (rows.get(s), rows.get(e - 1)) {
            summary.duration_secs = (last.created_at - first.created_at).num_seconds().max(0);
        }
        // A persisted row that lost its ledger must not erase the calls the
        // user watched in flight: the settled card keeps the live count
        // (#2632).
        if let Some(m) = metrics {
            summary.tool_calls = summary.tool_calls.max(m.tool_calls);
        }
        // Steps are the rows the fold actually hides, never the turn's row
        // count: the question and the answer are never folded away.
        let steps = (0..blocks.len())
            .filter(|&i| !visible_when_folded(&blocks[i], final_idx, i))
            .count();
        let header = format_turn_header(summary, steps);
        out.push(Turn {
            header,
            summary,
            metrics,
            anchor,
            blocks,
            final_idx,
            origin,
        });
    }
    (hidden, out)
}

/// Whether the persisted rows of one turn stay out of the conversation
/// because the live card is already drawing that same exchange.
///
/// Only the newest turn can be the one on screen, and only while the card
/// still owns it. Every other turn prints from its rows, including the turn
/// the reader just finished: a new request sets `busy` for its whole
/// duration, and keying this on `busy` alone hid the previous answer until
/// the new turn ended (#2709).
pub fn persisted_turn_is_hidden(ti: usize, last: usize, newest_is_live: bool) -> bool {
    ti == last && newest_is_live
}

/// Whether this persisted turn is the exchange the live card is drawing.
///
/// The window keeps a live turn beside the rows it reloads, so the newest
/// persisted turn and the live card can describe the same exchange. Identity
/// is the question plus the second it was sent, never the row's position: a
/// reload can install a different newest turn while a card keeps running, and
/// the same text asked again later is a different turn.
pub fn newest_live_turn_matches(turn: &Turn, live: &LiveTurn) -> bool {
    let Some(question) = live.user.as_deref() else {
        return false;
    };
    turn_asks(turn, question, live.sent_at, live.landed)
}

/// Whether a built turn is the exchange a card asked with: the question plus
/// the second it was sent, the identity half of [`newest_live_turn_matches`].
///
/// Two readers share it, so they cannot disagree about which turn a question
/// belongs to: the live card's own reload, and the wait a stopped pane hangs
/// on its stop marker ([`StoppedWait`], #3444).
fn turn_asks(
    turn: &Turn,
    question: &str,
    sent: Option<chrono::DateTime<chrono::Local>>,
    landed: bool,
) -> bool {
    let question = question.trim();
    if question.is_empty() {
        return false;
    }
    let Some(Block::Msg {
        role,
        content,
        time,
        ..
    }) = turn.blocks.first()
    else {
        return false;
    };
    if role != "user" || spoken::without_prefix(content).trim() != question {
        return false;
    }
    let Some(sent) = sent else {
        return true;
    };
    // A reload already read this question back out of the rows, so the turn
    // whose question it is has been identified once and the seconds no longer
    // have to agree: a write that landed late must not hand the same exchange
    // back to the persisted copy while the card is still drawing it.
    if landed {
        return true;
    }
    // The row is stamped when the write landed, which can cross a second
    // boundary, so a couple of seconds either way still reads as the same
    // exchange. Text alone would also swallow a question the reader asked
    // twice, and the previous answer would vanish while the new turn ran.
    time.is_empty()
        || [-2, -1, 0, 1, 2].iter().any(|offset| {
            sent.checked_add_signed(chrono::TimeDelta::seconds(*offset))
                .is_some_and(|at| live_time(Some(at)) == *time)
        })
}

/// The exchange a stop-flush took off the screen, parked on the transcript
/// until the ledger holds it (#3334).
///
/// Esc with a queue stops the turn and flushes the queue as ONE joined turn
/// (#2631, #2695), and the flush's `live.begin` wipes the stopped card in the
/// same event tail. The stop rows race the reload the Cancelled arm just
/// spawned, so between the wipe and the rows landing this snapshot is the
/// only copy of the exchange anywhere. It draws like a settled turn until a
/// reload read returns the question and the answer text, then retires in
/// favour of the rows.
pub struct PendingStopped {
    /// The session the exchange belongs to. A switch away parks the stopgap
    /// (the draw gate hides it), a reload for this session clears or keeps it.
    pub session: uuid::Uuid,
    /// The stopped turn's question, the guard's identity key.
    pub question: String,
    /// What the card had streamed when the stop landed, the guard's second
    /// key: the answer row's fill races the flush's first read the same way
    /// the marker does.
    pub answer: String,
    /// The rendered turn, built to look exactly like the DB copy that will
    /// replace it: question, answer, the notices the card carried, and the
    /// stop verdict.
    pub turn: Turn,
}

/// Build a stopgap turn from the card a stop-flush is about to wipe (#3334).
///
/// The blocks carry `message_id: None` like the live turn's own: no row
/// exists yet, so no click can mint one. Times, anchor and summary use the
/// same recipes `turns_with_origins` uses, so when the DB copy takes over
/// the swap changes nothing the reader can see.
pub fn stopped_snapshot(
    live: &LiveTurn,
    notices: Vec<String>,
    session: uuid::Uuid,
) -> PendingStopped {
    let question = live.user.clone().unwrap_or_default();
    let answer = live.answer().unwrap_or_default().to_string();
    // The answer row is created at turn START and stamped with the question's
    // second, so the DB copy shows the question's time on every block; the
    // snapshot copies that, not a time the rows will never carry.
    let at = live_time(live.sent_at);
    let mut blocks: Vec<Block> = Vec::new();
    if !question.trim().is_empty() {
        blocks.push(Block::Msg {
            role: "user".into(),
            content: question.clone(),
            time: at.clone(),
            placeholder: false,
            message_id: None,
            forward: None,
        });
    }
    if !answer.trim().is_empty() {
        blocks.push(Block::Msg {
            role: "assistant".into(),
            content: answer.clone(),
            time: at.clone(),
            placeholder: false,
            message_id: None,
            forward: None,
        });
    }
    // The card's notices move with it: dropping them here is the born-dead
    // notice the flush had before (#3334), and the flush card opens clean.
    for notice in notices {
        blocks.push(Block::Msg {
            role: "error".into(),
            content: notice,
            time: at.clone(),
            placeholder: false,
            message_id: None,
            forward: None,
        });
    }
    // The verdict, in the marker row's own words, so the head keeps its
    // stop glyph and the swap to the DB copy is invisible.
    blocks.push(Block::Msg {
        role: TURN_STOPPED_ROLE.into(),
        content: "Stopped.".into(),
        time: at,
        placeholder: false,
        message_id: None,
        forward: None,
    });
    // The final answer: the same rule turns_with_origins applies, the last
    // assistant block that carries real text.
    let final_idx = blocks.iter().enumerate().rev().find_map(|(i, b)| match b {
        Block::Msg {
            role,
            content,
            placeholder,
            ..
        } if role == "assistant" && !*placeholder && !content.trim().is_empty() => Some(i),
        _ => None,
    });
    // The calls the reader watched in flight floor the summary (#2632): the
    // rows' tool ledger can still be behind the card at stop time.
    let mut summary = TurnSummary {
        stopped: true,
        tool_calls: live.tools.len(),
        ..Default::default()
    };
    if let (Some(started), Some(stopped_at)) = (live.started, live.stopped_at) {
        summary.duration_secs = stopped_at.duration_since(started).as_secs() as i64;
    }
    let steps = (0..blocks.len())
        .filter(|&i| !visible_when_folded(&blocks[i], final_idx, i))
        .count();
    let turn = Turn {
        header: format_turn_header(summary, steps),
        summary,
        metrics: None,
        anchor: format!(
            "user@{}",
            live.sent_at
                .map(|sent| sent.timestamp())
                .unwrap_or_default()
        ),
        blocks,
        final_idx,
        origin: None,
    };
    PendingStopped {
        session,
        question,
        answer,
        turn,
    }
}

/// Whether the ledger now holds the exchange a stop-flush parked on screen
/// (#3334). The question row proves the turn landed; the answer text must be
/// in its row too, because the answer's fill races the flush's first read
/// the same way the stop marker does. An answer the card never streamed
/// needs no proof: there is nothing to lose.
pub fn stopped_exchange_landed(rows: &[Message], question: &str, answer: &str) -> bool {
    let question = spoken::without_prefix(question).trim();
    if question.is_empty() {
        return true;
    }
    let asked = rows
        .iter()
        .any(|m| m.role == "user" && spoken::without_prefix(&m.content).trim() == question);
    if !asked {
        return false;
    }
    let answer = answer.trim();
    if answer.is_empty() {
        return true;
    }
    rows.iter()
        .any(|m| m.role == "assistant" && m.content.contains(answer))
}

/// The wait a stopped split leaf hangs on until the ledger holds its stop
/// marker (#3444).
///
/// A pane's card was cleared the moment the Cancelled arm settled it, and the
/// read that followed ran in the same frame, before the marker thread had
/// written its row. The turn then built without `summary.stopped`, its header
/// said Finished, and the stop was gone from the screen. The window has owned
/// a settle handshake since #3216; this is the pane's. It is keyed the way the
/// live card is, the question plus the second it was sent
/// ([`newest_live_turn_matches`]), so the marker is looked for under the
/// right turn and not just anywhere in the newest rows.
pub struct StoppedWait {
    /// The question the stopped turn asked, the identity key.
    pub question: String,
    /// When the card sent that question, the identity's second key.
    pub sent_at: Option<chrono::DateTime<chrono::Local>>,
    /// Whether a read already matched this question to its rows, which makes
    /// the seconds optional, exactly as for the live card.
    pub landed: bool,
    /// When the wait gives up and the rows are applied as they are.
    pub deadline: std::time::Instant,
}

/// Whether the ledger now carries the stop marker of the turn a stopped pane
/// is waiting on (#3444).
///
/// Only the newest turn whose question row is the waited one counts. The
/// marker row sits at the end of its own turn, so one found under any other
/// turn (the same text asked earlier, a turn sent after the stop) says
/// nothing about this exchange. No matching turn in the rows is not a landing
/// either: the question has not been written yet, and the marker is still
/// behind it.
pub fn stop_marker_landed(turns: &[Turn], wait: &StoppedWait) -> bool {
    turns
        .iter()
        .rev()
        .find(|turn| turn_asks(turn, &wait.question, wait.sent_at, wait.landed))
        .is_some_and(|turn| turn.summary.stopped)
}

/// Whether a built turn is the rows' own copy of the parked exchange: the
/// question is the identity, the same seam `newest_live_turn_matches` reads.
fn pending_turn_matches(turn: &Turn, question: &str) -> bool {
    match turn.blocks.first() {
        Some(Block::Msg { role, content, .. }) => {
            role == "user" && spoken::without_prefix(content).trim() == question.trim()
        }
        _ => false,
    }
}

/// The rows' partial copy of a parked exchange steps aside the same frame
/// the stopgap parks (#3334). The flushes call this right after the capture,
/// because between then and the settle read the exchange would draw twice:
/// the rows copy lacks the verdict and the notices the card carried.
pub(crate) fn strip_pending_turn(turns: &mut Vec<Turn>, question: &str) {
    turns.retain(|turn| !pending_turn_matches(turn, question));
}

/// Run the stopgap guard over a freshly built turn list (#3334). Called by
/// every reload apply: window and pane alike.
///
/// A stopgap parked for another conversation is left alone, so a switch away
/// keeps it and a switch back re-checks it. A read that returns the question
/// and the answer text retires the stopgap: the rows draw the exchange from
/// here on. A read that returns a partial copy (the question row landed, the
/// answer's fill is still in flight) keeps the stopgap AND steps the rows'
/// copy aside, or the question would draw twice.
pub fn apply_pending_stopped(
    turns: &mut Vec<Turn>,
    pending: &mut Option<PendingStopped>,
    session: Option<uuid::Uuid>,
    rows: &[Message],
) {
    let Some(p) = pending.as_ref() else {
        return;
    };
    if session != Some(p.session) {
        return;
    }
    if stopped_exchange_landed(rows, &p.question, &p.answer) {
        *pending = None;
        return;
    }
    turns.retain(|turn| !pending_turn_matches(turn, &p.question));
}

/// Whether one block still renders while its turn is folded. Mirrors
/// `tui::render::chat::visible_when_folded`: the question, errors, harness
/// status and the final answer stay; thinking, tool ledgers and intermediate
/// narration fold away.
pub fn visible_when_folded(block: &Block, final_idx: Option<usize>, idx: usize) -> bool {
    match block {
        Block::Msg {
            role,
            content,
            placeholder,
            ..
        } => match role.as_str() {
            // Harness status sits with errors: a model switch, a retry or a
            // phantom warning must never be hidden behind a fold (#786).
            "user" | "error" | "system" | "history_marker" | "tool" => true,
            "assistant" => {
                (!*placeholder && Some(idx) == final_idx) || is_deliverable_report(content)
            }
            _ => true,
        },
        Block::Thinking { .. } | Block::Tools { .. } => false,
        Block::CompletedPlan { .. } | Block::Marker { .. } => true,
    }
}

/// Split a text region into thinking / narration / answer segments, the same
/// walk `push_segments` does in the TUI.
fn push_text(blocks: &mut Vec<Block>, region: &str) {
    let segments = split_segments(region);
    for (i, seg) in segments.iter().enumerate() {
        match seg {
            Segment::Text(t) => {
                if is_intermediate(&segments, i) {
                    if !t.trim().is_empty() {
                        blocks.push(Block::Thinking {
                            content: t.to_string(),
                        });
                    }
                } else {
                    blocks.push(Block::Msg {
                        role: "assistant".into(),
                        content: t.to_string(),
                        time: String::new(),
                        placeholder: false,
                        message_id: None,
                        forward: None,
                    });
                }
            }
            Segment::Reasoning(r) => blocks.push(Block::Thinking { content: r.clone() }),
            reasoning_split::Segment::Blocked(b) => blocks.push(Block::Thinking {
                content: format!("{}\n\n{}", reasoning_split::BLOCKED_LABEL, b),
            }),
        }
    }
}

/// Ledger body to calls: v2 carries JSON with status, v1 is descriptions.
fn parse_calls(body: &str, is_v2: bool) -> Vec<ToolCall> {
    if is_v2 {
        serde_json::from_str::<Vec<serde_json::Value>>(body)
            .unwrap_or_default()
            .into_iter()
            .map(|entry| ToolCall {
                name: String::new(),
                description: entry["d"].as_str().unwrap_or("?").to_string(),
                success: entry["s"].as_bool().unwrap_or(true),
                done: true,
                task_id: None,
            })
            .collect()
    } else {
        body.split(" | ")
            .map(|d| ToolCall {
                name: String::new(),
                description: d.to_string(),
                success: true,
                done: true,
                task_id: None,
            })
            .collect()
    }
}

fn stamp(m: &Message) -> String {
    m.created_at
        .with_timezone(&chrono::Local)
        .format("%m-%d %H:%M:%S")
        .to_string()
}

/// Role accent: the same three-colour grammar the dashboard bars use.
fn role_color(role: &str) -> u32 {
    match role {
        "user" => palette::current().blue,
        "assistant" => palette::current().green,
        "system" | "tool" => palette::current().warn,
        _ => palette::current().text_muted,
    }
}

/// Mix two packed RGB colors without introducing a theme-specific literal.
/// The panel supplies the base tone and the role accent supplies a small tint.
fn mix_rgb(base: u32, tint: u32, percent: u32) -> u32 {
    let percent = percent.min(100);
    let channel = |shift: u32| {
        let base = (base >> shift) & 0xff;
        let tint = (tint >> shift) & 0xff;
        (base * (100 - percent) + tint * percent) / 100
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

fn palette_is_dark(color: u32) -> bool {
    let r = (color >> 16) & 0xff;
    let g = (color >> 8) & 0xff;
    let b = color & 0xff;
    (r * 299 + g * 587 + b * 114) / 1000 < 128
}

/// The user bubble is one small neutral step off the history canvas: a touch
/// lighter on dark themes, a touch darker on light ones. No role colour is
/// mixed in, so the bubble reads as depth and never competes with the text
/// (#2570).
fn message_surface_for(palette: &palette::Palette, role: &str) -> u32 {
    if role != "user" {
        return palette.bg;
    }
    let step = 6;
    if palette_is_dark(palette.bg) {
        mix_rgb(palette.bg, 0xff_ff_ff, step)
    } else {
        mix_rgb(palette.bg, 0x00_00_00, step)
    }
}

fn message_surface(role: &str) -> u32 {
    message_surface_for(&palette::current(), role)
}

/// The fill a message card paints, for the strips that share its column
/// (#3114).
///
/// Only the user's bubble carries a surface: the assistant's words sit on the
/// history's own fill. So there is one message tone in the window, and the
/// cards that stand in the conversation's column (the suggested options, the
/// plan waiting on approval, the checklist once it runs, the finished plan in
/// the transcript) read it from here instead of picking their own tone off the
/// raised panel. Two tones that close together read as two families of card,
/// and the owner saw exactly that: the plan card "looks very much mixed with
/// the background" while the bubbles beside it did not.
pub(crate) fn message_card_surface() -> u32 {
    message_surface("user")
}

fn body_style(size: f32) -> TextStyle {
    TextStyle {
        font_family: crate::fonts::current_ui().into(),
        color: rgb(palette::current().text).into(),
        font_size: AbsoluteLength::Pixels(px(size)),
        ..Default::default()
    }
}

/// A small line of text in a fixed colour, for the rows that are not messages:
/// tool calls, the completed plan card, the live card's ledger.
pub(crate) fn small_style(size: f32, color: u32) -> TextStyle {
    TextStyle {
        font_family: crate::fonts::current_ui().into(),
        color: rgb(color).into(),
        font_size: AbsoluteLength::Pixels(px(size)),
        ..Default::default()
    }
}

/// The same small line, bold: for the row that leads a card, where the weight
/// carries the hierarchy the colour alone lost (#3193).
pub(crate) fn small_bold_style(size: f32, color: u32) -> TextStyle {
    TextStyle {
        font_family: crate::fonts::current_ui().into(),
        color: rgb(color).into(),
        font_size: AbsoluteLength::Pixels(px(size)),
        font_weight: gpui::FontWeight::BOLD,
        ..Default::default()
    }
}

fn mono_style(size: f32) -> TextStyle {
    TextStyle {
        // The mono walk, not a fixed name (#2786): `Menlo` ships on macOS
        // only, and the platform resolves an unknown family through a chain
        // whose entries are proportional, so a code block used to lose column
        // alignment on Windows and Linux.
        font_family: crate::fonts::current_mono().into(),
        color: rgb(palette::current().text_normal).into(),
        font_size: AbsoluteLength::Pixels(px(size)),
        ..Default::default()
    }
}

/// How a markdown block is drawn: the body size, and the ink it starts from.
///
/// The size is the body's; headings and fences are derived from it, so one
/// number keeps a whole block in proportion. The ink matters because a
/// reasoning block is muted and a quote is muted while an answer is not, and
/// the parse itself is the same in all three cases.
#[derive(Clone, Copy)]
struct MdLook {
    base: f32,
    color: u32,
    italic: bool,
}

impl MdLook {
    /// Body ink at `base` size.
    fn body(base: f32) -> Self {
        Self {
            base,
            color: palette::current().text,
            italic: false,
        }
    }

    /// Muted ink at `base` size: quoted context.
    fn muted(base: f32) -> Self {
        Self {
            base,
            color: palette::current().text_muted,
            italic: false,
        }
    }

    /// Muted and italic: a reasoning block, where the slant is what tells the
    /// reader this is the model thinking rather than something it said
    /// (#2639, #2640).
    fn thinking(base: f32) -> Self {
        Self {
            base,
            color: palette::current().text_muted,
            italic: true,
        }
    }
}

/// A code fence sits one step under the body it belongs to: 12px in a 13px
/// answer, 14px in a 16px user row, never smaller than 10px.
fn mono_size_for(base: f32) -> f32 {
    (base - 1.0).max(10.0)
}

/// Heading size ladder (#2521), relative to the row's own body size: h1 is
/// base+7, h2 base+4, h3+ base+2, and body is the base. At the 13px answer
/// base that is 20/17/15/13, and a 16px user row keeps the same steps above
/// its own text instead of dropping to the answer's scale.
fn heading_size(level: u8, base: f32) -> f32 {
    base + match level {
        1 => 7.0,
        2 => 4.0,
        3..=6 => 2.0,
        _ => 0.0,
    }
}

/// Headings carry more weight than the 13px regular body text.
fn heading_weight(level: u8) -> gpui::FontWeight {
    match level {
        1..=2 => gpui::FontWeight::BOLD,
        3..=6 => gpui::FontWeight::MEDIUM,
        _ => gpui::FontWeight::NORMAL,
    }
}

/// One styled markdown line; indent in list/quote depth steps.
fn md_line(l: &markdown::MdLine, look: MdLook, selection: Option<&SelectionContext>) -> Div {
    // A thematic break is a divider, not text: a hairline takes the width the
    // pane gives it, where a run of box characters stopped wherever the string
    // ended.
    if l.rule {
        return div()
            .pl(rems(f32::from(l.indent) * 0.9))
            .my(px(RHYTHM_BLOCK_MARGIN))
            .w_full()
            .h(px(1.0))
            .bg(rgb(palette::current().track));
    }
    let size = heading_size(l.heading_level, look.base);
    let mut style = small_style(size, look.color);
    if look.italic {
        // gpui's `TextStyle` carries the style itself, not an `Option`.
        style.font_style = gpui::FontStyle::Italic;
    }
    style.font_weight = heading_weight(l.heading_level);
    let text = inline_crabs(
        l.text.clone(),
        style,
        markdown::resolve_highlights(&l.highlights, &palette::current()),
        &l.links,
        selection,
    );
    let base = div().w_full().min_w_0().pl(rems(f32::from(l.indent) * 0.9));
    if l.heading {
        base.mt(px(RHYTHM_HEADING_ABOVE))
            .mb(px(RHYTHM_HEADING_BELOW))
            .child(text)
    } else {
        base.child(text)
    }
}

/// One table cell. Every cell is `flex_1` with `min_w_0`, so the grid takes
/// the width the window actually has and the columns share it: a wide window
/// gets wide columns, a narrow one wraps the text instead of clipping it.
fn table_cell(cell: &markdown::MdCell, header: bool, selection: Option<&SelectionContext>) -> Div {
    let style = TextStyle {
        font_family: crate::fonts::current_ui().into(),
        color: rgb(if header {
            palette::current().text_strong
        } else {
            palette::current().text_normal
        })
        .into(),
        font_size: AbsoluteLength::Pixels(px(13.0)),
        ..Default::default()
    };
    let text = selectable_styled_text(
        cell.text.clone(),
        style,
        markdown::resolve_highlights(&cell.highlights, &palette::current()),
        &cell.links,
        selection,
    );
    // The delimiter row decides where a column sits: `|---:|` is a number
    // column and reads right-aligned, which the parser used to discard.
    let align = match cell.align {
        markdown::MdAlign::Left => gpui::TextAlign::Left,
        markdown::MdAlign::Center => gpui::TextAlign::Center,
        markdown::MdAlign::Right => gpui::TextAlign::Right,
    };
    div()
        .flex_1()
        .min_w_0()
        .px(px(RHYTHM_CELL_PAD_X))
        .py(px(RHYTHM_CELL_PAD_Y))
        .text_align(align)
        .child(text)
}

/// The topic a run of rows belongs to, drawn above the first turn of that
/// topic in a merged `All` view (#2762): the name, then a hairline out to the
/// edge. `rule` is false only at the very top of the transcript, where nothing
/// sits above the label to be separated from.
fn origin_divider(label: &str, rule: bool) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .min_w_0()
        .pt(px(10.0))
        .pb(px(2.0));
    if rule {
        row = row.border_t_1().border_color(rgb(palette::current().track));
    }
    row.child(
        div()
            .text_xs()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(rgb(palette::current().text_muted))
            .flex_shrink_0()
            .child(SharedString::from(label.to_string())),
    )
    .child(table_rule().flex_1())
}

/// A rule between two rows, drawn as its own element so no table depends on
/// border-side helpers the way the TUI's box drawing does not either.
fn table_rule() -> Div {
    div()
        .h(px(1.0))
        .w_full()
        .flex_none()
        .bg(rgb(palette::current().track))
}

/// A markdown table as a real grid: header band, a rule under it, then one
/// flex row per record with the same column count. This is the shape the TUI
/// draws in box characters; the GUI draws it in panels.
fn md_table(t: &markdown::MdTable, selection: Option<&SelectionContext>) -> Div {
    let cols = t.columns().max(1);
    let empty = markdown::MdCell {
        text: String::new(),
        highlights: Vec::new(),
        links: Vec::new(),
        align: markdown::MdAlign::Left,
    };
    let mut grid = div()
        .flex()
        .flex_col()
        .w_full()
        .border_1()
        .border_color(rgb(palette::current().track))
        .rounded(px(CARD_RADIUS))
        .overflow_hidden()
        .mt(px(RHYTHM_BLOCK_MARGIN))
        .mb(px(RHYTHM_BLOCK_MARGIN));

    let mut head = div()
        .flex()
        .flex_row()
        .items_start()
        .w_full()
        // Match the table's own top corners exactly. A smaller inner radius
        // leaves a visible step between the header band and the card edge.
        .rounded_tl(px(CARD_RADIUS))
        .rounded_tr(px(CARD_RADIUS))
        .bg(glass_fill(palette::current().panel_hi));
    for i in 0..cols {
        head = head.child(table_cell(
            t.header.get(i).unwrap_or(&empty),
            true,
            selection,
        ));
    }
    grid = grid.child(head).child(table_rule());

    for (n, row) in t.rows.iter().enumerate() {
        if n > 0 {
            grid = grid.child(table_rule());
        }
        let mut line = div().flex().flex_row().items_start().w_full();
        for i in 0..cols {
            line = line.child(table_cell(row.get(i).unwrap_or(&empty), false, selection));
        }
        grid = grid.child(line);
    }
    grid
}

/// Vertical rhythm ladder (#2519): one table for every block gap so the
/// chat reads as typeset content instead of a text dump. Base gap for
/// paragraphs and list lines; headings and big blocks (tables, code fences)
/// carry real margins above and below; table cells breathe inside the grid.
const RHYTHM_BASE_GAP: f32 = 4.0;
const RHYTHM_HEADING_ABOVE: f32 = 12.0;
const RHYTHM_HEADING_BELOW: f32 = 4.0;
const RHYTHM_BLOCK_MARGIN: f32 = 10.0;
const RHYTHM_CELL_PAD_X: f32 = 16.0;
/// The tallest a rendered mermaid diagram draws in a document (#3266). Wider
/// diagrams scale down through `object_fit`, the same containment a photo
/// row gets; a taller ceiling is why the [svg] escape hatch exists.
const MERMAID_MAX_HEIGHT: f32 = 480.0;
const RHYTHM_CELL_PAD_Y: f32 = 6.0;

/// Message text sits inside the rounded surface, never on its curved edge.
///
/// The composer's take preview reads them too (#3114): a recorded clip and the
/// words the recogniser heard are the same card whether they are still a draft
/// or already a message, so the inset they put their words at is one number
/// rather than two that drift apart.
pub(crate) const MESSAGE_PAD_X: f32 = 16.0;
pub(crate) const MESSAGE_PAD_Y: f32 = 12.0;

/// The conversation's left column, in rem steps (#3114).
///
/// Every row that carries words in this window starts here: a message's text
/// (the transcript's half-rem gutter plus the bubble's 16), the field the
/// reader types in, its paperclip and mic, the task strip above it, the key
/// hints under it and the footer under those. It is one number because it
/// drifted five times when it was five arithmetic guesses: `p_3` at 12, then
/// 16, then a gutter that the flat footer took away without telling the rows
/// that had shared it.
///
/// It is rem, not pixels, because the gutter it is built from is a rem step:
/// the whole column has to scale with the reader's zoom, or the composer would
/// hold still while the conversation moved under it.
pub(crate) const CONVERSATION_INSET_REM: f32 = 1.5;

/// The padding a hover pill adds inside a row, in rem steps (#3114).
///
/// The task strip and the footer are both rows of clickable labels: the label
/// sits on the conversation's column, and the clickable box reaches the row's
/// own padding. So the row pads `CONVERSATION_INSET_REM - HOVER_PILL_INSET_REM`
/// and each label pads `HOVER_PILL_INSET_REM`.
pub(crate) const HOVER_PILL_INSET_REM: f32 = 0.25;

/// The conversation's column, resolved for a style call (#3114).
///
/// The constants above are the numbers; these are how a call site reads them.
/// `.px(rems(a - b))` written out at every row was the same subtraction in six
/// places, and a reader checking whether two rows line up had to do arithmetic
/// across two files to answer.
///
/// They return `Rems` and not `Pixels` on purpose: the conversion happens where
/// the style is resolved, so a zoom change moves the row with the text instead
/// of freezing it at whatever the rem was when the view was built.
pub(crate) fn conversation_inset() -> Rems {
    rems(CONVERSATION_INSET_REM)
}

/// The padding a hover pill adds inside such a row (#3114).
pub(crate) fn hover_pill_inset() -> Rems {
    rems(HOVER_PILL_INSET_REM)
}

/// The column inside a card that already sits on the conversation's gutter
/// (#3114).
///
/// A card of the session's own size (the plan, the queue, the composer) is
/// placed by `session_row`, which spends half a rem on each side to put the
/// card's edge where a message's edge is. Its words still have to reach the
/// same column as a message's words, so a row inside such a card pads the
/// conversation's inset LESS that half rem. Read as a pixel count the two
/// disagree the moment the reader zooms, which is why the subtraction is here
/// and in rem steps.
pub(crate) const CARD_INSET_REM: f32 = CONVERSATION_INSET_REM - 0.5;

/// The card's column, resolved for a style call (#3114).
pub(crate) fn card_inset() -> Rems {
    rems(CARD_INSET_REM)
}

/// The inset of a label row inside such a card (#3114): the card's column less
/// the pill's own padding, so the label's glyph lands on the column and its
/// clickable box reaches the card's edge step.
pub(crate) fn card_row_inset() -> Rems {
    rems(CARD_INSET_REM - HOVER_PILL_INSET_REM)
}

/// The shortest the conversation is ever allowed to be (#2980).
///
/// Every strip between the transcript and the input takes its own height: the
/// plan card, the queue, the follow-up offers and a detached task. They were
/// all `flex_none`, so when they added up to more than the window the only
/// shrinkable row in the column, this one, gave up every pixel it had. A
/// transcript of zero height is a chat that reads as a blank rectangle with a
/// composer under it, which is what the owner photographed. The floor keeps
/// the conversation on screen and makes the strips above it take the squeeze
/// instead, where the box that holds them clips what does not fit.
pub(crate) const TRANSCRIPT_MIN_H: f32 = 96.0;

/// The width a row may occupy inside a column of `content_width` (#2979).
///
/// The whole column. Rows used to stop at two thirds of it (#2969), and in a
/// single pane that cap measured the bubble against a width the row never had:
/// the column collapsed to a few pixels, the text wrapped one glyph per line,
/// and the rest of the pane sat empty underneath it. The same row in a split
/// took no cap and drew correctly (#2978), which is what named the cap as the
/// fault rather than the fix. There is one rule now, single pane and split
/// alike, and it is the box the row is painted into.
fn message_max_width(content_width: f32) -> f32 {
    content_width.max(0.0)
}

/// The message surface carries a tighter corner than the cards around it, so a
/// column of chat reads as conversation and not as a stack of panels. This
/// token belongs to the message bubble alone and never reaches `CARD_RADIUS`
/// or `SEEKER_RADIUS` (#2571).
/// A forwarded copy gets a bar, not a bubble (#2608): the bar is what tells a
/// reader at a glance that this text came from somewhere else, and 3px is thin
/// enough to sit inside the row without pushing the text off its rhythm.
const FORWARD_BAR_WIDTH: f32 = 3.0;
/// The gap between that bar and the forwarded text.
const FORWARD_BAR_GAP: f32 = 12.0;
/// The curve the message bubbles, the session surface and the composer all
/// share (#3110).
///
/// It is the chat history's own radius, not `CARD_RADIUS`: the session
/// background is the box the bubbles live in, so it has to carry the same
/// curve they do or the two read as separate objects at the corners. The
/// session surface in `dashboard_render` reads this same constant.
pub(crate) const MESSAGE_RADIUS: f32 = 12.0;
const USER_TEXT_SIZE: f32 = 16.0;
/// The answer's body size. Public so the strips that stand in the same column
/// can match it: an offer the user picks should not read smaller than the
/// answer it follows (#3124).
pub(crate) const PLAIN_TEXT_SIZE: f32 = 13.0;
/// Tool calls and card lines: the `text_xs` size the pane draws them at, so a
/// selectable segment measures exactly the box it paints in.
pub(crate) const SMALL_TEXT_SIZE: f32 = 12.0;

/// How many distinct markdown sources the cache holds before the oldest are
/// dropped (#2688).
const MD_CACHE_ENTRIES: usize = 512;

/// The source bytes the cache may hold. Parsed blocks cost more than the
/// source, so this is a budget on the input, not the resident set.
const MD_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Parsed markdown per source string (#2688).
///
/// The transcript rebuilds every row of every pane on each frame, and the
/// running spinner notifies the whole window twenty times a second. Parsing
/// was the expensive half of that: a 4 MB session re-ran `markdown::blocks`
/// over every visible answer at frame rate. Parsing depends on the source
/// text alone, so the parse is cached and only the cheap element tree is
/// rebuilt per frame.
#[derive(Default)]
struct MdCache {
    by_key: HashMap<(u64, usize, u8), Rc<Vec<markdown::MdBlock>>>,
    /// Insertion order, oldest first, for eviction.
    order: VecDeque<(u64, usize, u8)>,
    /// Source bytes currently held, for the byte budget.
    bytes: usize,
}

impl MdCache {
    fn get(&mut self, key: (u64, usize, u8)) -> Option<Rc<Vec<markdown::MdBlock>>> {
        self.by_key.get(&key).cloned()
    }

    fn insert(&mut self, key: (u64, usize, u8), blocks: Rc<Vec<markdown::MdBlock>>) {
        let weight = key.1;
        if self.by_key.insert(key, blocks).is_none() {
            self.order.push_back(key);
            self.bytes += weight;
        }
        while (self.order.len() > MD_CACHE_ENTRIES || self.bytes > MD_CACHE_BYTES)
            && self.order.len() > 1
        {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if self.by_key.remove(&old).is_some() {
                self.bytes = self.bytes.saturating_sub(old.1);
            }
        }
    }
}

thread_local! {
    static MD_CACHE: RefCell<MdCache> = RefCell::new(MdCache::default());
}

/// The parsed blocks for `src`, from the cache when this source was already
/// parsed (#2688). Keyed on a hash of the whole string plus its length, so a
/// different answer never reads another one's parse.
fn md_blocks(src: &str, flow: markdown::MdFlow) -> Rc<Vec<markdown::MdBlock>> {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    src.hash(&mut hasher);
    let key = (hasher.finish(), src.len(), flow as u8);
    if let Some(hit) = MD_CACHE.with(|c| c.borrow_mut().get(key)) {
        return hit;
    }
    let parsed = Rc::new(markdown::blocks_flow(src, flow));
    MD_CACHE.with(|c| c.borrow_mut().insert(key, parsed.clone()));
    parsed
}

/// Assistant content as markdown. Consecutive fence lines group under one
/// padded mono container so a code block reads as one shape, while a table
/// block keeps its grid instead of being flattened into text rows.
fn md_block(
    src: &str,
    look: MdLook,
    flow: markdown::MdFlow,
    selection: Option<&SelectionContext>,
) -> Div {
    let parsed = md_blocks(src, flow);
    md_parsed_blocks(parsed.as_slice(), look, selection, false)
}

/// Paint blocks that were already parsed, so document previews never parse on
/// the UI thread. Transcript rows still use their source-keyed cache above.
fn md_parsed_blocks(
    blocks: &[markdown::MdBlock],
    look: MdLook,
    selection: Option<&SelectionContext>,
    render_diagrams: bool,
) -> Div {
    let mut out = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .gap(px(RHYTHM_BASE_GAP));
    let mut i = 0;
    while i < blocks.len() {
        match &blocks[i] {
            markdown::MdBlock::Table(table) => {
                out = out.child(md_table(table, selection));
                i += 1;
            }
            markdown::MdBlock::Diagram { source } if render_diagrams => {
                out = out.child(mermaid_diagram_block(source, look, selection));
                i += 1;
            }
            // The chat path keeps the fence as source: a message row does
            // not fetch, so a diagram there stays the text the author typed
            // (#3266). Document surfaces pass `render_diagrams: true`.
            markdown::MdBlock::Diagram { source } => {
                out = out.child(mermaid_source_block(source, look, None));
                i += 1;
            }
            markdown::MdBlock::Line(line) if line.mono => {
                let mut code = div()
                    .flex()
                    .flex_col()
                    .bg(rgb(palette::current().panel_hi))
                    .rounded_sm()
                    .p_2()
                    .mt(px(RHYTHM_BLOCK_MARGIN))
                    .mb(px(RHYTHM_BLOCK_MARGIN))
                    .gap_0p5();
                while i < blocks.len() {
                    match &blocks[i] {
                        markdown::MdBlock::Line(l) if l.mono => {
                            code = code.child(selectable_styled_text(
                                l.text.clone(),
                                mono_style(mono_size_for(look.base)),
                                markdown::resolve_highlights(&l.highlights, &palette::current()),
                                &[],
                                selection,
                            ));
                            i += 1;
                        }
                        _ => break,
                    }
                }
                out = out.child(code);
            }
            markdown::MdBlock::Line(line) => {
                out = out.child(md_line(line, look, selection));
                i += 1;
            }
        }
    }
    out
}

/// The document preview uses the same Markdown and table layout as a reply,
/// with the larger reading size already proven in user messages. It has no
/// transcript selection or per-message cache.
pub(super) fn document_blocks(blocks: &[markdown::MdBlock]) -> Div {
    md_parsed_blocks(blocks, MdLook::body(USER_TEXT_SIZE), None, true)
}

/// The diagram, once its SVG is in the cache; the source and a note while it
/// is in flight or failed (#3266). The fetch itself is kicked by the
/// dashboard's poll tick (and only for the open document), never here: this
/// runs on the UI thread every repaint, and a paint path that spawns work
/// would queue a fetch per frame.
fn mermaid_diagram_block(source: &str, look: MdLook, selection: Option<&SelectionContext>) -> Div {
    match opencrabs::mermaid::cache_get(source) {
        Some(opencrabs::mermaid::MermaidOutcome::Svg(bytes)) => {
            let image = Image::from_bytes(ImageFormat::Svg, bytes);
            div()
                .flex()
                .w_full()
                .justify_center()
                .mt(px(RHYTHM_BLOCK_MARGIN))
                .mb(px(RHYTHM_BLOCK_MARGIN))
                .child(
                    img(std::sync::Arc::new(image))
                        .max_w_full()
                        .max_h(px(MERMAID_MAX_HEIGHT))
                        .object_fit(ObjectFit::Contain),
                )
        }
        Some(opencrabs::mermaid::MermaidOutcome::ParseError(note)) => {
            // A deterministic rejection of this exact source: the diagram is
            // the problem, so the note names it and the source follows for
            // fixing. No [svg] link, because the renderer produced nothing
            // for this input and the link would be dead (#189's reasoning).
            let mut block = mermaid_source_block(source, look, selection);
            block = block.child(selectable_styled_text(
                format!("Mermaid could not parse this diagram: {note}"),
                TextStyle {
                    color: rgb(palette::current().warn).into(),
                    font_size: AbsoluteLength::Pixels(px(mono_size_for(look.base))),
                    ..mono_style(mono_size_for(look.base))
                },
                Vec::new(),
                &[],
                None,
            ));
            block
        }
        other @ (Some(opencrabs::mermaid::MermaidOutcome::Transport(_)) | None) => {
            // Transport (or still in flight): nothing here says the diagram
            // is wrong, so the source stays and the note says what happened.
            // A failed render gets the [svg] escape hatch (#189), a link to
            // the vector render the browser can open even when the inline
            // fetch did not answer.
            let note = match other {
                Some(opencrabs::mermaid::MermaidOutcome::Transport(note)) => note,
                _ => "Rendering diagram...".to_string(),
            };
            let mut block = mermaid_source_block(source, look, selection);
            block = block.child(selectable_styled_text(
                note,
                TextStyle {
                    color: rgb(palette::current().text_muted).into(),
                    font_size: AbsoluteLength::Pixels(px(mono_size_for(look.base))),
                    ..mono_style(mono_size_for(look.base))
                },
                Vec::new(),
                &[],
                None,
            ));
            block.child(mermaid_svg_link(source))
        }
    }
}

/// The diagram's source in the same mono container a code fence draws, plus
/// an optional dim status line above it.
fn mermaid_source_block(source: &str, look: MdLook, selection: Option<&SelectionContext>) -> Div {
    let mut block = div()
        .flex()
        .flex_col()
        .bg(rgb(palette::current().panel_hi))
        .rounded_sm()
        .p_2()
        .mt(px(RHYTHM_BLOCK_MARGIN))
        .mb(px(RHYTHM_BLOCK_MARGIN))
        .gap_0p5();
    for line in source.lines() {
        if line.trim().is_empty() {
            continue;
        }
        block = block.child(selectable_styled_text(
            line.to_string(),
            mono_style(mono_size_for(look.base)),
            markdown::resolve_highlights(&[], &palette::current()),
            &[],
            selection,
        ));
    }
    block
}

/// The `[svg]` escape hatch: a link-styled line whose whole text is one link
/// to the vector render, carried by the same mechanism a markdown link uses,
/// so a click opens it through the existing URL path.
fn mermaid_svg_link(source: &str) -> Div {
    let text = "[svg]".to_string();
    let dest = opencrabs::mermaid::svg_url(source);
    let size = mono_size_for(MdLook::body(USER_TEXT_SIZE).base);
    selectable_styled_text(
        text.clone(),
        TextStyle {
            color: rgb(palette::current().blue).into(),
            font_size: AbsoluteLength::Pixels(px(size)),
            ..mono_style(size)
        },
        Vec::new(),
        &[(0..text.len(), dest)],
        None,
    )
}

/// One stored row as the human-readable text a reply quotes (#2868).
///
/// Reuse the transcript parser instead of reading raw storage: assistant rows
/// keep reasoning and tool ledgers beside their answer, and those internal
/// markers must not become the composer's preview or the reply's blockquote.
fn reply_text(row: &Message) -> String {
    row_blocks(row, None)
        .into_iter()
        .filter_map(|block| match block {
            Block::Msg { role, content, .. } => Some(visible_text(&role, &content)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The visible text of one row's content: what the row paints, with the
/// source markdown flattened away.
///
/// One rule for the copy path, the reply preview and the quote block. Before
/// this, a quoted answer carried its `##` and its backticks into the composer
/// chip and the quote, because the quote read stored bytes while the row
/// painted a parse.
fn visible_text(role: &str, content: &str) -> String {
    let text = strip_markers(content);
    match role {
        "assistant" => markdown_copy_text(&text, markdown::MdFlow::Prose),
        "user" => markdown_copy_text(&text, markdown::MdFlow::Verbatim),
        _ => text.into_owned(),
    }
}

/// The first visible line of a reply, capped for the composer's chip (#2868).
pub fn reply_preview(row: &Message) -> String {
    reply_text(row)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .chars()
        .take(120)
        .collect()
}

/// The rows a reply quotes, as a blockquote the message text carries (#2827).
///
/// The quote lives in the text itself rather than in a column of its own: it is
/// what the model reads and what the row keeps, and a forward of that row
/// carries the quote with it without either path learning a new field.
pub fn quote_prefix(rows: &[Message]) -> String {
    let mut out = String::new();
    for row in rows {
        let text = reply_text(row);
        if text.trim().is_empty() {
            continue;
        }
        for line in text.trim_end().split('\n') {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Split a message into the blockquote it opens with and the reply under it
/// (#2827). A row that does not open with one comes back whole, so every row
/// written before the quote existed reads exactly as it did.
fn split_quote(text: &str) -> (Vec<&str>, &str) {
    let mut quoted: Vec<&str> = Vec::new();
    let mut rest = 0usize;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches('\n').trim_end_matches('\r');
        if let Some(quote) = body.strip_prefix("> ") {
            quoted.push(quote);
        } else if body == ">" {
            quoted.push("");
        } else if quoted.is_empty() {
            return (Vec::new(), text);
        } else {
            break;
        }
        rest += line.len();
    }
    // `rest` sums the byte lengths of the lines `split_inclusive` just handed
    // out, so it always lands on a char boundary. `get` states that without
    // giving the compiler a range index to worry about.
    (
        quoted,
        text.get(rest..)
            .unwrap_or_default()
            .trim_start_matches('\n'),
    )
}

/// The quoted block above a reply (#2827): a bar down the left edge and the
/// picked rows in a quieter size, so what was answered reads as context and not
/// as something the user just said.
///
/// It paints through `md_block` like every other prose surface. The quote's
/// own text is already flattened by `quote_prefix`, so this is the same text
/// the reader saw, at the muted look, with `Verbatim` keeping each quoted line
/// on its own line. Painting it as one bare `div` per line left shortcodes
/// unrendered and made the quote the one surface that could not be selected
/// line by line.
fn quote_block(lines: &[&str], selection: Option<&SelectionContext>) -> Div {
    let palette = palette::current();
    let body = lines.join("\n");
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .w_full()
        .pl(px(8.0))
        .border_l_2()
        .border_color(rgb(palette.text_faint))
        .child(md_block(
            &body,
            MdLook::muted(SMALL_TEXT_SIZE),
            markdown::MdFlow::Verbatim,
            selection,
        ))
}

/// The rows that are notices rather than prose: errors, the stopped marker,
/// system lines and model changes. They stay plain because they are one-line
/// status text with no markdown in them, and a stray `*` in an error message
/// should not start an italic run. User content is NOT plain any more: it goes
/// through `md_block` like an answer, at its own size and with `Verbatim`
/// line breaks. A line whose shortcodes name the crab pack still draws those
/// pictures (#2771), so a user who picks an emoji from the composer sees the
/// emoji, not its name.
fn plain_block(content: &str, size: f32, selection: Option<&SelectionContext>) -> Div {
    let mut lines = div().flex().flex_col().w_full().min_w_0().gap_0p5();
    for line in content.split('\n') {
        let style = body_style(size);
        lines = lines.child(inline_crabs(
            line.to_string(),
            style,
            Vec::new(),
            &[],
            selection,
        ));
    }
    lines
}

/// An inline crab is a touch larger than the body text it sits in, so it reads
/// as an emoji rather than a character glued into the line (#2771).
const CRAB_INLINE_SIZE: f32 = 1.1;

/// The crab a line of text draws at: the size of that line's own glyphs, a
/// little taller, so a heading keeps its scale.
fn inline_crab_size(style: &TextStyle) -> f32 {
    // The picture is laid out in rems, so a pixel size is converted at the
    // 16px base and a rem size is already in the unit the picture wants.
    match style.font_size {
        AbsoluteLength::Pixels(pixels) => (f32::from(pixels) * 1.15 / 16.0).max(CRAB_INLINE_SIZE),
        AbsoluteLength::Rems(rems) => (rems.0 * 1.15).max(CRAB_INLINE_SIZE),
    }
}

/// Draw one line of text, with the shortcodes that name a crab pack emoji
/// standing in as pictures (#2771).
///
/// A line with no token takes the plain `StyledText` path untouched, so nothing
/// about an ordinary row changes. A line that does carry tokens is laid out as
/// a wrapping flex row: a run of words is one text segment, and a token is the
/// pack's picture sitting in the text flow. Code fences and table cells keep
/// calling `selectable_styled_text` directly: a shortcode inside a fence is
/// source, not an emoji.
///
/// Every segment declares the length the whole line would have given it, never
/// its own byte count, because `SelectionContext` separates its segments with
/// one byte each: splitting a line into three pieces would otherwise move every
/// later offset down by two and drag-select would copy the wrong characters.
fn inline_crabs(
    text: String,
    style: TextStyle,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: &[(Range<usize>, String)],
    selection: Option<&SelectionContext>,
) -> Div {
    let Some(pieces) = topic_icons::inline_pieces(&text) else {
        return selectable_styled_text(text, style, highlights, links, selection);
    };
    // The row takes the width its parent gave it, so the wrap below has a
    // width to wrap at. Without `w_full` a flex row measures its children
    // against an indefinite width, and every chunk collapses to one character
    // wide and stacks the whole line into a vertical column (#2794).
    let mut row = div().flex().flex_wrap().items_center().w_full().min_w_0();
    let crab_size = inline_crab_size(&style);
    for piece in pieces {
        if let Some(bytes) = piece.crab {
            // A picture is not a segment: the run ahead of it already claims
            // the token's bytes, and one extra separator here would shift
            // every offset after the picture.
            row = row.child(topic_icons::picture(bytes, crab_size));
            continue;
        }
        if piece.range.is_empty() {
            // The spacer draws nothing: it only carries the bytes the pictures
            // ahead of the first word took.
            if let Some(context) = selection {
                context.begin_segment(piece.accounted);
            }
            continue;
        }
        let chunks = inline_chunks(&text, piece.range.clone(), piece.accounted);
        for (range, length) in chunks {
            let covered = local_highlights(&highlights, &range);
            let chunk_links = local_links(links, &range);
            let chunk = text[range].to_string();
            let drawn =
                selectable_text_segment(chunk, length, &style, covered, &chunk_links, selection);
            // A chunk keeps the width its own text needs and the row wraps
            // between chunks. `min_w_0` here was the bug: it let every chunk
            // shrink under its content, and a shrinking `StyledText` wraps one
            // character per line, so a whole message came out as vertical
            // columns of single letters (#2794). A word wider than the pane
            // now overflows its row instead of shredding the line.
            row = row.child(drawn.flex_none());
        }
    }
    row
}

/// One chunk of a run of text: the bytes it draws, and the length the selection
/// accounting consumes for it (#2771).
type Chunk = (Range<usize>, usize);

/// Cut one run of an inline-crab line into word-sized chunks, each with the
/// length the selection accounting must consume for it (#2771).
///
/// A flex row breaks between its children, never inside one, so a single long
/// run would overflow the pane instead of wrapping. Cutting at the spaces puts
/// the breaks where the text itself would have wrapped. A chunk ends after its
/// space, so a break never eats the gap between two words.
fn inline_chunks(text: &str, span: Range<usize>, accounted: usize) -> Vec<Chunk> {
    let (start, end) = (span.start, span.end);
    let mut chunks = Vec::new();
    let mut cursor = start;
    for (offset, byte) in text[start..end].bytes().enumerate() {
        if byte == b' ' {
            let cut = start + offset + 1;
            chunks.push(cursor..cut);
            cursor = cut;
        }
    }
    if cursor < end {
        chunks.push(cursor..end);
    }
    // The run ends where its own accounting says it does: one byte short of
    // the next segment, or at the end of the line for the last run on it.
    let run_end = start + accounted;
    let accounting: Vec<usize> = chunks
        .iter()
        .enumerate()
        .map(|(index, chunk)| match chunks.get(index + 1) {
            Some(next) => next.start.saturating_sub(chunk.start + 1),
            None => run_end.saturating_sub(chunk.start),
        })
        .collect();
    chunks.into_iter().zip(accounting).collect()
}

/// Keep the highlights that fall inside one chunk, rebased onto it, so a bold
/// span that crosses a crab keeps its weight on both sides of it (#2771).
fn local_highlights(
    highlights: &[(Range<usize>, HighlightStyle)],
    range: &Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    highlights
        .iter()
        .filter_map(|(span, style)| {
            let from = span.start.max(range.start);
            let to = span.end.min(range.end);
            (from < to).then(|| (from - range.start..to - range.start, *style))
        })
        .collect()
}

/// Keep the link labels that fall inside one chunk, rebased onto it, so a link
/// split across a crab picture still opens from either side of it (#2317).
fn local_links(
    links: &[(Range<usize>, String)],
    range: &Range<usize>,
) -> Vec<(Range<usize>, String)> {
    links
        .iter()
        .filter_map(|(span, dest)| {
            let from = span.start.max(range.start);
            let to = span.end.min(range.end);
            if from < to {
                Some((from - range.start..to - range.start, dest.clone()))
            } else {
                None
            }
        })
        .collect()
}

/// Only the user message paints a bubble. The assistant answer is drawn
/// straight onto the history background, so a long reply does not read as one
/// more card (#2569).
fn bubble_has_surface(role: &str) -> bool {
    role == "user"
}

/// One message, drawn. The timestamp and content keep the same padding in both
/// roles so a folded history holds one rhythm, and only the user message
/// carries a surface behind them. That surface takes `MESSAGE_RADIUS`, so the
/// message corners stay tighter than the cards around them (#2571).
// A render call: the arguments are the row's shape and its content, so a bundle
// would only move the same state one call away (#2972).
#[allow(clippy::too_many_arguments)]
fn bubble(
    role: &str,
    content: &str,
    time: &str,
    message_id: Option<uuid::Uuid>,
    content_width: f32,
    row_cap: f32,
    handlers: &HashMap<String, ClickHandler>,
    selection: Option<&SelectionContext>,
    full: bool,
    open: Option<&ClickHandler>,
    voice_pending: bool,
    remote: bool,
) -> Div {
    // The cut happens on the raw source, before anything walks it (#2805): a
    // folded working-out body reads its first rows and the rest is one click
    // away, so `strip_markers` and the markdown parse only ever see the excerpt
    // instead of the tens of kilobytes a single stored row can carry. Answers
    // arrive with `full = true`; the copy path always reads the whole block.
    //
    // A prompt is never cut SILENTLY (#3053, #3064). Past the bound the row
    // keeps the opening lines and the rest becomes a document card that opens
    // the whole message in the reader, so the cut is announced and one click
    // from everything it left out. Below the bound it draws every line, which
    // is why a question that reads in the column has no control in its way.
    //
    // The fold only happens when the control that reopens it exists: a live
    // turn has no stored row yet, so it passes no handler and draws whole.
    //
    // The blank run at the end goes before the cut either way. One stored body
    // carried hundreds of blank lines after its last line of text, which draws
    // a row whose bottom is empty, and a scroll pinned to that bottom shows the
    // emptiness instead of the message. That is what the reader saw as a black
    // chat (#2981). A blank line carries nothing, so dropping it costs the
    // reader no text and hides no line behind the marker.
    let content = without_trailing_blanks(content);
    // The files a stored body carries are read from the WHOLE body, before any
    // cut: an attachment marker sits at the end of the message, the exact part
    // a fold does not draw, and reading it after the cut would drop the file's
    // cell from the row (#3064).
    let paths = marker_paths(content);
    let folded = match (role, open) {
        ("user", Some(_)) => message_reader::fold(content),
        _ => None,
    };
    let (content, hidden) = match &folded {
        Some(fold) => (std::borrow::Cow::Borrowed(fold.head.as_str()), 0),
        None if full || role == "user" => (std::borrow::Cow::Borrowed(content), 0),
        None => excerpt_lines(content, MSG_EXCERPT_LINES),
    };
    let text = strip_markers(&content);
    // `min_w_0` lets a wide row shrink to the pane instead of pushing it wide.
    // Before #2395 the row had neither, so a tile laid out taller than `TILE`
    // painted over the line above it.
    //
    // The column keeps the default shrink on purpose. The cap below is a
    // planned width, and a plan can ask for more than the box the row is
    // painted into; a column that refuses to shrink then keeps its full
    // max-content size and paints past the row it belongs to. That is #2937
    // all over again, which is why the layout, not the plan, has the last word
    // here: a plan wider than the row is corrected by shrinking instead of
    // painting past it.
    let max_width = if row_cap > 0.0 {
        row_cap
    } else {
        content_width
    };
    let attachment_width = (max_width - 2.0 * MESSAGE_PAD_X).max(0.0);
    let mut col = div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        // The column declares no width of its own, which is the shape it had
        // before the right-align work (#2935). The full-width declaration
        // (#2979) was the one line that shape never had: a percentage width
        // resolves against a parent whose width is still indefinite while the
        // row is measured for a narrow pane, so it is the same hazard a
        // percentage max carried (#2976), only in the other direction. A
        // column that takes the row's width instead of its content can measure
        // against a box the row never had, and a row measured that way wraps
        // far taller than its text (#2981).
        //
        // The cap is pixels and it stays: it resolves against the width the
        // row was planned against, so no layout pass can ignore it.
        .when(row_cap > 0.0, |d| d.max_w(px(row_cap)))
        .px(px(MESSAGE_PAD_X))
        .py(px(MESSAGE_PAD_Y));
    if bubble_has_surface(role) {
        col = col
            .rounded(px(MESSAGE_RADIUS))
            .bg(glass_fill(message_surface(role)));
    }
    if !time.is_empty() {
        col = col.child(
            div()
                .text_xs()
                .text_color(rgb(role_color(role)))
                .child(SharedString::from(time.to_string())),
        );
    }
    // A voice note is a take the microphone heard (#3111): the clip is the
    // message and the words are its reference, so the row draws the player
    // first and keeps the transcription one click away. Every other row keeps
    // its order, with the words leading and the files under them.
    let voice = if role == "user" {
        voice_note(&content)
    } else {
        None
    };
    // The fold exists only when there are words to fold away: a take the
    // microphone heard with nothing transcribed is a player and nothing else,
    // and a toggle that opens onto an empty line is a control that does nothing.
    // The text is already stripped of every marker, so a body that carried only
    // the clip reads as empty here.
    let transcript = (voice.is_some() && !text.trim().is_empty())
        .then(|| transcript_key(message_id, time, &content));
    let transcript_open = transcript
        .as_ref()
        .is_some_and(|key| transcript_is_open(key));
    // The player goes first, because it is the thing the row is about.
    if voice.is_some() && !paths.is_empty() {
        col = col.child(history_attachments(
            &paths,
            attachment_width,
            handlers,
            remote,
        ));
    }
    if let Some(key) = &transcript {
        col = col.child(transcript_toggle(key, transcript_open));
    }
    // A user row that quotes other rows draws the quote above the reply
    // (#2827). The marker lines are part of the text, so the store keeps them
    // and the copy path carries them without a second field.
    let (quote, text) = if role == "user" {
        split_quote(&text)
    } else {
        (Vec::new(), text.as_ref())
    };
    // A folded transcript keeps its quote with the words it belongs to: the
    // quote is part of what the reader wrote, not a second message.
    if (voice.is_none() || transcript_open) && !quote.is_empty() {
        col = col.child(quote_block(&quote, selection));
    }
    if !text.trim().is_empty() && (voice.is_none() || transcript_open) {
        // Every role that carries prose is parsed the same way. The user row
        // renders at its own 16px with `Verbatim`, so a heading typed by hand
        // is a heading and a single Enter is still a line break. The harness
        // notices (error, stopped, model change) stay plain: they are one-line
        // status text, not a document.
        col = col.child(match role {
            "assistant" => md_block(
                text,
                MdLook::body(PLAIN_TEXT_SIZE),
                markdown::MdFlow::Prose,
                selection,
            ),
            "user" => md_block(
                text,
                MdLook::body(USER_TEXT_SIZE),
                markdown::MdFlow::Verbatim,
                selection,
            ),
            _ => plain_block(text, PLAIN_TEXT_SIZE, selection),
        });
    }
    // The rest of a folded prompt is a document, named and sized, and the card
    // is the control itself: one click opens the whole message in the reader
    // (#3064). A cut with no visible way back to the text is what #904 warns
    // about, and the row's own click is invisible, so the card carries it.
    //
    // A folded transcript keeps its card behind the same fold as its words
    // (#3111): the card IS the words, so a row whose words are folded away
    // draws neither.
    if let Some(fold) = &folded
        && (voice.is_none() || transcript_open)
    {
        col = col.child(folded_document_cell(fold, open));
    }
    if voice.is_none() && !paths.is_empty() {
        col = col.child(history_attachments(
            &paths,
            attachment_width,
            handlers,
            remote,
        ));
    }
    // The clip for this answer is still being made (#3092), so the row holds the
    // block it will land in: the same glass at the same size, drawn in the same
    // column, and swapped for the player when the audio arrives. A placeholder
    // anywhere else would be a second element that disappears the moment the
    // real one appears, and the answer would jump.
    //
    // It waits on the marker, not only on the flag: a row that already carries
    // its clip has nothing to wait for, and a second block would sit under a
    // player that is already there.
    if voice_pending && role == "assistant" && !paths.iter().any(|path| audio_path(path)) {
        col = col.child(crate::composer_orb::pending(
            &format!("voice-pending-{time}"),
            attachment_width,
        ));
    }
    if hidden > 0 {
        // Only a working-out body reaches this line now (#3053): every message
        // the reader typed, every answer the fold keeps visible, and every
        // body in a turn with no card draw in full. What is left belongs to a
        // turn that has a card, and the card's header is what expands it, so
        // the sentence names a control that is actually on screen.
        col = col.child(
            div()
                .text_xs()
                .italic()
                .text_color(rgb(palette::current().text_muted))
                .child(SharedString::from(format!(
                    "\u{2026} +{hidden} more lines hidden (click the turn header to read them)",
                ))),
        );
    }
    col
}

/// The document a folded prompt becomes (#3064): a tile shaped like the
/// attachment cells beside it, so the eye reads "this message carries a file"
/// the way it already reads a screenshot's tile. The name comes from the
/// message's own opening words, and the second line carries the line count and
/// size, so the reader knows how much sits behind the fold before opening it.
///
/// The tile is the click. It stops the event when it opens, because the row
/// under it answers the same press, and one click must not open the reader
/// twice.
fn folded_document_cell(fold: &message_reader::Fold, open: Option<&ClickHandler>) -> AnyElement {
    let palette = palette::current();
    let details = format!("{} \u{00b7} open in the reader", fold.summary);
    let tile = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w_0()
        .max_w(px(420.0))
        // No width of its own: the tile takes the bubble's column and the
        // width it does not need stays with the message above it.
        .p_2()
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(rgb(palette.track))
        .bg(glass_fill(palette.panel_hi))
        .child(
            div()
                .flex_none()
                .text_lg()
                .child(SharedString::from("\u{1f4c4}")),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_sm()
                        .text_color(rgb(palette.text))
                        .child(SharedString::from(fold.name.clone())),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(palette.text_muted))
                        .child(SharedString::from(details)),
                ),
        );
    match open {
        Some(handler) => {
            let handler = handler.clone();
            // The click hangs off a stateful element: gpui's `on_click` lives
            // on `StatefulInteractiveElement`, not on a bare `Div`, and a
            // `ClickHandler` is an `Rc<dyn Fn>`, which is not an `Fn`, so it
            // forwards through a closure of its own. The id is content-derived
            // because the card is built out of the fold, not out of a row that
            // owns a stored id.
            tile.id(SharedString::from(format!("fold-card-{}", fold.name)))
                .cursor_pointer()
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    handler(event, window, cx);
                })
                .into_any_element()
        }
        None => tile.into_any_element(),
    }
}

/// A forwarded copy (#2608): an accent bar down the left edge instead of a
/// bubble, the source named above the text, and the batch's later rows
/// continuing the same bar without repeating the header. That is the Telegram
/// shape the owner asked for, and it is what makes a forward distinguishable
/// from something the reader typed into this session.
// Same shape as `bubble`: a forwarded row's mark, text and frame (#2972).
#[allow(clippy::too_many_arguments)]
fn forward_block(
    mark: &ForwardMark,
    content: &str,
    _time: &str,
    content_width: f32,
    row_cap: f32,
    handlers: &HashMap<String, ClickHandler>,
    selection: Option<&SelectionContext>,
    full: bool,
    remote: bool,
) -> Div {
    // A forwarded non-answer body carries the same excerpt rule (#2805): a
    // pasted report is exactly the shape that made a frame expensive, so the
    // cut lands on the source before anything walks it. A forwarded answer
    // that the fold keeps visible still arrives here with `full = true`.
    //
    // The blank run at the end goes first, for the reason in
    // `without_trailing_blanks`: a forwarded body is a stored body too, and a
    // row that ends on empty lines shows its emptiness when the scroll sits at
    // the bottom (#2981).
    let content = without_trailing_blanks(content);
    let (content, hidden) = if full {
        (std::borrow::Cow::Borrowed(content), 0)
    } else {
        excerpt_lines(content, MSG_EXCERPT_LINES)
    };
    let paths = marker_paths(&content);
    let text = strip_markers(&content);
    let max_width = if row_cap > 0.0 {
        row_cap
    } else {
        content_width
    };
    let attachment_width = (max_width - 2.0 * MESSAGE_PAD_X).max(0.0);
    let mut col = div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .flex_shrink_0()
        .w_full()
        // A forward is a row like any other, so it takes the same column the
        // bubble takes (#2979). The bar on its left marks the source.
        .when(row_cap > 0.0, |d| d.max_w(px(row_cap)))
        .pl(px(FORWARD_BAR_GAP))
        .pr(px(MESSAGE_PAD_X))
        .py(px(MESSAGE_PAD_Y))
        .border_l(px(FORWARD_BAR_WIDTH))
        .border_color(rgb(palette::current().accent));
    // The header names the source once per batch. Repeating it on every row
    // would turn a five-message forward into five stacked labels.
    if mark.first {
        col = col.child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(palette::current().teal))
                .child(SharedString::from(forward_header(&mark.label))),
        );
    }
    if !text.trim().is_empty() {
        // A forward is somebody else's message, usually hand-typed in another
        // channel, so it parses with `Verbatim`: their line breaks are part of
        // what they wrote and a forwarded list stays a list.
        col = col.child(md_block(
            &text,
            MdLook::body(PLAIN_TEXT_SIZE),
            markdown::MdFlow::Verbatim,
            selection,
        ));
    }
    if !paths.is_empty() {
        col = col.child(history_attachments(
            &paths,
            attachment_width,
            handlers,
            remote,
        ));
    }
    if hidden > 0 {
        col = col.child(
            div()
                .text_xs()
                .italic()
                .text_color(rgb(palette::current().text_muted))
                .child(SharedString::from(format!(
                    "\u{2026} +{hidden} more lines hidden (click the turn header to read them)",
                ))),
        );
    }
    col
}

/// The files a stored message carries. Audio draws the shared horizontal
/// player; images show their real pixels, and videos and documents show their
/// kind plus the name. Filled from the attachment markers the
/// send path writes into the message, which is why a reloaded session shows
/// exactly what was sent instead of a text stand-in for it.
///
/// `content_width` is the width the bubble's content gets. `attachment_view`
/// turns it into rows and one square tile box, and the strip reserves that
/// height BEFORE the images lay out. That reservation is the fix for #2395:
/// gpui re-derives an image's height from its own aspect ratio whenever the
/// height is left `Auto`, so every tile pins both sides here and lets
/// `object_fit` crop inside the box instead of growing it.
/// Whether a stored path is a clip, the kind of attachment the row draws as a
/// player rather than a tile (#3092).
fn audio_path(path: &std::path::Path) -> bool {
    Attachment::for_display(path.to_path_buf()).is_audio()
}

/// The clip a message carries when the message is a voice note (#3111).
///
/// A voice note is not any audio file: it is a take the microphone heard, and
/// the send path writes an `<<AUD:...>>` marker whose path sits in the
/// conversation's own folder (its project's attachments dir, or the profile's
/// `voice/` when it has no project) under the recording prefix (#3114).
/// `voice_input::is_recording` is that rule, and it is the same one the turn
/// list uses to decide a turn began as one, so the row and the send path cannot
/// disagree about what a voice note is.
///
/// Returns only the clip: whether there are words to fold away is a question
/// about the row's text, which the caller already has stripped of every marker.
/// `None` is every other row, including a message that merely attaches a picked
/// audio file: that one keeps its words in front and its player under them.
pub(crate) fn voice_note(content: &str) -> Option<PathBuf> {
    let mut rest = content;
    while let Some(start) = rest.find("<<") {
        let after = rest.get(start + 2..)?;
        let end = after.find(">>")?;
        let marker = after.get(..end)?;
        if let Some((kind, path)) = marker.split_once(':')
            && kind == "AUD"
            && !path.is_empty()
            && crate::voice_input::is_recording(Path::new(path))
        {
            return Some(PathBuf::from(path));
        }
        rest = after.get(end + 2..).unwrap_or_default();
    }
    None
}

thread_local! {
    /// Which transcripts the reader has opened, keyed by row (#3111).
    ///
    /// Paint-time UI state, not model: `bubble` is a plain function with no
    /// dashboard handle, and this module already keeps exactly this kind of
    /// state in thread locals. Collapsed is the default every launch, so
    /// nothing here is persisted.
    static OPEN_TRANSCRIPTS: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// The key one row's fold is remembered under (#3111).
///
/// A stored row is keyed by its message id, so a repaint, a scroll and a
/// restart all find the same fold. A live row has no id yet, so it falls back
/// to its clock reading plus a hash of the words: stable for as long as that
/// row exists, which is all a fold needs.
fn transcript_key(message_id: Option<uuid::Uuid>, time: &str, content: &str) -> String {
    match message_id {
        Some(id) => id.to_string(),
        None => {
            // FNV-1a: a short, stable digest of the words, and nothing that has
            // to survive the process.
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in content.as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            format!("{time}-{hash:016x}")
        }
    }
}

/// Whether this row's transcript is open right now.
fn transcript_is_open(key: &str) -> bool {
    OPEN_TRANSCRIPTS.with(|open| open.borrow().contains(key))
}

/// The control that folds a voice note's words away (#3111).
///
/// A text row, not a chevron on the player: the block stays a pure player, so a
/// press anywhere on it plays, and the one control that means something else is
/// a line of its own with a word on it. The press is stopped on the way down so
/// it never reaches the row's select or its menu.
fn transcript_toggle(key: &str, open: bool) -> impl IntoElement {
    let palette = palette::current();
    let label = if open {
        "\u{25be} Transcript"
    } else {
        "\u{25b8} Transcript"
    };
    let pressed = key.to_string();
    div()
        .id(SharedString::from(format!("transcript-toggle-{key}")))
        .flex_none()
        .cursor_pointer()
        .text_size(rems(0.75))
        .text_color(rgb(palette.text_muted))
        .hover(|style| style.text_color(rgb(palette.accent)))
        .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
            cx.stop_propagation();
        })
        .on_click(move |_event, window, _cx| {
            OPEN_TRANSCRIPTS.with(|open| {
                let mut open = open.borrow_mut();
                if !open.remove(&pressed) {
                    open.insert(pressed.clone());
                }
            });
            window.refresh();
        })
        .child(SharedString::from(label))
}

fn history_attachments(
    paths: &[std::path::PathBuf],
    content_width: f32,
    handlers: &HashMap<String, ClickHandler>,
    remote: bool,
) -> Div {
    if paths.is_empty() {
        return div();
    }
    // Audio gets its own horizontal rows. Square planning applies only to the
    // remaining images, videos and documents, so mixed messages keep both
    // kinds of preview without squeezing a player into a thumbnail (#3054).
    //
    // A paired crab's clip is a file over there (#3320): the player decodes the
    // path it is handed, which on this machine is a stranger's file or nothing
    // at all, so the clip draws as a glyph tile with the rest.
    let (audio, files): (Vec<_>, Vec<_>) = if remote {
        (Vec::new(), paths.iter().collect())
    } else {
        paths
            .iter()
            .partition(|path| Attachment::for_display((*path).to_path_buf()).is_audio())
    };
    let mut strip = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .overflow_hidden()
        .gap_2()
        .pt_1();
    for (index, path) in audio.into_iter().enumerate() {
        let key = path.to_string_lossy();
        // The same glass block the composer shows for a take, so a sent clip
        // and the take that produced it are one element with one behaviour.
        // The transcript builds its rows from plain functions with no `App` in
        // reach, which is why this calls the context-free entry point (#3092).
        //
        // The block is a fixed size, so the row keeps the label underneath it
        // instead of stretching the glass across the bubble. The caption is
        // what carries the length, exactly as it does in the composer.
        strip = strip.child(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .min_w_0()
                .gap_1()
                .child(crate::composer_orb::player_plain(
                    &format!("history-{key}-{index}"),
                    path,
                    None,
                    &[],
                    content_width,
                ))
                .child(
                    div()
                        .text_size(rems(0.6875))
                        .text_color(rgb(palette::current().text_muted))
                        .child(SharedString::from(crate::composer_orb::label(path, None))),
                ),
        );
    }
    if files.is_empty() {
        return strip;
    }

    let plan = attachment_view::plan(files.len(), content_width);
    let side = plan.tile.w;
    let drawn = plan.cells() - usize::from(plan.folded > 0);
    let mut index = 0usize;
    for cells in &plan.rows {
        let mut row = div()
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_start()
            .gap_2();
        for _ in 0..*cells {
            row = row.child(if index < drawn {
                let path = files[index];
                let key = path.to_string_lossy().to_string();
                // Cloned, not taken: the same file can appear in more than one
                // message, and every tile of it must open it.
                match handlers.get(&key).cloned() {
                    Some(handler) => attachment_cell(path, side, remote)
                        .id(SharedString::from(format!("attachment-{key}")))
                        .cursor_pointer()
                        .on_click(move |event, window, cx| handler(event, window, cx))
                        .into_any_element(),
                    None => attachment_cell(path, side, remote).into_any_element(),
                }
            } else {
                fold_cell(plan.folded, side)
            });
            index += 1;
        }
        strip = strip.child(row);
    }
    strip
}

/// One non-audio attachment: the picture or kind glyph in a square box, with
/// the file name under it. The box owns the size, not the caption.
fn attachment_cell(path: &std::path::Path, side: f32, remote: bool) -> Div {
    let attachment = Attachment::for_display(path.to_path_buf());
    // A paired crab's path is never decoded on THIS disk (#3320): whatever
    // sits there has nothing to do with the row. Its picture paints from the
    // copy the window holds for it instead (#3403): the original a send
    // uploaded, or what `blob/fetch` brought over. Same `thumbs::picture` call
    // as a local tile; until a copy lands, the kind glyph below stands in.
    let picture = if !attachment.is_image() {
        None
    } else if remote {
        crate::thumbs::remote_copy(path)
    } else {
        Some(path.to_path_buf())
    };
    let tile: AnyElement = if let Some(picture) = picture {
        div()
            .w(px(side))
            .h(px(side))
            .flex_shrink_0()
            .overflow_hidden()
            .bg(glass_fill(palette::current().panel))
            .rounded(px(CARD_RADIUS))
            .border_1()
            .border_color(rgb(palette::current().track))
            // A square crop painted with `Fill`, so the painted quad is the
            // box and the radius lands inside the tile's own arc. `Cover` on
            // the original painted a larger quad and its arc sat outside the
            // tile's, which is what let pixels past the corner (#2796).
            .child(crate::thumbs::picture(&picture, px(concentric_radius(1.0))))
            .into_any_element()
    } else {
        // A document and a clip have nothing to draw, so the box states what a
        // thumbnail would have shown: the kind by its glyph, then how big it
        // is and the day it changed. One `stat`, on the same pass that already
        // loads the images beside it.
        let caption = if remote {
            None
        } else {
            crate::preview::FileFacts::probe(path).tile_caption()
        };
        let mut boxed = div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .w(px(side))
            .h(px(side))
            .flex_shrink_0()
            .overflow_hidden()
            .rounded(px(CARD_RADIUS))
            .border_1()
            .border_color(rgb(palette::current().track))
            .bg(glass_fill(palette::current().panel_hi))
            .text_lg()
            .child(if attachment.is_video {
                "\u{1f3ac}"
            } else if attachment.is_audio() {
                "\u{1f3a4}"
            } else if attachment.is_image() {
                "\u{1f5bc}"
            } else {
                "\u{1f4c4}"
            });
        if let Some(line) = caption {
            boxed = boxed.child(
                div()
                    .px_1()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(palette::current().text_muted))
                    .child(SharedString::from(line)),
            );
        }
        boxed.into_any_element()
    };
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w(px(side))
        .gap_1()
        .child(tile)
        .child(
            div()
                .truncate()
                .text_xs()
                .text_color(rgb(palette::current().text_muted))
                .child(SharedString::from(attachment.name)),
        )
}

/// The last cell: how many files the strip did not draw.
fn fold_cell(folded: usize, side: f32) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(side))
        .h(px(side))
        .flex_shrink_0()
        .rounded(px(CARD_RADIUS))
        .border_1()
        .border_color(rgb(palette::current().track))
        .bg(glass_fill(palette::current().panel_hi))
        .text_sm()
        .text_color(rgb(palette::current().text_muted))
        .child(SharedString::from(format!("+{folded}")))
        .into_any_element()
}

/// A thinking block: dim, italic, collapsed to a bounded preview so a long
/// reasoning run cannot take over the pane. It draws as plain rows, never as a
/// box of its own: a nested surface rounder than the card that holds it read as
/// a second widget inside the first, and the caption above the rows said only
/// what the italic type already says (#2639, #2640).
fn thinking_block(content: &str, full: bool) -> Div {
    // The 600-character preview still applies before the parse, so a long
    // reasoning run cannot take over the pane. `Prose` keeps it a paragraph:
    // reasoning is model text, not something a person typed with Enter.
    let shown = if full {
        content.trim().to_string()
    } else {
        fit(content.trim(), 600)
    };
    md_block(
        &shown,
        MdLook::thinking(SMALL_TEXT_SIZE),
        markdown::MdFlow::Prose,
        None,
    )
}

/// A tool ledger: each call with its status mark. The turn header already
/// counts the calls, so the expanded body does not repeat the count. Every call
/// is a row in one list, with no panel of its own: a fill and a radius rounder
/// than the card around it turned three bash calls into three widgets (#2639).
fn tools_block(calls: &[ToolCall], selection: Option<&SelectionContext>) -> Div {
    // The list takes the card's width (#2977). A flex container with no width
    // of its own measures its children with no definite width available, and
    // gpui shapes text with no definite width as ONE line, so every call was
    // drawn on a single row and clipped. The column and each row say their
    // width out loud, so the text is measured against the room it is painted
    // into and wraps there.
    let mut col = div().flex().flex_col().gap_0p5().w_full().min_w_0();
    for call in calls {
        let (mark, color) = tool_mark(call);
        // The status mark is a glyph, not part of the copy text, so it is drawn
        // on its own. The description is the selectable segment, which is what
        // makes one call's name copyable on its own (#2678).
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap_1()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rgb(color))
                        .child(SharedString::from(mark)),
                )
                // The text takes the room the mark leaves and is measured
                // against that width, so it wraps (#2977). Without a width of
                // its own it sized to max-content, was shaped as one line, and
                // the row clipped it. Three lines is where a command stops
                // growing the card, with the ellipse carrying the rest. The
                // segment carries the width too: the text is one flex item
                // deep inside two containers, and each level that stays
                // content sized hands the shaper no width at all.
                .child(
                    div().flex_1().min_w_0().line_clamp(3).child(
                        selectable_styled_text(
                            tool_line(call),
                            small_style(SMALL_TEXT_SIZE, color),
                            Vec::new(),
                            &[],
                            selection,
                        )
                        .w_full(),
                    ),
                ),
        );
    }
    col
}

/// One call's drawn text, which is exactly the line its row copies. Both the
/// renderer and `block_text` go through here so a character offset can never
/// point at a different string than the one on screen.
fn tool_line(call: &ToolCall) -> String {
    fit(call.description.trim(), 160)
}

/// One call's status mark and the colour that carries it. Shared with the
/// ledger's text so a test cannot read a mark the pane never draws.
fn tool_mark(call: &ToolCall) -> (&'static str, u32) {
    let color = match (call.done, call.success) {
        (false, _) => palette::current().text_muted,
        (true, true) => palette::current().green,
        (true, false) => palette::current().red,
    };
    // The glyph is the Telegram trio, not the terminal's tick and cross: the
    // live card has to read like the card the other surfaces draw (#2442).
    (activity_glyph(call), color)
}

/// The expanded ledger as text. The count lives in the turn header, so this
/// must never mention it again (#2327).
#[cfg(test)]
fn tool_ledger_text(calls: &[ToolCall]) -> String {
    calls
        .iter()
        .map(|call| {
            let (mark, _) = tool_mark(call);
            format!("{mark} {}", fit(call.description.trim(), 160))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The card a settled turn draws, the live card's own frame (#2632): one
/// rounded box holding the head row, the working-out rows when the turn is
/// open, and the footer that keeps the count, the ctx and the clock after the
/// turn ends. `None` for a turn that did no work, which earns no card (#758).
fn settled_card(
    turn: &Turn,
    body: Vec<AnyElement>,
    max_width: f32,
    voice_pending: bool,
) -> Option<Stateful<Div>> {
    turn.header.as_ref()?;
    let (glyph, verb) = settled_verdict(turn);
    let failed = glyph == "\u{274c}";
    let accent = if failed {
        palette::current().red
    } else {
        palette::current().accent
    };
    let footer = turn_footer_text(turn);
    let mut head = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .px_2()
        .pt_1()
        .pb_1()
        .child(
            div()
                .flex_shrink_0()
                .w(rems(1.15))
                .child(disclosure_icon(palette::current().accent, 1.15)),
        )
        .child(head_run(glyph.to_string(), palette::current().text_muted, None).flex_shrink_0())
        .child(
            head_run(verb.to_string(), accent, Some(1))
                .flex_shrink_0()
                .min_w_0(),
        );
    // The clip for this answer is being made (#3092). One grey segment says so
    // while it happens, carrying the same braille cell the rail spins, so the
    // reader watches the ear being served instead of meeting a finished card
    // that grows a clip out of nowhere ten seconds later.
    if voice_pending {
        head = head.child(head_dot(palette::current().text_muted)).child(
            head_run(
                format!("{} speaking the reply", spin_frame()),
                palette::current().text_muted,
                Some(1),
            )
            .flex_shrink_0(),
        );
    }
    // The count, the ctx and the clock ride the verdict's own line (#3042),
    // behind the same dot the live head divides its segments with (#3046), so
    // the finished card is one sentence in one colour instead of a verdict with
    // a footer bolted underneath it. `min_w_0` plus the run's own clamp lets a
    // narrow pane ellipsise the numbers instead of growing the row.
    if let Some(footer) = footer {
        head = head.child(head_dot(accent)).child(
            div()
                .flex_1()
                .min_w_0()
                .child(head_run(footer, accent, Some(1)).w_full()),
        );
    }
    let mut card = div()
        .id(SharedString::from(format!("card-{}", turn.anchor)))
        .flex()
        .flex_col()
        .w_full()
        // A history card is a row in the transcript like a message, so it
        // takes the same column (#2979).
        .when(max_width > 0.0, |d| d.max_w(px(max_width)))
        .min_w_0()
        .flex_shrink_0()
        .rounded(px(MESSAGE_RADIUS))
        .border_1()
        .border_color(rgb(palette::current().panel_hi))
        .bg(glass_fill(palette::current().panel))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(palette::current().panel_hi)))
        .child(head);
    let open = !body.is_empty();
    if open {
        card = card
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .px_2()
                    .pb_1()
                    .min_w_0()
                    .overflow_hidden()
                    .children(body),
            )
            // An open card ends in the control that closes it (#3024): the
            // head's chevron keeps pointing down, so the arrow at the bottom is
            // what says the footer folds the block. The numbers moved onto the
            // head line (#3042), so this bar carries the control and nothing
            // else.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px_2()
                    .pb_1()
                    .child(collapse_icon(palette::current().text_muted, 1.0)),
            );
    }
    Some(card)
}

/// The verdict a settled turn's head carries: the Telegram flow block's own
/// pair (#480), which is what the live card becomes on `Done`. One word, never
/// a step count the reader has to total (#2632).
///
/// The tally is not the verdict (#2707). `summary.failed` counts every call
/// that returned `success: false`, and a refusal the model then worked around
/// is exactly that: a failed call inside a turn that finished its job. Reading
/// the tally painted an 85-call turn red over two self-corrected refusals and
/// a plan-gate advisory, which teaches the reader to ignore the cross. So the
/// question asked here is the one the reader is asking: did the turn end on a
/// failure? A failed call with assistant text after it was answered, and the
/// footer still reports the count for anyone who wants it.
fn settled_verdict(turn: &Turn) -> (&'static str, &'static str) {
    // A stop is the user's decision, not the turn's outcome (#2811), and it is
    // asked first: a turn stopped after a self-corrected failure is still a
    // stop, and a stopped turn that never answered must never read as Finished.
    if turn.summary.stopped {
        ("\u{23f9}", "Stopped")
    } else if turn.summary.has_error
        || (turn.summary.failed > 0 && !answered_after_the_last_failure(turn))
    {
        ("\u{274c}", "Failed")
    } else {
        ("\u{2705}", "Finished")
    }
}

/// Whether the turn's last failed call was followed by assistant text, the
/// shape of a wall the model climbed over instead of one it hit.
///
/// Only the LAST failed call counts: an answer between two failures does not
/// excuse the second, and a failure after the final text is still a dead end.
/// A placeholder row is structure, not an answer, so it never counts.
fn answered_after_the_last_failure(turn: &Turn) -> bool {
    let Some(last_failed) = turn.blocks.iter().rposition(|b| match b {
        Block::Tools { calls } => calls.iter().any(|c| !c.success),
        _ => false,
    }) else {
        return false;
    };
    turn.blocks[last_failed + 1..].iter().any(|b| match b {
        Block::Msg {
            role,
            content,
            placeholder,
            ..
        } => role == "assistant" && !*placeholder && !content.trim().is_empty(),
        _ => false,
    })
}

/// One settled turn's footer, wording and order taken from the Telegram flow
/// footer (#2632): the calls it made, what they cost in context, and the
/// clock. Both cards put them on their head line: the live card's arrow line
/// and the settled card's verdict line (#3042), so finishing changes the
/// verdict and nothing else (#2638). The ctx segment is
/// dropped when the turn has no record at all, in its row or in this process,
/// instead of borrowing the session's current number (#2324 D3, #2985).
fn turn_footer_text(turn: &Turn) -> Option<String> {
    let summary = turn.summary;
    let mut parts: Vec<String> = Vec::new();
    if summary.tool_calls > 0 {
        parts.push(tool_count_label(summary.tool_calls));
    }
    if summary.failed > 0 {
        parts.push(format!("{} failed", summary.failed));
    }
    if let Some(metrics) = turn.metrics.as_ref() {
        parts.extend(metrics.segments());
    }
    if summary.duration_secs > 0 {
        parts.push(clock_glyph(summary.duration_secs.max(0) as u64));
    }
    stats_line(parts)
}

/// `\u{23f1} M:SS`, the clock that closes every Telegram flow footer (ADR
/// 0005 Decision 13). `flow_chrome::clock_glyph` is `pub(crate)` in the library
/// crate and this file builds the `opencrabs-gui` binary, the same reason
/// `activity_glyph` is local (#2632).
fn clock_glyph(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("\u{23f1} {h}:{m:02}:{s:02}")
    } else {
        format!("\u{23f1} {m}:{s:02}")
    }
}

/// One drawn line of the card's body, in the order it happened. Pure data, so
/// a test can read exactly the order and the words the pane paints (#2442).
pub enum LiveCardLine {
    /// A tool row: its Telegram mark, the colour that carries it, and the call.
    Tool {
        mark: &'static str,
        color: u32,
        text: String,
    },
    /// Narration between calls, drawn as markdown.
    Narration(String),
    /// Prose still streaming, drawn as markdown like narration. It is the
    /// text the turn is sending right now, so it lives in the card in the
    /// order it happens instead of in a second bubble under it (#3190).
    Pending(String),
    /// Reasoning, dimmed and capped.
    Reasoning(String),
}

/// Which of the user's own live rows a handler belongs to (#2925).
///
/// A turn that is still running paints its question and every message the agent
/// took between tool calls from [`LiveTurn`], and none of them is a stored row
/// yet: no id, no sequence, no place in `rows`. The slot they occupy is their
/// identity until the turn settles and the reload installs the persisted copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LiveSlot {
    /// The question that opened the turn.
    Question,
    /// A message the agent took between tool calls, by index in `injected`.
    Injected(usize),
}

/// Which live row a press belongs to (#2925): a line inside the working card,
/// or one of the user's own rows around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LiveRow {
    /// A card entry, by its index in `entries`.
    Card(usize),
    /// One of the user's own rows.
    User(LiveSlot),
}

/// The name a live row's element ids are built from.
fn live_slot_name(slot: LiveSlot) -> String {
    match slot {
        LiveSlot::Question => "question".to_string(),
        LiveSlot::Injected(index) => format!("injected-{index}"),
    }
}

/// The id a live row's rewrite is filed under (#2925).
///
/// The field, the confirm and the row have to agree on which row is open, and a
/// live row has no stored id to agree on. The slot is turned into one from a
/// fixed namespace no stored uuid lands in, so the render path compares ids the
/// same way it does for every other row.
pub fn live_edit_id(slot: LiveSlot) -> uuid::Uuid {
    let tag = match slot {
        LiveSlot::Question => 0u128,
        LiveSlot::Injected(index) => 1u128 + index as u128,
    };
    uuid::Uuid::from_u128(0x2925_0000_0000_0000_0000_0000_0000_0000u128 + tag)
}

/// The stored sequence behind one of the reader's own live rows, when the store
/// already holds it (#2925).
///
/// A live row is painted from the turn, but the question is written to the
/// store while the turn runs, so a rewrite has to cut the copy that is already
/// there instead of leaving it above the new one. `None` means nothing is
/// stored yet: the turn only has to stop, and the rewrite speaks from there.
pub fn live_slot_sequence(live: &LiveTurn, rows: &[Message], slot: LiveSlot) -> Option<i32> {
    let text = match slot {
        LiveSlot::Question => live.user.as_deref()?,
        LiveSlot::Injected(index) => live.injected.get(index)?.as_str(),
    };
    let text = text.trim();
    rows.iter()
        .rev()
        .find(|row| row.role == "user" && spoken::without_prefix(&row.content).trim() == text)
        .map(|row| row.sequence)
}

/// The card's body as data: every entry in order, resolved against the rows it
/// names. The original entry index travels with the line so a menu acts on the
/// exact row that was pressed, even when a stale tool index draws nothing.
pub(crate) fn live_card_lines(live: &LiveTurn) -> Vec<(usize, LiveCardLine)> {
    let mut lines = Vec::new();
    for (entry_index, entry) in live.entries.iter().enumerate() {
        match entry {
            LiveEntry::Tool(index) => {
                let Some(call) = live.tools.get(*index) else {
                    continue;
                };
                let (mark, color) = tool_mark(call);
                lines.push((
                    entry_index,
                    LiveCardLine::Tool {
                        mark,
                        color,
                        text: fit(call.description.trim(), 160),
                    },
                ));
            }
            LiveEntry::Narration(text) => lines.push((
                entry_index,
                // A spoken block can arrive as intermediate text too, so the
                // narration row is stripped the same way the pending one is
                // (#3222).
                LiveCardLine::Narration(spoken::while_streaming(text).into_owned()),
            )),
            LiveEntry::Reasoning(text) => {
                lines.push((entry_index, LiveCardLine::Reasoning(fit(text.trim(), 600))));
            }
        }
    }
    // The prose still streaming draws inside the card, last, in the order it
    // happens (#3190). The index is past the entries, so it never collides
    // with a real one and a menu on it resolves to nothing the way a stale
    // tool index already does.
    if let Some(text) = live.pending() {
        lines.push((live.entries.len(), LiveCardLine::Pending(text.into_owned())));
    }
    lines
}

/// Ephemeral rows for the exact live entries on screen (#2925). Their ids only
/// identify the open menu; their text and source session are captured at press
/// time, so Copy, Reply and Forward never query a row that is not persisted.
///
/// The reader's own rows come first, in the order they were said: the question
/// that opened the turn, then every message the agent took between tool calls.
/// They are rows here for the same reason the card's lines are: the menu acts on
/// what was pressed, and mid-turn none of them is in `rows` yet.
pub fn live_action_rows(live: &LiveTurn, session: uuid::Uuid) -> Vec<(LiveRow, Message)> {
    let mut rows: Vec<(LiveRow, Message)> = Vec::new();
    if let Some(question) = &live.user {
        rows.push((
            LiveRow::User(LiveSlot::Question),
            Message::new(session, "user".to_string(), question.clone(), 0),
        ));
    }
    for (index, text) in live.injected.iter().enumerate() {
        rows.push((
            LiveRow::User(LiveSlot::Injected(index)),
            Message::new(session, "user".to_string(), text.clone(), 0),
        ));
    }
    rows.extend(live_card_lines(live).into_iter().map(|(entry, line)| {
        let content = live_card_line_text(&line);
        let row = Message::new(session, "assistant".to_string(), content, entry as i32);
        (LiveRow::Card(entry), row)
    }));
    rows
}

/// One exact live entry with its own right-press target (#2925).
///
/// `full` is what a body row wants and a head entry does not. The card's body
/// stacks its rows, so each one takes the column. The head sets its entries
/// side by side on one line, and a row that claimed the whole width there
/// pushed the call under the sentence instead of after it (#3042).
fn live_press_row(
    id: String,
    child: AnyElement,
    press: Option<&PressHandler>,
    full: bool,
) -> Stateful<Div> {
    let mut row = div().id(SharedString::from(id)).min_w_0();
    if full {
        row = row.w_full();
    }
    let mut row = row.child(child);
    if let Some(handler) = press {
        let handler = handler.clone();
        row = row.on_mouse_down(MouseButton::Right, move |ev, window, app| {
            handler(ev, window, app);
        });
    }
    row
}

/// A visible live status or preview with drag selection and its own menu.
///
/// `clamp` is the number of lines the entry may take: `None` lets the text wrap
/// freely, `Some(1)` is one ellipsised line. The head gives its status line
/// `None`, so the sentence, the call and the numbers wrap to the width the pane
/// gives them instead of losing their words to a clip (#3046). The width comes
/// from the caller's flex slot, so the text always has one.
fn live_entry_text(
    id: String,
    entry: Option<usize>,
    text: String,
    style: TextStyle,
    clamp: Option<usize>,
    drag: Option<&Rc<CopyDrag>>,
    press: &HashMap<LiveRow, PressHandler>,
) -> AnyElement {
    let registered = drag.filter(|_| !text.trim().is_empty()).map(|d| {
        let ordinal = {
            let mut texts = d.texts.borrow_mut();
            texts.push(Rc::from(text.clone()));
            texts.len() - 1
        };
        (Rc::clone(d), ordinal)
    });
    let selection = registered
        .as_ref()
        .map(|(d, ordinal)| SelectionContext::new(d, *ordinal));
    let content = selectable_styled_text(text, style, Vec::new(), &[], selection.as_ref());
    let content = match clamp {
        Some(lines) => content.line_clamp(lines).w_full(),
        None => content,
    };
    let row = live_press_row(
        id,
        content.into_any_element(),
        entry.and_then(|index| press.get(&LiveRow::Card(index))),
        false,
    );
    match registered {
        Some((d, ordinal)) => selectable_row(&d, ordinal, row).into_any_element(),
        None => row.into_any_element(),
    }
}

/// The card's body: every exact entry keeps its own menu, while one shared
/// selection row preserves drag offsets and receives mouse release (#2925).
///
/// The body draws the whole ledger, which is what an opened card shows (#3046).
fn live_card_body(
    lines: Vec<(usize, LiveCardLine)>,
    drag: Option<&Rc<CopyDrag>>,
    press: &HashMap<LiveRow, PressHandler>,
) -> AnyElement {
    let mut body = div()
        .flex()
        .flex_col()
        .gap_0p5()
        .px_2()
        .pb_1()
        .min_w_0()
        .overflow_hidden();
    // The copy string is built from the drawn slice, so it matches the pixels:
    // a collapsed card copies what it shows, never the rows it hid.
    let row_text = lines
        .iter()
        .map(|(_, line)| live_card_line_text(line))
        .collect::<Vec<_>>()
        .join("\n");
    let Some(d) = drag.filter(|_| !row_text.trim().is_empty()) else {
        for (entry, line) in lines {
            body = body.child(live_press_row(
                format!("live-entry-{entry}"),
                live_card_line(line, None),
                press.get(&LiveRow::Card(entry)),
                true,
            ));
        }
        return body.into_any_element();
    };
    let ordinal = {
        let mut texts = d.texts.borrow_mut();
        texts.push(Rc::from(row_text));
        texts.len() - 1
    };
    let selection = SelectionContext::new(d, ordinal);
    for (entry, line) in lines {
        body = body.child(live_press_row(
            format!("live-entry-{entry}"),
            live_card_line(line, Some(&selection)),
            press.get(&LiveRow::Card(entry)),
            true,
        ));
    }
    selectable_row(d, ordinal, body).into_any_element()
}

/// One body line's copy text. It matches what the line paints, so a character
/// offset in the row always points at the character under the pointer.
fn live_card_line_text(line: &LiveCardLine) -> String {
    match line {
        LiveCardLine::Tool { mark, text, .. } => format!("{mark} {text}"),
        LiveCardLine::Narration(text) => markdown_copy_text(text, markdown::MdFlow::Prose),
        // The prose still streaming copies as prose: it is drawn as markdown
        // below, so its copy text is the same parse (#3190).
        LiveCardLine::Pending(text) => markdown_copy_text(text, markdown::MdFlow::Prose),
        // Reasoning is parsed for the pixels now, so its copy text is the
        // visible segments of that same parse.
        LiveCardLine::Reasoning(text) => markdown_copy_text(text, markdown::MdFlow::Prose),
    }
}

/// One body line, drawn. With a selection it becomes a selectable segment, which
/// is what lets a single name be copied out of the ledger.
fn live_card_line(line: LiveCardLine, selection: Option<&SelectionContext>) -> AnyElement {
    match line {
        // The live card's tool row wraps like the settled one (#2977): three
        // lines at the card's width, then the ellipse. The segment carries the
        // width as well, for the same reason the settled row does: a flex item
        // measured with no definite width is shaped as one endless line.
        LiveCardLine::Tool { mark, color, text } => div()
            .w_full()
            .min_w_0()
            .line_clamp(3)
            .child(
                selectable_styled_text(
                    format!("{mark} {text}"),
                    small_style(SMALL_TEXT_SIZE, color),
                    Vec::new(),
                    &[],
                    selection,
                )
                .w_full(),
            )
            .into_any_element(),
        LiveCardLine::Narration(text) => md_block(
            &text,
            MdLook::body(SMALL_TEXT_SIZE),
            markdown::MdFlow::Prose,
            selection,
        )
        .into_any_element(),
        // The prose still streaming draws like narration: same size, same
        // parse, same selection (#3190).
        LiveCardLine::Pending(text) => md_block(
            &text,
            MdLook::body(SMALL_TEXT_SIZE),
            markdown::MdFlow::Prose,
            selection,
        )
        .into_any_element(),
        LiveCardLine::Reasoning(text) => md_block(
            &text,
            MdLook::muted(SMALL_TEXT_SIZE),
            markdown::MdFlow::Prose,
            selection,
        )
        .into_any_element(),
    }
}

/// The live turn as ONE card, in the Telegram grammar (#2442): the header is
/// the live status, the body is every entry in the order it happened, and the
/// head's one line carries the sentence, the call it is running, and the
/// numbers. The pane used to draw a ledger, then a status line BELOW it, then
/// a bare reasoning line, which is what made a busy turn read as a wall of rows
/// with the summary underneath them.
///
/// The corners are the message radius, not the card radius (#2618): this card
/// becomes the message row once the turn persists, so it must not be rounder
/// than the row it turns into.
fn live_card(
    live: &LiveTurn,
    expanded: bool,
    ctx: (Option<u32>, u32),
    drag: Option<&Rc<CopyDrag>>,
    press: &HashMap<LiveRow, PressHandler>,
    max_width: f32,
) -> Stateful<Div> {
    // A stop ends the turn where it stood (#2811), and a finished turn shows
    // the tick. While the turn runs the slot carries the clock, and it leaves
    // that slot the moment the turn has called or spoken (#3046).
    //
    // It led a full turn once, where the spinning dot used to be, and that read
    // wrong: it stayed in front of the sentence and the call after they
    // arrived, so the reader kept meeting a stopwatch before the words. It
    // leads only an empty line, counting from zero the moment the request goes
    // out; the first tool call or the first narration fills the line and the
    // clock moves to the end of the numbers, which is where the Telegram footer
    // and the settled card keep it, and there it stays. One move, and it is the
    // move from an empty line to a full one.
    let finished = live.stopped || live.settled.is_some();
    let mut slot = if live.stopped {
        Some("\u{23f9}".to_string())
    } else if finished {
        Some("\u{2705}".to_string())
    } else {
        None
    };
    let (lead, _) = live_status_line(live);
    let lines = live_card_lines(live);
    // The paragraph the newest intermediate opened with leads the head row
    // (#2816), and it leads INSIDE that row rather than in a block above it
    // (#3039). Prose painted above the head read as text outside the card,
    // detached from the arrow and the call it explains; the same sentence set
    // on the arrow's own line, in the same accent, reads as one status line.
    //
    // It is one paragraph, not the whole stream (#3008). A turn narrates
    // between its calls, and drawing every paragraph it had ever spoken turned
    // one card into a wall of prose that grew with the turn. The preview is the
    // intermediate that is happening now: it shows that paragraph and replaces
    // it when the next one arrives, so the card stays one sentence tall while
    // the turn runs and the reader still sees it speaking.
    //
    // `collapsed_narration` is the gate and the text both: it answers whether
    // the turn has said anything at all, and a card that has said nothing keeps
    // the top of its head exactly as it was.
    let narration: Option<(usize, String)> = if expanded {
        None
    } else {
        let newest = collapsed_narration(live);
        lines.iter().rev().find_map(|(entry, line)| match line {
            LiveCardLine::Narration(text) | LiveCardLine::Pending(text)
                if Some(collapsed_paragraph(text)) == newest =>
            {
                Some((*entry, collapsed_paragraph(text)))
            }
            _ => None,
        })
    };
    // The head is another rendering of one exact tool entry, not a separate
    // menu target. Resolve the same running-or-last call used by the label.
    let activity_entry = if live.stopped {
        None
    } else {
        live.tools
            .iter()
            .rposition(|call| !call.done)
            .or_else(|| live.tools.len().checked_sub(1))
            .and_then(|tool| {
                live.entries
                    .iter()
                    .position(|entry| matches!(entry, LiveEntry::Tool(index) if *index == tool))
            })
    };
    // #2468: the head owns the card's width and each row takes it. Without a
    // width of its own the row sized to its content, the content was the lead,
    // and the lead was measured against the width it was about to define: gpui
    // resolved that circle by giving the text one character of room, so the
    // lead stacked vertically until a zoom forced a fresh measure.
    //
    // Whether the call has anything to say, read before the row draws it: the
    // entry that renders the call takes the string, and the head still asks
    // whether it had one when it decides how many rows it has (#3046).
    //
    // The thinking placeholder is not something the turn said. `live_status_line`
    // answers it for a turn with nothing at all, which is exactly the state the
    // clock counts through, so the head drops it: the slot already says the turn
    // is working, and it says it with the seconds. The rail still reads the
    // placeholder out of `live_status_line` itself, which is why it stays there.
    let has_lead = !lead.is_empty() && lead != THINKING_PLACEHOLDER;
    let footer = live_card_footer(live, ctx);
    // One status line, dot-divided (#3046): the sentence the turn is speaking,
    // the call it is running right now, and the numbers, with the turn's total
    // closing them once the turn has ended. It went to three stacked rows to
    // stop a narrow pane clipping the numbers mid-figure, and three rows read
    // as three separate blocks instead of the single status line the card had
    // before. The width is what has to give, so the line wraps: it takes the
    // one line a wide pane gives it and the two or three a split pane needs,
    // and every segment keeps every word. Nothing here is ellipsised, because a
    // number cut in half is worse than a longer line.
    let accent = palette::current().accent;
    let mut segments: Vec<String> = Vec::new();
    if let Some((_, paragraph)) = narration.as_ref() {
        segments.push(paragraph.clone());
    }
    if has_lead {
        segments.push(lead);
    }
    if let Some(footer) = footer {
        segments.push(footer);
    }
    // The clock closes the numbers once there is anything to close (#3046). A
    // line with no call and no sentence yet has no end to close, so the clock
    // takes the slot instead and the reader watches it count from zero where
    // the dot used to spin; the first call or the first narration sends it back
    // here, and here it stays. Written once either way, so the two places
    // cannot disagree.
    //
    // The numbers do not move it. The budget is measured before the turn has
    // called or said anything, so a clock that stepped back the moment the
    // first number arrived was never seen counting from zero at all, and two
    // sessions showed two different heads for the same state of a turn. Only a
    // call or a sentence is something to say.
    //
    // The placeholder is not something to say either. The head drops it
    // (`has_lead` refuses it), so an empty line is the clock alone on the
    // arrow's row, and the sentence the turn is speaking is the first thing
    // that fills the line. The timer is moved beside the head while a tool is
    // running so its opacity can pulse without fading the card text.
    let idle = live.tools.is_empty()
        && live.chunks == 0
        && live.stream.is_empty()
        && live.reasoning.is_empty()
        && collapsed_narration(live).is_none();
    let clock = clock_glyph(live.elapsed_secs());
    // One flag for the whole head, not two conditions that could disagree: it
    // seats the clock in the slot and it paints the clock in the accent the
    // line keeps once the clock moves, so the travel has no colour change in it.
    let clock_in_slot = idle && !finished;
    let pulse_timer = !finished && live.tools.iter().any(|call| !call.done);
    if clock_in_slot {
        slot = Some(clock.clone());
    } else if !pulse_timer {
        segments.push(clock.clone());
    }
    let status_line = segments.join(" \u{b7} ");
    let has_status = !status_line.is_empty();
    let mut head = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .w_full()
        .min_w_0()
        .px_2()
        .pt_1()
        .pb_1()
        .child(
            div()
                .flex_shrink_0()
                .w(rems(1.15))
                .child(disclosure_icon(accent, 1.15)),
        );
    // The slot, on the arrow's own line: the clock while the turn has not
    // called or spoken yet, the verdict once it stops. It leaves the slot the
    // moment there is a call or a sentence, so it never stands in front of what
    // the turn itself said.
    if let Some(slot) = slot {
        // The clock counts in the accent the numbers keep (#3046). It is the
        // only thing on an otherwise empty head, so the orange is what says the
        // turn is working without a word, and it does not change when the clock
        // moves to the end of the line. A verdict keeps the muted grey the
        // settled card gives its own glyphs.
        let slot_colour = if clock_in_slot {
            accent
        } else {
            palette::current().text_muted
        };
        head = head.child(head_run(slot, slot_colour, None).flex_shrink_0());
    }
    if has_status {
        head = head.child(div().flex_1().min_w_0().child(live_entry_text(
            "live-head".to_string(),
            activity_entry,
            status_line,
            small_style(SMALL_TEXT_SIZE, accent),
            None,
            drag,
            press,
        )));
    }
    if pulse_timer {
        if has_status {
            head = head.child(
                head_run("·".to_string(), palette::current().text_muted, None).flex_shrink_0(),
            );
        }
        let timer = head_run(clock, accent, None).flex_shrink_0();
        let timer = match crate::rail_activity::timer_pulse_opacity(
            pulse_timer,
            crate::rail_activity::animation_phase(),
        ) {
            Some(opacity) => timer.opacity(opacity),
            None => timer,
        };
        head = head.child(timer);
    }
    let mut card = div()
        .id("live-card")
        .flex()
        .flex_col()
        .w_full()
        // The live card follows the same rule as the settled one (#2979), so a
        // turn does not change width the moment it finishes.
        .when(max_width > 0.0, |d| d.max_w(px(max_width)))
        .min_w_0()
        .flex_shrink_0()
        .rounded(px(MESSAGE_RADIUS))
        .border_1()
        .border_color(rgb(palette::current().panel_hi))
        .bg(glass_fill(palette::current().panel))
        .cursor_pointer()
        .hover(|d| d.bg(rgb(palette::current().panel_hi)));
    card = card.child(head);
    // The ledger belongs to the OPENED card (#3046). A closed card is its head
    // and nothing else: narration, the call, and the statistics, three rows at
    // most. Drawing a tail of rows under a closed head made the block grow with
    // the turn, and those rows are whole paragraphs of narration and reasoning,
    // so three rows turned into a wall of prose nobody opened.
    if expanded {
        if !lines.is_empty() {
            card = card.child(live_card_body(lines, drag, press));
        }
        card = card
            // An open card ends in the control that closes it: the head's
            // chevron keeps pointing down, so without this the only sign that
            // the block folds was the pointer changing shape over it. The
            // numbers moved onto the head line, so the bar carries the arrow
            // and nothing else (#3042).
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px_2()
                    .pb_1()
                    .child(collapse_icon(palette::current().text_muted, 1.0)),
            );
    }
    card
}

/// The card's numbers, segment for segment the Telegram one: how many calls,
/// the ctx budget and the rate it is streaming at. `None` before the turn has
/// anything to say, so the head never ends in a dangling separator.
///
/// The clock is not one of them (#3046). `live_card` decides where it goes,
/// because the empty line is the only case that puts it in front, and building
/// it here too is what let the two places disagree.
fn live_card_footer(live: &LiveTurn, ctx: (Option<u32>, u32)) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !live.tools.is_empty() {
        parts.push(tool_count_label(live.tools.len()));
    }
    // The budget only when the turn has measured one. An unknown used figure
    // used to print `ctx: 0/200K 0%`, which reads as a measured empty budget
    // instead of as no measurement yet (#3046).
    if let Some(used) = ctx.0
        && let Some(segment) = ctx_segment(used, ctx.1)
    {
        parts.push(segment);
    }
    // The rate is its own segment, so it can appear or drop out without taking
    // the budget with it (#3046). `tokens_per_sec` answers zero when the window
    // is not a credible measurement, and a zero drops the segment.
    if let Some(segment) = rate_segment(f64::from(live.tokens_per_sec())) {
        parts.push(segment);
    }
    // No clock here (#3046). The turn's total is decided in `live_card`, which
    // is also the only place that knows whether the line is still empty.
    // Building it here too is what let the two places disagree.
    stats_line(parts)
}

/// How one row draws, as opposed to what it holds.
///
/// The three flags travel together because every caller decides them together,
/// and passing them as loose arguments pushed `block_view` past clippy's
/// argument budget.
#[derive(Clone, Copy)]
struct RowMode<'a> {
    /// Draw the body whole instead of folding it to `row_cap`.
    full: bool,
    /// The reader's handler for opening a folded body, when there is one.
    open: Option<&'a ClickHandler>,
    /// This row carries the clip of the turn that just settled (#3092).
    voice_pending: bool,
    /// The transcript belongs to a paired crab, so its attachment paths name
    /// another machine's disk (#3320).
    remote: bool,
}

/// One block, drawn. The fold decides WHETHER a block renders; this decides
/// only what it looks like.
fn block_view(
    block: &Block,
    content_width: f32,
    row_cap: f32,
    handlers: &HashMap<String, ClickHandler>,
    selection: Option<&SelectionContext>,
    mode: RowMode<'_>,
) -> Div {
    let RowMode {
        full,
        open,
        voice_pending,
        remote,
    } = mode;
    match block {
        Block::Msg {
            role,
            content,
            time,
            forward: Some(mark),
            ..
        } => forward_block(
            mark,
            content,
            time,
            content_width,
            row_cap,
            handlers,
            selection,
            // A forwarded message the reader sent keeps the same rule as his
            // own rows: no cut (#3053).
            full || role == "user",
            remote,
        ),
        Block::Msg {
            role,
            content,
            time,
            message_id,
            ..
        } => bubble(
            role,
            content,
            time,
            *message_id,
            content_width,
            row_cap,
            handlers,
            selection,
            full,
            open,
            voice_pending,
            remote,
        ),
        Block::Thinking { content } => thinking_block(content, false),
        Block::Tools { calls } => tools_block(calls, selection),
        Block::CompletedPlan { message_id, plan } => div()
            .flex()
            .flex_col()
            .min_w_0()
            .w_full()
            // A plan card is a row that draws outside the turn's card, so it
            // takes the same column as a message (#2979).
            .when(row_cap > 0.0, |d| d.max_w(px(row_cap)))
            .child(crate::plan_strip::completed_plan_card(
                *message_id,
                plan,
                selection,
            )),
        Block::Marker { hidden } => div()
            .text_xs()
            .text_color(rgb(palette::current().text_muted))
            .child(SharedString::from(format!(
                "\u{2191} {hidden} older messages hidden",
            ))),
    }
}

/// The row above the drawn window: how many turns wait, and the chord that
/// brings them back (#2805).
fn older_turns_marker(hidden: usize) -> Div {
    div()
        .text_xs()
        .text_color(rgb(palette::current().text_muted))
        .child(SharedString::from(format!(
            "\u{2191} {hidden} older turns hidden (ctrl+o to load)",
        )))
}

/// The TUI's spinner frames, in its own order
/// (`tui/render/chat.rs`), so the crab blinks at the same cadence.
///
/// The sessions rail reads the same list (`rail_activity::frame`), so a row
/// and the turn card it reports blink in phase instead of at two tempos.
pub(crate) const SPINNER_FRAMES: [&str; 10] = [
    "\u{280b}", "\u{2819}", "\u{2839}", "\u{2838}", "\u{283c}", "\u{2834}", "\u{2826}", "\u{2827}",
    "\u{2807}", "\u{280f}",
];

/// A live timestamp rendered exactly like a persisted row's, so the bubble
/// does not change shape when the DB reload replaces it.
fn live_time(at: Option<chrono::DateTime<chrono::Local>>) -> String {
    at.map(|t| t.format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_default()
}

/// The status glyph for a live call, the trio the Telegram flow uses
/// (`channels/telegram/flow.rs::tool_status_icon`): running, succeeded,
/// failed. It cannot be imported here because that helper is `pub(crate)` in
/// the library crate and this file builds the `opencrabs-gui` binary.
fn activity_glyph(call: &ToolCall) -> &'static str {
    match (call.done, call.success) {
        (false, _) => "\u{2699}\u{fe0f}",
        (true, true) => "\u{2705}",
        (true, false) => "\u{274c}",
    }
}

/// The turn's latest activity, worded like the card's leading segment
/// (#2326): the call running now, else the last one that ran. `None` until a
/// tool has started.
pub(crate) fn live_activity(live: &LiveTurn) -> Option<String> {
    let call = live
        .tools
        .iter()
        .rev()
        .find(|c| !c.done)
        .or_else(|| live.tools.last())?;
    let text = if call.description.trim().is_empty() {
        call.name.trim()
    } else {
        call.description.trim()
    };
    (!text.is_empty()).then(|| format!("{} {}", activity_glyph(call), fit(text, 160)))
}

/// `\u{1f6e0}\u{fe0f} 1 tool call`, `\u{1f6e0}\u{fe0f} 9 tool calls`: one spelling for
/// the live line and for the expanded turn's own count, behind the hammer the
/// head is scanned by (#3046).
fn tool_count_label(count: usize) -> String {
    format!(
        "\u{1f6e0}\u{fe0f} {count} tool call{}",
        if count == 1 { "" } else { "s" }
    )
}

/// One run on a card head, drawn the way every other run on that head is
/// (#3046). The heads used to mix plain `.text_xs()` divs with `StyledText`
/// runs at `SMALL_TEXT_SIZE`, so a glyph, a word and a number sitting on one
/// line came out at two sizes and read as larger text overlapping smaller.
/// Every head text, dots included, goes through here, so no later edit can
/// split them into two sizes again.
///
/// `clamp` is the number of lines the run may take: `Some(1)` keeps a run on
/// the head's single line and ellipsises it, `None` leaves a glyph or a dot at
/// its own width.
fn head_run(text: String, colour: u32, clamp: Option<usize>) -> Div {
    let content = selectable_styled_text(
        text,
        small_style(SMALL_TEXT_SIZE, colour),
        Vec::new(),
        &[],
        None,
    );
    match clamp {
        Some(lines) => content.line_clamp(lines),
        None => content,
    }
}

/// The `\u{b7}` that divides one head segment from the next (#3046). It carries
/// the head's own colour, so it reads as punctuation inside one sentence
/// instead of as a divider between two blocks.
fn head_dot(colour: u32) -> AnyElement {
    head_run("\u{b7}".to_string(), colour, None)
        .flex_shrink_0()
        .into_any_element()
}

/// The braille cell the settled card's speaking segment carries (#3092).
///
/// The rail's own frames ([`rail_activity::frame`]), read from an origin of the
/// card's own: the rail asks for its own repaints, while the card is redrawn by
/// the window's busy tick, which the pending session keeps running. Only the
/// cadence has to match, and it does, because both read the same frame list.
fn spin_frame() -> &'static str {
    crate::rail_activity::frame(crate::rail_activity::animation_phase())
}

/// What `live_status_line` answers while a turn has nothing at all, worded for
/// the session rail's preview. The card drops it: the head's slot already shows
/// the turn working, counting the seconds, so the sentence would only repeat it
/// beside a clock (#3046).
pub(crate) const THINKING_PLACEHOLDER: &str = "OpenCrabs is thinking...";

/// The live line split into its accented lead and its muted tail (#2326).
///
/// The lead is what the turn is doing: the running call, else the last one
/// that ran, else "OpenCrabs is thinking..." while nothing has arrived at all.
/// The tail is how much it did (the call count) and the clock the terminal
/// builds with `format_turn_spinner_meta`.
pub(crate) fn live_status_line(live: &LiveTurn) -> (String, String) {
    // A stopped turn says so in the lead (#2811). The fallback below would
    // otherwise keep printing "OpenCrabs is thinking..." over a turn nobody is
    // running, which is the frozen look the report described. The tail still
    // prints, so the call count and the frozen clock stay readable.
    let mut lead = if live.stopped {
        Some("Stopped".to_string())
    } else {
        live_activity(live)
    };
    if lead.is_none()
        && live.tools.is_empty()
        && live.chunks == 0
        && live.stream.is_empty()
        && live.reasoning.is_empty()
    {
        lead = Some(THINKING_PLACEHOLDER.to_string());
    }
    let mut tail: Vec<String> = Vec::new();
    if !live.tools.is_empty() {
        tail.push(tool_count_label(live.tools.len()));
    }
    if let Some(meta) = format_turn_spinner_meta(live.elapsed_secs(), live.tokens) {
        tail.push(meta.trim().to_string());
    }
    (lead.unwrap_or_default(), tail.join(" \u{b7} "))
}

/// The line's whole text, as drawn (#2326), so a test reads exactly what the
/// user sees instead of inferring it from two halves. Test-only: the pane
/// draws the two halves separately so the lead can carry the accent colour.
#[cfg(test)]
fn live_status_text(live: &LiveTurn) -> String {
    match live_status_line(live) {
        (lead, rest) if lead.is_empty() => rest,
        (lead, rest) if rest.is_empty() => lead,
        (lead, rest) => format!("{lead} \u{b7} {rest}"),
    }
}

/// One block of the running turn, selectable while a drag is in flight. The
/// ordinal comes from the same counter the settled rows use, in build order, so
/// a drag that starts in the live card and ends in the transcript above (or the
/// other way round) stays one continuous range. Returns None when there is no
/// drag or the block carries no text, and the caller draws it the old way.
fn live_block(
    drag: Option<&Rc<CopyDrag>>,
    block: &Block,
    content_width: f32,
    row_cap: f32,
    handlers: &HashMap<String, ClickHandler>,
    remote: bool,
) -> Option<AnyElement> {
    let text = block_text(block);
    let d = drag.filter(|_| !text.trim().is_empty())?;
    let ordinal = {
        let mut texts = d.texts.borrow_mut();
        texts.push(text);
        texts.len() - 1
    };
    let selection = SelectionContext::new(d, ordinal);
    Some(
        selectable_row(
            d,
            ordinal,
            block_view(
                block,
                content_width,
                row_cap,
                handlers,
                Some(&selection),
                RowMode {
                    full: true,
                    // A live row has no stored id yet, so there is no reader
                    // handler to open: it draws whole until it settles (#3064).
                    open: None,
                    // A live turn has no clip in flight: the reply is still
                    // being written (#3092).
                    voice_pending: false,
                    remote,
                },
            ),
        )
        .into_any_element(),
    )
}

/// How much of one narration the collapsed card previews. The preview is a
/// summary line, not the paragraph: the body carries the full text once the
/// card is opened.
const COLLAPSED_NARRATION_CHARS: usize = 280;

/// The narration a collapsed card previews, char-safe clipped. Narration is the
/// card's own prose and never a chat row of its own: a busy turn speaks between
/// dozens of calls, and printing those paragraphs into the history turns one
/// card into a wall. The body still prints every paragraph in order when the
/// card is expanded.
///
/// The session rail reads it too (#2816): a card's live line leads with the
/// paragraph the newest intermediate opened with, so both surfaces clip the
/// prose the same way.
pub(crate) fn collapsed_narration(live: &LiveTurn) -> Option<String> {
    // The prose still streaming leads, and the narration behind it waits (#3190):
    // the sentence the turn is sending RIGHT NOW is what the card shows, and
    // the paragraph it already owns is what it falls back to.
    live.pending()
        .or_else(|| live.narration().last().map(Cow::Borrowed))
        .map(|text| collapsed_paragraph(&text))
        .filter(|text| !text.is_empty())
}

/// One paragraph flattened to a single line and clipped (#2731).
///
/// The paragraph is the first one the narration holds, not the whole text. A
/// turn that spoke several paragraphs used to preview all of them run together
/// on one line, so the card led with a wall of prose and the sentence the turn
/// actually opened with was buried in it. Every intermediate now previews the
/// paragraph it started with.
///
/// gpui's line_clamp shapes each newline-separated line against the budget left
/// over from the lines before it, and subtracts with overflow when an earlier
/// line already wrapped past the clamp, aborting the window. A single source
/// line is shaped once against the full budget, so collapsing every whitespace
/// run to one space removes the trigger. The rail shares the rule (#2816) so a
/// card and the pane never clip the same sentence differently.
pub(crate) fn collapsed_paragraph(text: &str) -> String {
    let mut first = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            // A blank line ends the paragraph. Leading blanks are skipped so a
            // narration that opens with one still previews its first sentence.
            if !first.is_empty() {
                break;
            }
            continue;
        }
        if !first.is_empty() {
            first.push(' ');
        }
        first.push_str(line);
    }
    fit(&first, COLLAPSED_NARRATION_CHARS)
}

/// Pointer state shared by every exact live entry.
struct LiveInteraction<'a> {
    drag: Option<&'a Rc<CopyDrag>>,
    press: &'a HashMap<LiveRow, PressHandler>,
    /// The pencil behind the user's own live rows (#2925), keyed by slot.
    edit: &'a HashMap<LiveSlot, ClickHandler>,
    /// The rewrite open inside one of them, if any.
    edit_row: Option<&'a InlineEditView>,
}

/// The body of one of the user's own live rows, or the field that replaces it
/// while its rewrite is open (#2925).
///
/// The rewrite that replaces this row belongs to ONE slot, so the caller
/// hands over the row that matches its slot and the function does not have to
/// be told which slot it is drawing: eight arguments became seven, and the
/// seventh is a value instead of a rule.
fn live_row_body(
    drag: Option<&Rc<CopyDrag>>,
    block: &Block,
    content_width: f32,
    row_cap: f32,
    handlers: &HashMap<String, ClickHandler>,
    edit_row: Option<&InlineEditView>,
    remote: bool,
) -> AnyElement {
    if let Some(editing) = edit_row {
        return inline_edit_box(editing).into_any_element();
    }
    // A live turn stays on screen often enough, and for long enough, that its
    // text has to copy like any other: while the transcript is short of a
    // finished turn the live card is the only copy of the answer the user can
    // see, so it is the only copy there is to drag.
    match live_block(drag, block, content_width, row_cap, handlers, remote) {
        Some(row) => row,
        None => block_view(
            block,
            content_width,
            row_cap,
            handlers,
            None,
            RowMode {
                full: true,
                open: None,
                voice_pending: false,
                remote,
            },
        )
        .into_any_element(),
    }
}

/// One of the user's own live rows (#2925), carrying the two affordances a
/// stored row carries: a right press opens its menu, and the pencil on hover
/// opens a field in place.
///
/// A turn in flight is exactly when the reader wants to act on what he just
/// said, so the row that says it cannot be the one row on screen with no menu
/// and no pencil. Its identity is the slot it fills, because nothing has been
/// stored under an id yet. Once the field is open the pencil goes, the same
/// way the stored row's does (#3141).
fn live_user_row(
    slot: LiveSlot,
    child: AnyElement,
    press: Option<&PressHandler>,
    edit: Option<&ClickHandler>,
    edit_row: Option<&InlineEditView>,
) -> Stateful<Div> {
    let name = live_slot_name(slot);
    // A row whose field is already open gets no second pencil on top of it:
    // the field's confirm chip lands in the corner the pencil sits in, so the
    // two would draw over each other (#3141). The stored row has carried this
    // rule since the rewrite shipped; the live row had no way to know.
    let edit = edit.filter(|_| !edit_row.is_some_and(|open| open.id == live_edit_id(slot)));
    let group = SharedString::from(format!("live-msg-hover-{name}"));
    let mut row = div()
        .id(SharedString::from(format!("live-msg-{name}")))
        .flex()
        .flex_row()
        .items_start()
        .gap_1()
        .w_full()
        .rounded_sm();
    if edit.is_some() {
        // The button is placed against the row's own box, so the row has to be
        // the containing block.
        row = row.relative().group(group.clone());
    }
    // The same block body a stored row uses, so the sent message keeps the
    // left margin and does not jump sideways when it persists (#2981).
    row = row.child(div().flex_1().min_w_0().child(child));
    if let Some(handler) = edit {
        let handler = handler.clone();
        let palette = palette::current();
        row = row.child(
            div()
                .id(SharedString::from(format!("live-msg-edit-{name}")))
                .absolute()
                .bottom(px(8.0))
                .right(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .w(rems(1.3))
                .h(rems(1.3))
                .rounded_sm()
                .bg(rgb(palette.panel_hi))
                .border_1()
                .border_color(rgb(palette.text_faint))
                .opacity(0.0)
                .group_hover(group, |d| d.opacity(1.0))
                .cursor_pointer()
                .child(crate::icon::edit_icon(palette.text_muted, 0.8))
                .on_click(move |ev, window, app| handler(ev, window, app)),
        );
    }
    // The whole row owns the right press, the same rule a stored row follows
    // (#2923): the bubble's padding and its markdown children all bubble here.
    if let Some(handler) = press {
        let handler = handler.clone();
        row = row.on_mouse_down(MouseButton::Right, move |ev, window, app| {
            handler(ev, window, app);
        });
    }
    row
}

/// The running turn, drawn with the transcript's own block grammar: the
/// question as a user bubble, tool rows with their live status, the streamed
/// answer as markdown, notices in amber. Nothing here folds: the turn has no
/// settled answer yet, and hiding the working-out would blank the pane
/// exactly when the user wants to see that something is happening.
// The running turn's frame, its content and its interaction handlers (#2972).
#[allow(clippy::too_many_arguments)]
fn live_view(
    live: &LiveTurn,
    content_width: f32,
    row_cap: f32,
    expanded: bool,
    ctx: (Option<u32>, u32),
    live_click: Option<&ClickHandler>,
    handlers: &HashMap<String, ClickHandler>,
    interaction: LiveInteraction<'_>,
    remote: bool,
) -> Div {
    let LiveInteraction {
        drag,
        press,
        edit,
        edit_row,
    } = interaction;
    let mut col = div().flex().flex_col().gap_2();
    if let Some(user) = &live.user {
        let block = Block::Msg {
            role: "user".into(),
            content: user.clone(),
            time: live_time(live.sent_at),
            placeholder: false,
            message_id: None,
            forward: None,
        };
        // The reader's own question carries its menu and its pencil while the
        // turn runs (#2925), not only once the reload turns it into a row.
        col = col.child(live_user_row(
            LiveSlot::Question,
            live_row_body(
                drag,
                &block,
                content_width,
                row_cap,
                handlers,
                edit_row.filter(|editing| editing.id == live_edit_id(LiveSlot::Question)),
                remote,
            ),
            press.get(&LiveRow::User(LiveSlot::Question)),
            edit.get(&LiveSlot::Question),
            edit_row,
        ));
    }
    for notice in &live.notices {
        // The notice words land on the messages' column (#3169): the
        // transcript spends half a rem of gutter on each side, and this pads
        // the other 16, the same rule the hint rows follow (#3124).
        col = col.child(
            div()
                .px(card_inset())
                .text_xs()
                .text_color(rgb(palette::current().amber))
                .child(SharedString::from(notice.clone())),
        );
    }
    // Queued messages the agent took between tool calls, as user rows in
    // order, so a message typed mid-turn shows up where it entered the turn
    // rather than after it (#2441).
    for (index, text) in live.injected.iter().enumerate() {
        let slot = LiveSlot::Injected(index);
        let block = Block::Msg {
            role: "user".into(),
            content: text.clone(),
            time: live_time(live.sent_at),
            placeholder: false,
            message_id: None,
            forward: None,
        };
        col = col.child(live_user_row(
            slot,
            live_row_body(
                drag,
                &block,
                content_width,
                row_cap,
                handlers,
                edit_row.filter(|editing| editing.id == live_edit_id(slot)),
                remote,
            ),
            press.get(&LiveRow::User(slot)),
            edit.get(&slot),
            edit_row,
        ));
    }
    // ONE card for the whole turn: header, body when open, footer. The three
    // loose children it replaces (a ledger, a status line below it, and a bare
    // reasoning line) are what made a busy turn unreadable (#2442).
    //
    // The card needs a turn to describe. A live turn holding only notices has
    // no question and no work, and the card answered that silence with
    // "OpenCrabs is thinking" over a spinner on a session that never sent
    // anything (#2895). The notices above still draw; the card does not.
    if live.has_turn_content() {
        // The live card is a row of the same conversation, so it takes the
        // same column the settled rows take (#2979).
        let card = live_card(live, expanded, ctx, drag, press, row_cap);
        col = col.child(match live_click {
            Some(click) => {
                let click = click.clone();
                card.on_click(move |event, window, cx| click(event, window, cx))
            }
            None => card,
        });
    }
    // The bubble under the card holds the SETTLED answer (#3190). While the
    // turn runs, the prose it is sending draws inside the card, so a bubble
    // under it would print the same words twice: once in the block and once
    // below it. The settled answer waits here until the rows take it over.
    if let Some(answer) = live
        .settled
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        let block = Block::Msg {
            role: "assistant".into(),
            content: answer.to_string(),
            time: live_time(live.answer_at.or(live.sent_at)),
            placeholder: false,
            message_id: None,
            forward: None,
        };
        col = col.child(
            match live_block(drag, &block, content_width, row_cap, handlers, remote) {
                Some(row) => row,
                None => block_view(
                    &block,
                    content_width,
                    row_cap,
                    handlers,
                    None,
                    RowMode {
                        full: true,
                        open: None,
                        voice_pending: false,
                        remote,
                    },
                )
                .into_any_element(),
            },
        );
    }
    col
}

/// The transcript pane: scrollable, opening at the bottom via the caller's
/// handle, with the empty and error states rendered honestly. Each turn folds
/// by default, exactly as in the TUI; `busy` keeps the running turn's
/// in-flight text out of the fold so the answer is never hidden while it is
/// still being written.
/// Selection uses the same blue as the active theme, with enough alpha to
/// remain visible over both role surfaces. No role-specific colour is pinned.
pub(crate) fn selection_rgba() -> u32 {
    (palette::current().blue << 8) | 0x55
}

/// What a successful copy tells the view that owns the composer (#2587).
type CopiedListener = Rc<dyn Fn(&mut App)>;

/// The dashboard owns local previews and external URL launches. The transcript
/// reports the resolved target instead of choosing a platform opener itself.
type OpenTargetListener = Rc<dyn Fn(ClickTarget, &mut App)>;

/// The press that may turn into an open (#2317): the text under the pointer,
/// the link labels on it, and the byte offset the press landed on.
///
/// Resolving at press time and opening at release is what keeps the gesture
/// honest. Opening on press would fire before a drag had a chance to start,
/// so selecting a url to copy it would also launch the browser. Only a press
/// that ends without a selection opens anything.
struct PendingClick {
    /// The drawn text the pointer was over, so a click offset can be turned
    /// back into a token without re-rendering the row.
    text: String,
    /// Link labels on that text with their destinations, already rebased onto
    /// it. A label wins over token resolution because `docs` carries no url.
    links: Vec<(Range<usize>, String)>,
    /// Byte offset into `text`, as the shaped layout reported it.
    offset: usize,
    /// Directories the press resolved against, snapshotted so a release
    /// cannot resolve against roots that moved mid-gesture (#2846).
    roots: Vec<PathBuf>,
}

impl PendingClick {
    /// The destination this press named, if any: the label it landed on
    /// first, then any path or url the token at that offset resolves to.
    fn target(&self) -> Option<ClickTarget> {
        let roots: Vec<&Path> = self.roots.iter().map(PathBuf::as_path).collect();
        let home = dirs::home_dir();
        links::target_for_click_roots(
            &self.text,
            &self.links,
            self.offset,
            &roots,
            home.as_deref(),
        )
    }

    /// What the resolver tried at this offset, for the log line a miss writes.
    ///
    /// The whole token the pointer sat inside, not the text trailing it: a
    /// click in the middle of `brain-audit-2026-11-17.md` logged
    /// `26-11-17.md`, a string no resolver ever considered (#3085). Clipped by
    /// characters, never by bytes (#2271).
    fn token(&self) -> String {
        match links::token_at_byte(&self.text, self.offset) {
            Some(token) => token.chars().take(60).collect(),
            None => "<no token>".to_string(),
        }
    }
}

/// How close two identical misses must be to count as one gesture logged
/// twice (#3085). The pairs in the report were ~300 ms apart.
const REPEAT_CLICK_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

/// Drag-to-copy over transcript rows (#2383) and their UTF-8 text ranges
/// (#2529). Each row records the text its selectable segments render. GPUI's
/// `TextLayout` turns a pointer into a byte offset; this state orders the two
/// endpoints and produces one clipboard payload for mouse release and keys.
#[derive(Default)]
pub struct CopyDrag {
    texts: RefCell<Vec<Rc<str>>>,
    /// The press under the pointer, cleared by every release (#2317).
    pending_click: RefCell<Option<PendingClick>>,
    anchor: Cell<Option<TextPoint>>,
    end: Cell<Option<TextPoint>>,
    dragging: Cell<bool>,
    /// Set by the first release of a gesture. The row under the pointer, the
    /// pane behind it and the pointer-out path all see the same mouse-up, and
    /// each used to run the whole release again: one click logged three times
    /// and refreshed the window three times (#2805).
    released: Cell<bool>,
    /// The last miss the log wrote: when, which token, and at which offset.
    /// One gesture reaches several elements, so the same miss could be
    /// written more than once and nothing on the line said whether a pair was
    /// one gesture or two (#3085). Two lines that agree on all three inside
    /// the repeat window are one gesture.
    last_miss: RefCell<Option<(std::time::Instant, String, usize)>>,
    /// Fired once a release or a copy chord actually put text on the
    /// clipboard, so the composer can say so (#2587). Empty until the view
    /// that owns the composer hands one over.
    on_copied: RefCell<Option<CopiedListener>>,
    /// Routes a resolved click through the window that owns this transcript.
    on_open_target: RefCell<Option<OpenTargetListener>>,
    /// Directories a click resolves against, nearest first (#2846).
    ///
    /// The transcript cannot reach the session's working directory on its own:
    /// it draws text, and a relative name needs a base. The view that owns the
    /// session writes it here each frame, so a `/cd` takes effect on the next
    /// repaint, and a press snapshots the list so a release cannot resolve
    /// against roots that moved mid-gesture.
    roots: RefCell<Vec<PathBuf>>,
}

impl CopyDrag {
    /// Point click resolution at the session's working directory (#2846).
    ///
    /// Called per frame by the owner, so it has to be cheap: the list is
    /// replaced only when it actually differs.
    pub fn set_roots(&self, roots: Vec<PathBuf>) {
        let mut current = self.roots.borrow_mut();
        if *current != roots {
            *current = roots;
        }
    }

    /// The roots a press should snapshot.
    fn roots_snapshot(&self) -> Vec<PathBuf> {
        self.roots.borrow().clone()
    }

    /// The owning view wires the acknowledgement here. The transcript cannot
    /// reach the composer, so the composer's parent is the only place that
    /// knows both halves of the gesture.
    pub fn set_copied_listener(&self, listener: CopiedListener) {
        *self.on_copied.borrow_mut() = Some(listener);
    }

    /// The window decides where a target opens: local files use its preview
    /// overlay, while URLs retain the system handler.
    pub fn set_open_target_listener(&self, listener: OpenTargetListener) {
        *self.on_open_target.borrow_mut() = Some(listener);
    }

    /// Tell the owner a copy landed. Only call this after a successful write:
    /// a click copies nothing and must stay silent.
    pub fn announce_copied(&self, app: &mut App) {
        let listener = self.on_copied.borrow().clone();
        if let Some(listener) = listener {
            listener(app);
        }
    }

    /// Drop the highlight. A release that copied has nothing left to keep lit
    /// (#2587); an unmoved click already holds nothing.
    pub fn clear_selection(&self) {
        self.anchor.set(None);
        self.end.set(None);
        self.dragging.set(false);
    }

    /// The release path: write the dragged text and, when it landed, drop the
    /// highlight. Returns whether the clipboard took it so the caller
    /// acknowledges exactly once.
    pub fn finish_copy(&self, app: &mut App) -> bool {
        let Some(item) = self.clipboard_item() else {
            return false;
        };
        app.write_to_clipboard(item);
        self.clear_selection();
        true
    }

    /// The one release path for a drag: end it, copy what it holds, and tell
    /// the owner so the composer can confirm. Every element that can start a
    /// drag also ends it here, because the row under the pointer is the only
    /// element guaranteed to still be hovered at mouse up. Calls after a copy
    /// find the selection already cleared, so one gesture copies once.
    pub fn release(&self, window: &mut Window, app: &mut App) {
        // One gesture, one release. gpui delivers the same mouse-up to the row
        // under the pointer, to the pane behind it and to the pointer-out
        // path, and each call ran the whole thing: the click opened once (the
        // pending press is taken) but logged and refreshed the window once per
        // element (#2805).
        if self.released.replace(true) {
            return;
        }
        self.dragging.set(false);
        let held = self.copied_text().map_or(0, |text| text.chars().count());
        let copied = self.finish_copy(app);
        crate::logging::info(&format!(
            "transcript release: selected_chars={held} copied={copied}"
        ));
        if copied {
            self.announce_copied(app);
        } else {
            // Nothing was selected, so the press was a click: open whatever it
            // landed on. A drag that copied must never also launch (#2317).
            self.open_clicked_target(app);
        }
        window.refresh();
    }

    /// Dispatch the target the press under the pointer named (#2317). Returns
    /// whether the window accepted it, so a caller can tell a miss from a hit.
    ///
    /// The pending press is taken whether or not it resolves, so one press can
    /// never open twice and a stale candidate cannot survive to the next
    /// click.
    pub fn open_clicked_target(&self, app: &mut App) -> bool {
        let Some(pending) = self.pending_click.borrow_mut().take() else {
            return false;
        };
        let Some(target) = pending.target() else {
            self.note_miss(&pending);
            return false;
        };
        crate::logging::info(&format!("transcript link: open {}", target.label()));
        let Some(listener) = self.on_open_target.borrow().clone() else {
            crate::logging::info("transcript link: no window listener attached");
            return false;
        };
        listener(target, app);
        true
    }

    /// Write the miss line for a click that resolved to nothing (#3085).
    ///
    /// Two rules keep the log readable. A click on ordinary prose named no
    /// file and no url, so it is not a miss at all and stays silent: only a
    /// token the resolver would have probed is worth a line. And one gesture
    /// reaches several elements, so the same token at the same offset inside
    /// the repeat window is the gesture already written, not a new one.
    fn note_miss(&self, pending: &PendingClick) {
        if !links::click_names_target(&pending.text, pending.offset) {
            return;
        }
        let token = pending.token();
        let now = std::time::Instant::now();
        let mut last = self.last_miss.borrow_mut();
        let repeated = match last.as_ref() {
            Some((at, last_token, last_offset)) => {
                *last_offset == pending.offset
                    && *last_token == token
                    && now.duration_since(*at) < REPEAT_CLICK_WINDOW
            }
            None => false,
        };
        if repeated {
            return;
        }
        *last = Some((now, token.clone(), pending.offset));
        drop(last);
        crate::logging::info(&format!(
            "transcript link: nothing to open at {token:?} (offset {})",
            pending.offset
        ));
    }

    fn points(&self) -> Option<(TextPoint, TextPoint)> {
        copy_select::ordered_points(self.anchor.get()?, self.end.get()?)
    }

    /// The selected rows, including one row when only its character range is
    /// selected. An unmoved click still has no range.
    fn range(&self) -> Option<(usize, usize)> {
        let (start, end) = self.points()?;
        Some((start.row, end.row))
    }

    pub fn has_selection(&self) -> bool {
        self.points().is_some()
    }

    /// The exact selected text, or None for a click or a stale row range.
    fn copied_text(&self) -> Option<String> {
        copy_select::copied_range(&self.texts.borrow(), self.anchor.get()?, self.end.get()?)
    }

    /// One payload path for release, cmd-c and ctrl-c. Tests can inspect the
    /// item without claiming that a headless test wrote the system clipboard.
    pub fn clipboard_item(&self) -> Option<gpui::ClipboardItem> {
        self.copied_text().map(gpui::ClipboardItem::new_string)
    }

    /// Intersect the selection with one rendered text segment. The segment's
    /// offset is in the row's copy text, so markdown and plain rows share the
    /// same hit-testing and highlighting rule.
    fn segment_range(&self, row: usize, start: usize, len: usize) -> Option<Range<usize>> {
        let (selection_start, selection_end) = self.points()?;
        if row < selection_start.row || row > selection_end.row {
            return None;
        }
        let row_len = self.texts.borrow().get(row)?.len();
        let selected_start = if row == selection_start.row {
            selection_start.offset
        } else {
            0
        };
        let selected_end = if row == selection_end.row {
            selection_end.offset
        } else {
            row_len
        };
        let end = start.checked_add(len)?;
        let lo = start.max(selected_start);
        let hi = end.min(selected_end);
        (lo < hi).then(|| lo - start..hi - start)
    }
}

/// Selection state threaded through one message renderer. Every selectable
/// `StyledText` is one segment; joining segments with newlines gives both the
/// copy string and a stable coordinate space for endpoint offsets.
/// One drawn text segment of a selectable row: where the segment starts in the
/// row's copy text, advanced in render order. `plain_block` and the card
/// renderers share it so a multi-line row keeps exact character offsets.
pub(crate) struct SelectionContext<'a> {
    drag: &'a Rc<CopyDrag>,
    row: usize,
    offset: Cell<usize>,
    segments: Cell<usize>,
}

impl<'a> SelectionContext<'a> {
    fn new(drag: &'a Rc<CopyDrag>, row: usize) -> Self {
        Self {
            drag,
            row,
            offset: Cell::new(0),
            segments: Cell::new(0),
        }
    }

    pub(crate) fn begin_segment(&self, len: usize) -> usize {
        let start = if self.segments.get() == 0 {
            0
        } else {
            self.offset.get() + 1
        };
        self.offset.set(start + len);
        self.segments.set(self.segments.get() + 1);
        start
    }
}

pub(crate) fn layout_offset(
    layout: &TextLayout,
    position: gpui::Point<gpui::Pixels>,
    len: usize,
) -> usize {
    match layout.index_for_position(position) {
        Ok(index) | Err(index) => index.min(len),
    }
}

/// Add a selection background without discarding markdown's existing runs.
/// Splitting at every run and selection boundary keeps ranges ordered and
/// non-overlapping, which is what `StyledText::with_default_highlights` wants.
fn highlights_with_selection(
    text_len: usize,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    selected: Option<Range<usize>>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(selected) = selected else {
        return highlights;
    };
    let mut boundaries = vec![0, text_len, selected.start, selected.end];
    for (range, _) in &highlights {
        boundaries.push(range.start);
        boundaries.push(range.end);
    }
    boundaries.retain(|offset| *offset <= text_len);
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut out = Vec::new();
    for pair in boundaries.windows(2) {
        let [start, end] = pair else { continue };
        if start == end {
            continue;
        }
        let existing = highlights
            .iter()
            .find(|(range, _)| range.start <= *start && range.end >= *end);
        let in_selection = *start >= selected.start && *end <= selected.end;
        if existing.is_none() && !in_selection {
            continue;
        }
        let mut style = existing.map(|(_, style)| *style).unwrap_or_default();
        if in_selection {
            style.background_color = Some(rgba(selection_rgba()).into());
        }
        out.push((*start..*end, style));
    }
    out
}

/// Render one real `StyledText` and retain its layout handle for pointer hit
/// testing. Text handlers stop propagation so the row-level fallback cannot
/// overwrite a precise offset with a block endpoint.
pub(crate) fn selectable_styled_text(
    text: String,
    style: TextStyle,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: &[(Range<usize>, String)],
    selection: Option<&SelectionContext>,
) -> Div {
    let accounted = text.len();
    selectable_text_segment(text, accounted, &style, highlights, links, selection)
}

/// The same, for a segment that draws less text than the row's copy string
/// accounts for (#2771). A line split around a crab picture hands each run the
/// length the whole line would have given it, so the offsets after the picture
/// still land on the characters the unsplit line put there. `accounted` only
/// moves the bookkeeping; hit testing stays inside the text that is drawn.
fn selectable_text_segment(
    text: String,
    accounted: usize,
    style: &TextStyle,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: &[(Range<usize>, String)],
    selection: Option<&SelectionContext>,
) -> Div {
    let segment_start = selection.map(|context| context.begin_segment(accounted));
    let selected = selection.and_then(|context| {
        context
            .drag
            .segment_range(context.row, segment_start?, text.len())
    });
    let highlights = highlights_with_selection(text.len(), highlights, selected);
    let styled = StyledText::new(text.clone()).with_default_highlights(style, highlights);
    let layout = styled.layout().clone();
    let base = div().child(styled);
    let Some(context) = selection else {
        return base;
    };
    let row = context.row;
    let start = segment_start.unwrap_or(0);
    let len = text.len();
    let begin = context.drag.clone();
    let extend = context.drag.clone();
    let pressed = context.drag.clone();
    let move_layout = layout.clone();
    // What the pointer is over, kept for the release so a click can open it.
    let click_text = text.clone();
    let click_links = links.to_vec();
    base.on_mouse_down(MouseButton::Left, move |event, window, cx| {
        let local = layout_offset(&layout, event.position, len);
        *pressed.pending_click.borrow_mut() = Some(PendingClick {
            text: click_text.clone(),
            links: click_links.clone(),
            offset: local,
            roots: pressed.roots_snapshot(),
        });
        let offset = start + local;
        begin.anchor.set(Some(TextPoint::new(row, offset)));
        begin.end.set(Some(TextPoint::new(row, offset)));
        begin.dragging.set(true);
        begin.released.set(false);
        crate::logging::info(&format!("transcript drag start: row={row} offset={offset}"));
        cx.stop_propagation();
        window.refresh();
    })
    .on_mouse_move(move |event, window, cx| {
        if extend.dragging.get() {
            let offset = start + layout_offset(&move_layout, event.position, len);
            extend.end.set(Some(TextPoint::new(row, offset)));
            cx.stop_propagation();
            window.refresh();
        }
    })
}

/// What a stored row answers to, and what it paints (#2613, #2750, #2826,
/// #2923).
///
/// They travel together because the caller builds every one of them from the
/// same per-row maps, and passing them loose made the builder eight arguments
/// wide, past clippy's limit.
struct RowActions<'a> {
    /// Left click on the body: opens the row, or toggles it in select mode.
    click: Option<&'a ClickHandler>,
    /// Right press anywhere on the row, padding and cards included (#2923).
    press: Option<&'a PressHandler>,
    /// The pick box state, present only while select mode is on (#2613).
    picked: Option<bool>,
    /// The pencil, on a user row that is not already being rewritten (#2826).
    edit: Option<&'a ClickHandler>,
    /// The copy mark and whether this row is the one just copied (#2750).
    /// They travel together: the handler without the state paints the wrong
    /// glyph, and the state without the handler has nothing to paint.
    copy: Option<(&'a ClickHandler, bool)>,
}

/// One stored message row: its own right-press handler and select-mode
/// checkbox (#2613).
///
/// The row owns no menu card: the open menu is drawn at the window root, at
/// the point the press landed (#2690), so it is never pushed around by the
/// row's own frame.
fn message_row(id: uuid::Uuid, child: Div, actions: RowActions<'_>) -> Stateful<Div> {
    let RowActions {
        click,
        press,
        picked,
        edit,
        copy,
    } = actions;
    // The hover group a row's edit button answers to (#2826). One name per
    // row, or hovering any message would light up every button on screen.
    let group = SharedString::from(format!("msg-hover-{id}"));
    let mut row = div()
        .id(SharedString::from(format!("msg-{id}")))
        .flex()
        .flex_row()
        .items_start()
        .gap_1()
        .w_full()
        .min_w_0()
        .rounded_sm();
    if edit.is_some() || copy.is_some() {
        // The button is placed against the row's own box, so the row has to be
        // the containing block.
        row = row.relative().group(group.clone());
    }
    if let Some(on) = picked {
        // A pick box, not a tint: the drag selector already owns background
        // tint on these rows, and two selection languages on one row would
        // read as one state with two meanings.
        row = row.child(
            div()
                .flex_none()
                .w(rems(1.1))
                .pt(px(2.0))
                .text_color(rgb(if on {
                    palette::current().teal
                } else {
                    palette::current().text_faint
                }))
                .child(SharedString::from(if on { "\u{2611}" } else { "\u{2610}" })),
        );
    }
    // The body is stateful so the row can carry its own click listener: gpui
    // hangs `on_click` off a stateful element, not a bare `Div`.
    // The body stays a block box, which is the shape it had before the
    // right-align work (#2935). It hands the bubble the whole column, so every
    // row starts at the left margin and wraps at the pane. Making it a flex
    // row pushed the excess out of the left edge instead (#2981).
    let mut body = div()
        .id(SharedString::from(format!("msg-body-{id}")))
        .flex_1()
        .min_w_0()
        .child(child);
    if let Some(handler) = click {
        let handler = handler.clone();
        body = body
            .cursor_pointer()
            .on_click(move |ev, window, app| handler(ev, window, app));
    }
    row = row.child(body);
    // A user row offers its edit on hover (#2826). It is drawn at the bubble's
    // bottom right and stays clickable while invisible, so the pointer reaches
    // it before it appears: an affordance you have to find is no affordance.
    if let Some(handler) = edit {
        let handler = handler.clone();
        let palette = palette::current();
        row = row.child(
            div()
                .id(SharedString::from(format!("msg-edit-{id}")))
                .absolute()
                .bottom(px(8.0))
                .right(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .w(rems(1.3))
                .h(rems(1.3))
                .rounded_sm()
                .bg(rgb(palette.panel_hi))
                .border_1()
                .border_color(rgb(palette.text_faint))
                .opacity(0.0)
                .group_hover(group.clone(), |d| d.opacity(1.0))
                .cursor_pointer()
                // A pencil, not the word "Edit" (#2826). A label in a box was
                // the placeholder, and the owner read it as one: every other
                // affordance on this row is a picture, so this one is too.
                .child(crate::icon::edit_icon(palette.text_muted, 0.8))
                .on_click(move |ev, window, app| handler(ev, window, app)),
        );
    }
    // An answer carries its copy on the same hover (#2750): one click puts the
    // stored markdown on the clipboard, with no menu in the way. The glyph
    // swaps to a check inside the same fixed box, so the confirmation costs
    // the row no height.
    if let Some((handler, copied)) = copy {
        let handler = handler.clone();
        let palette = palette::current();
        row = row.child(
            div()
                .id(SharedString::from(format!("msg-copy-{id}")))
                .absolute()
                .bottom(px(8.0))
                .right(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .w(rems(1.3))
                .h(rems(1.3))
                .rounded_sm()
                .bg(rgb(palette.panel_hi))
                .border_1()
                .border_color(rgb(palette.text_faint))
                .opacity(0.0)
                .group_hover(group, |d| d.opacity(1.0))
                .cursor_pointer()
                .child(if copied {
                    div()
                        .text_size(rems(0.8))
                        .text_color(rgb(palette.teal))
                        .child(SharedString::from("\u{2713}"))
                        .into_any_element()
                } else {
                    crate::icon::copy_icon(palette.text_muted, 0.8).into_any_element()
                })
                .on_click(move |ev, window, app| handler(ev, window, app)),
        );
    }
    // The whole stored row owns the right press (#2923), not just its text
    // body. Padding, structured card children and the hover-control area all
    // bubble to this same menu without changing their left-click behavior.
    if let Some(handler) = press {
        let handler = handler.clone();
        row = row.on_mouse_down(MouseButton::Right, move |ev, window, app| {
            handler(ev, window, app);
        });
    }
    row
}

/// A row with its rewrite open (#2826): the field sits where the message was,
/// so the reader edits the message in place and sends it from there. Enter in
/// the field confirms too; the composer below is never involved.
fn inline_edit_box(editing: &InlineEditView) -> Div {
    let palette = palette::current();
    let id = editing.id;
    let confirm = editing.confirm.clone();
    let cancel = editing.cancel.clone();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .w_full()
        .child(editing.editor.clone())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    div()
                        .id(SharedString::from(format!("msg-edit-cancel-{id}")))
                        .cursor_pointer()
                        .w(rems(1.4))
                        .h(rems(1.4))
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(palette.text_muted))
                        .hover(|d| d.bg(rgb(palette.panel_hi)))
                        .child(SharedString::from("\u{2715}"))
                        .on_click(move |ev, window, app| cancel(ev, window, app)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("msg-edit-confirm-{id}")))
                        .cursor_pointer()
                        .w(rems(1.4))
                        .h(rems(1.4))
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(rgb(palette.teal))
                        .text_color(rgb(palette.bg))
                        .hover(|d| d.opacity(0.9))
                        .child(SharedString::from("\u{2713}"))
                        .on_click(move |ev, window, app| confirm(ev, window, app)),
                ),
        )
}

/// The reaction chips under one stored row (#2825): the crab picture and, when
/// the row carries more than one of it, the count.
///
/// The count is drawn only above one. The table is keyed by (message, picture)
/// and a transcript row is local state with one reader, so a chip is one
/// reaction today; the number is already wired for the day a row is shared and
/// the same picture arrives from more than one reader.
fn reaction_chips(
    id: uuid::Uuid,
    reactions: &[(String, usize)],
    clicks: &HashMap<(uuid::Uuid, String), ClickHandler>,
) -> Option<Div> {
    if reactions.is_empty() {
        return None;
    }
    let palette = palette::current();
    let mut strip = div().flex().flex_row().flex_wrap().gap_1().pt_0p5();
    for (name, count) in reactions {
        let face: AnyElement = topic_icons::crab_icon(name)
            .map(|bytes| topic_icons::picture(bytes, 0.95).into_any_element())
            .unwrap_or_else(|| SharedString::from(format!(":{name}:")).into_any_element());
        let mut chip = div()
            .id(SharedString::from(format!("react-{id}-{name}")))
            .flex()
            .flex_row()
            .items_center()
            .gap_0p5()
            .px_1()
            .py_0p5()
            .rounded_full()
            .bg(rgb(palette.panel_hi))
            .border_1()
            .border_color(rgb(palette.text_faint))
            .child(face);
        if *count > 1 {
            chip = chip.child(
                div()
                    .text_xs()
                    .text_color(rgb(palette.text_muted))
                    .child(SharedString::from(count.to_string())),
            );
        }
        if let Some(pick) = clicks.get(&(id, name.clone())).cloned() {
            chip = chip
                .cursor_pointer()
                .hover(|d| d.border_color(rgb(palette.accent)))
                .on_click(move |ev, window, app| pick(ev, window, app));
        }
        strip = strip.child(chip);
    }
    Some(strip)
}

/// The crab picker a row's React item opens (#2825): the whole pack as a grid
/// of pictures, one click per cell.
///
/// It is a [`crate::menu::menu_popover`] card, the same primitive the row menu
/// uses, so it opens at the point that asked for it and snaps to the window
/// margin by the one placement rule every menu shares (#2690).
pub fn react_picker_popover(
    cells: &[(String, ClickHandler)],
    at: Point<Pixels>,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let palette = palette::current();
    let grid: Vec<Stateful<Div>> = cells
        .iter()
        .map(|(name, pick)| {
            let pick = pick.clone();
            let face: AnyElement = topic_icons::crab_icon(name)
                .map(|bytes| topic_icons::picture(bytes, 1.1).into_any_element())
                .unwrap_or_else(|| SharedString::from(format!(":{name}:")).into_any_element());
            div()
                .id(SharedString::from(format!("react-pick-{name}")))
                .flex_none()
                .p_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette.selection)))
                .child(face)
                .on_click(move |ev, window, app| pick(ev, window, app))
        })
        .collect();
    // The card is a column of rows, so the grid is one row that wraps: the
    // pack stays in the card's own frame and the card keeps its one placement
    // rule.
    let grid_row = div()
        .id("react-picker-grid")
        .flex()
        .flex_row()
        .flex_wrap()
        .max_w(rems(16.0))
        .gap_0p5()
        .children(grid);
    crate::menu::dismissible_menu_popover("react-picker", vec![grid_row], at, dismiss)
}

/// The menu card itself: one row per resolved item, drawn at the pointer that
/// opened it. It reuses the rail's card and popover so every menu is one
/// surface with one placement rule (#2690).
pub fn message_menu_popover(
    items: &[(String, ClickHandler)],
    at: Point<Pixels>,
    dismiss: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let palette = palette::current();
    let rows: Vec<Stateful<Div>> = items
        .iter()
        .map(|(label, pick)| {
            let pick = pick.clone();
            div()
                .id(SharedString::from(format!("msg-menu-{label}")))
                .px_2()
                .py_1()
                .rounded_sm()
                .cursor_pointer()
                .text_sm()
                .text_color(rgb(palette.text))
                .hover(|d| d.bg(rgb(palette.selection)))
                .child(SharedString::from(label.clone()))
                .on_click(move |ev, window, app| pick(ev, window, app))
        })
        .collect();
    // Outside presses dismiss in the capture phase (#2862). Inside presses
    // still stop at the card, so its item's click lands on mouse-up (#2613).
    crate::menu::dismissible_menu_popover("message-context-menu", rows, at, dismiss)
}

/// A row that takes part in a drag. Text segments provide exact offsets; these
/// row handlers preserve selection over padding and non-text blocks.
fn selectable_row<E: gpui::IntoElement>(
    drag: &Rc<CopyDrag>,
    ordinal: usize,
    child: E,
) -> Stateful<Div> {
    let selected = drag
        .range()
        .is_some_and(|(lo, hi)| (lo..=hi).contains(&ordinal));
    let text_len = drag.texts.borrow().get(ordinal).map_or(0, |t| t.len());
    let start = drag.clone();
    let extend = drag.clone();
    let release = drag.clone();
    // Text wraps only after GPUI receives a definite width. The selection
    // wrapper must carry the pane's width or the inner `w_full` rows resolve
    // against an auto-sized parent and keep their max-content line (#2947).
    div()
        .id(SharedString::from(format!("tblock-{ordinal}")))
        .w_full()
        .min_w_0()
        .when(selected, |d| d.bg(rgba(selection_rgba())))
        .on_mouse_down(MouseButton::Left, move |_ev, window, _app| {
            start.pending_click.borrow_mut().take();
            start.anchor.set(Some(TextPoint::new(ordinal, 0)));
            start.end.set(Some(TextPoint::new(ordinal, 0)));
            start.dragging.set(true);
            start.released.set(false);
            window.refresh();
        })
        .on_mouse_move(move |_ev, window, _app| {
            if extend.dragging.get() {
                let offset = match extend.anchor.get() {
                    Some(anchor) if anchor.row > ordinal => 0,
                    Some(anchor) if anchor.row == ordinal && anchor.offset == text_len => 0,
                    _ => text_len,
                };
                extend.end.set(Some(TextPoint::new(ordinal, offset)));
                window.refresh();
            }
        })
        // The row ends the drag it started. gpui only runs a bubble mouse-up
        // handler on a hovered hitbox, and the row under the pointer is the one
        // hitbox guaranteed to be hovered, while the pane behind it may not be.
        // A second release for the same gesture finds nothing left to copy.
        .on_mouse_up(MouseButton::Left, move |_ev, window, app| {
            release.release(window, app)
        })
        .child(child)
}

/// The visible text of a markdown block in exactly the segment order used by
/// `md_block`: table cells follow their header and rows, and every segment is
/// separated by one newline in the copy coordinate space.
fn markdown_copy_text(src: &str, flow: markdown::MdFlow) -> String {
    let mut segments = Vec::new();
    // The same parse `md_block` already did for these pixels (#2817). Calling
    // `markdown::blocks` here parsed every assistant answer a second time on
    // every paint, which on a 4 MB window was ~80 MB/s of throwaway strings
    // per pane; the cache makes the copy text free once the row has rendered.
    for block in md_blocks(src, flow).iter() {
        match block {
            // A rule paints no text, so it contributes no copy segment: an
            // empty one would add a blank line the reader never saw.
            markdown::MdBlock::Line(line) if line.rule => {}
            markdown::MdBlock::Line(line) => segments.push(line.text.clone()),
            markdown::MdBlock::Table(table) => {
                let cols = table.columns().max(1);
                for i in 0..cols {
                    segments.push(
                        table
                            .header
                            .get(i)
                            .map_or("", |cell| cell.text.as_str())
                            .to_string(),
                    );
                }
                for row in &table.rows {
                    for i in 0..cols {
                        segments.push(row.get(i).map_or("", |cell| cell.text.as_str()).to_string());
                    }
                }
            }
            markdown::MdBlock::Diagram { .. } => {
                // A diagram paints the fetched SVG, not text, so it adds no
                // copy segment.
            }
        }
    }
    segments.join("\n")
}

/// Copy text for a stored row, kept by message id (#2805).
///
/// The pane asks for every row's copy text on every paint while drag-to-copy is
/// armed, which is always. Building it means stripping markers, walking the
/// cached markdown and joining one `String` per line: 65,000 allocations for
/// the window the largest local session draws, paid again on every keystroke.
/// A stored row's text never changes, so one build per row is enough.
fn stored_copy_text(id: uuid::Uuid, role: &str, content: &str) -> Rc<str> {
    thread_local! {
        static CACHE: RefCell<HashMap<uuid::Uuid, Rc<str>>> = RefCell::new(HashMap::new());
    }
    /// Rows a window can show at once is 200; the headroom covers panes
    /// drawing side by side. Past it the map is dropped whole rather than
    /// growing without a bound.
    const CACHE_ENTRIES: usize = 1024;
    // The cached `Rc` goes out as itself, never a copy of the body: handing
    // back a fresh `String` per call re-allocated the whole window (9.8 MB for
    // the largest local session) on every keystroke, which is the cost this
    // cache exists to remove (#2805).
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&id).cloned()) {
        return hit;
    }
    // The copy path has to flatten exactly what the row paints, or a drag
    // selects bytes that are not on screen. One rule, shared with the quote
    // and the preview, so the three can never drift apart.
    let built: Rc<str> = Rc::from(visible_text(role, content).as_str());
    CACHE.with(|c| {
        let mut cache = c.borrow_mut();
        if cache.len() >= CACHE_ENTRIES {
            cache.clear();
        }
        cache.insert(id, built.clone());
    });
    built
}

/// The plain text a row copies: what the row shows, without markers or folds.
/// Assistant rows use the same visible markdown segments as the renderer so a
/// character offset never points at stripped `##` or backtick source bytes.
fn block_text(block: &Block) -> Rc<str> {
    match block {
        // A stored row never changes once written, so its copy text is built
        // once and reused (#2805). Rebuilding it per paint meant flattening the
        // whole window again on every keystroke: the markdown cache saves the
        // parse, not the per-line `String`s and the join, and the largest local
        // session has 65,000 of those lines on screen.
        Block::Msg {
            role,
            content,
            message_id: Some(id),
            ..
        } => stored_copy_text(*id, role, content),
        Block::Msg { role, content, .. } => Rc::from(visible_text(role, content).as_str()),
        Block::Thinking { content } => Rc::from(content.trim()),
        Block::Tools { calls } => {
            Rc::from(calls.iter().map(tool_line).collect::<Vec<_>>().join("\n"))
        }
        Block::CompletedPlan { plan, .. } => Rc::from(plan.copy_text().as_str()),
        Block::Marker { .. } => Rc::from(""),
    }
}

/// The row open for an in-place rewrite (#2826).
///
/// The pencil on a user row does not put the message back in the composer: it
/// opens a field inside the row itself, so the reader edits the message where
/// it stands and confirms it there. Only the owning view can mint the two
/// clicks, because they need the leaf's own context.
pub struct InlineEditView {
    /// The stored row being rewritten.
    pub id: uuid::Uuid,
    /// The field drawn in the row. Enter in it is the confirm.
    pub editor: gpui::Entity<crate::editor::Editor>,
    /// Truncate after the row and send the field's text as the next turn.
    pub confirm: ClickHandler,
    /// Close the field and leave the message as it was.
    pub cancel: ClickHandler,
}

/// What the transcript view listens to besides its turns: the attachment
/// tiles' handlers, and the drag-to-copy state of the pane that copies (#2383).
#[derive(Default)]
pub struct ViewHooks {
    pub attachments: HashMap<String, ClickHandler>,
    pub drag: Option<Rc<CopyDrag>>,
    /// The wheel over the transcript, minted by the owning view so a tick up
    /// releases its follow and a tick down re-arms it (#2698).
    pub wheel: Option<ScrollHandler>,
    /// Middle-click starts auto-scroll on this transcript (#2964). The owner
    /// supplies its session so a split leaf cannot move the window's chat.
    pub middle_click: Option<PressHandler>,
    /// Left click per stored message row, keyed by message id. Select mode
    /// mints one per row so a click toggles it. Outside the mode a message the
    /// reader typed that folds (`FOLD_AFTER_LINES` or `FOLD_BYTES`) gets one
    /// that opens it in the reader at full width (#3053, #3064); every other
    /// row stays inert (#2613).
    pub message_click: HashMap<uuid::Uuid, ClickHandler>,
    /// Right press per stored message row: opens the message menu (#2613).
    pub message_press: HashMap<uuid::Uuid, PressHandler>,
    /// The picked rows while select mode is on, or `None` when it is off.
    pub selection: Option<HashSet<uuid::Uuid>>,
    /// A left press on the transcript's own background, so an open message
    /// menu closes on a click outside it (#2613).
    pub menu_dismiss: Option<PressHandler>,
    /// The session's ctx budget, so the live card's footer can carry it the way
    /// the Telegram footer does (#2442).
    pub ctx_used: Option<u32>,
    pub ctx_max: u32,
    /// The live card's own click, minted by the caller for the same reason the
    /// folds are: only the owning view can build one.
    pub live_click: Option<ClickHandler>,
    /// Right-press per exact live entry, keyed by the row it draws (#2925):
    /// a card line, or one of the user's own rows. Main chat and split leaves
    /// both mint these against ephemeral rows.
    pub live_press: HashMap<LiveRow, PressHandler>,
    /// The pencil behind the user's own live rows (#2925), keyed by slot. A
    /// turn in flight draws its question and every message the agent took, and
    /// none of them is in `rows` yet, so their rewrite is keyed by the slot
    /// they fill instead of by a stored id.
    pub live_edit: HashMap<LiveSlot, ClickHandler>,
    /// The marker above the drawn window (#2805). A pane owns its own
    /// transcript state, so the click that loads the next window has to be
    /// minted by whichever view holds that state.
    pub older: Option<ClickHandler>,
    /// The reactions each drawn row carries, keyed by message id (#2825). The
    /// map is the pane's own, so a chip is drawn from the state the last read
    /// or toggle left behind, never from a second query.
    pub reactions: HashMap<uuid::Uuid, Vec<(String, usize)>>,
    /// The toggle behind one chip, keyed by the row and the picture on it
    /// (#2825). Only the owning view can mint one, and only a chip that is
    /// drawn needs one.
    pub reaction_click: HashMap<(uuid::Uuid, String), ClickHandler>,
    /// The edit behind one stored user row (#2826), keyed by message id. Both
    /// the window's chat and every split leaf mint these now: a pane owns its
    /// rows, so it owns their pencils and opens the field in its own row.
    pub edit: HashMap<uuid::Uuid, ClickHandler>,
    /// Whether these rows come from another machine (#3320). A paired crab's
    /// messages name ITS paths, so a tile may not decode one and a link may not
    /// resolve one against this disk: the row states the kind and the name.
    pub remote: bool,
    /// The copy behind one stored assistant row (#2750), keyed by message id.
    /// One click puts that answer's stored markdown source on the clipboard,
    /// with no menu in the way.
    pub copy: HashMap<uuid::Uuid, ClickHandler>,
    /// The row whose copy just landed, so its icon shows a check for a moment
    /// (#2750). It swaps the glyph inside the same fixed box, so the row never
    /// moves when the confirmation appears.
    pub copied: Option<uuid::Uuid>,
    /// The row whose rewrite is open (#2826). Its message is replaced by a
    /// field and two buttons, in place, and the composer is not involved.
    pub edit_row: Option<InlineEditView>,
    /// Whether this transcript's session has a spoken reply being made right
    /// now (#3092). The window holds the set; the card only asks. Only the
    /// newest turn's card draws the segment: the clip belongs to the answer
    /// that just settled, and a history full of cards claiming to be speaking
    /// would be a lie about every one of them.
    pub voice_pending: bool,
    /// Whether this transcript is following its own bottom (#3027).
    ///
    /// The owner holds the state, because only it can tell a reader who scrolled
    /// up from content that landed under a reader who did not move. The
    /// transcript needs it to know whether a row running past its box is a
    /// frame to correct or a place the reader chose to be.
    pub following: bool,
    /// Rows the caller wants under the last turn (#3139).
    ///
    /// The strips above the composer used to be siblings of the scroll
    /// container, so each one took its height from the conversation and none of
    /// them could be scrolled away. A row handed over here is a row of the
    /// conversation: it scrolls with the turns and the reader keeps the height.
    /// The order is the caller's, first handed over first drawn.
    pub trailing: Vec<AnyElement>,
}

/// The callers measure the transcript's outer box. Its `.px_2()` spends half
/// a rem on each horizontal side, so rows and attachment plans get one rem
/// less. Without this conversion a right-aligned bubble is capped to the outer
/// box and its excess escapes through the left edge (#2947).
fn transcript_content_width(outer_width: f32, rem_size: f32) -> f32 {
    (outer_width - rem_size).max(0.0)
}

/// The colour the transcript's own fill is drawn with (#2981).
///
/// It used to be `palette.bg`, which is also the colour the window paints
/// behind every pane, so a screenshot of a black chat could not say which of
/// the two was on the glass: a surface that drew its fill and lost its rows
/// and a surface that never drew at all come out the same pixel. Ten attempts
/// argued over that picture. Three points of lift per channel is invisible on
/// screen and exact under a pixel read, so the next screenshot answers the
/// question by itself, and the answer is what the witness lines cannot give:
/// whether this element painted.
pub(crate) fn surface_fill(bg: u32) -> u32 {
    let lift = |shift: u32| {
        let channel = (bg >> shift) & 0xff;
        ((channel + 3).min(0xff)) << shift
    };
    lift(16) | lift(8) | lift(0)
}

/// How close two scroll readings have to be before they describe the same
/// frame. A row that ends within this of the box's top is still showing.
const SCROLL_SLOP: f32 = 0.5;

/// Which frame the surface is showing (#2981).
///
/// A chat that reads as completely black is one of the broken ones, and each
/// needs a different answer: rows that were never built, rows behind a box with
/// no height, or rows the offset carried above the box. Naming the frame keeps
/// the correction to the one case an offset can fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame {
    /// The surface holds no rows at all: whatever the state says, nothing was
    /// put in the tree this frame.
    NoRows,
    /// Rows were drawn, but the box they are read through has no height: an
    /// ancestor took it, and the rows are clipped out whatever their offset.
    /// Correcting the offset here would spin, because no offset puts a row
    /// inside a box with nothing to put it in (#2985).
    NoBox,
    /// Rows were drawn, and every one of them sits above the box's top edge.
    /// The surface paints its own fill and nothing else.
    RowsAbove,
    /// Rows were drawn and at least one reaches the box.
    RowsInside,
}

/// Where the transcript's rows ended up, measured from the surface's own child
/// bounds instead of from its scroll maximum (#2981).
///
/// The maximum is derived from the content size the scroll container measured
/// for itself. The child bounds are the rows themselves, so the furthest one's
/// bottom is the ground truth that maximum is meant to describe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowReach {
    /// The bottom edge of the furthest drawn row, before the offset moves it.
    pub content_bottom: f32,
    /// The offset the surface is drawn at. Negative scrolls down.
    pub offset: f32,
    /// The top edge of the box the rows are read through.
    pub viewport_top: f32,
    /// The bottom edge of that box.
    pub viewport_bottom: f32,
    /// The left edge of that box. A surface whose box lost its width paints
    /// nothing at all: the fill quad has no width to draw, and the rows are
    /// clipped by the surface's own overflow mask, which is that same box. The
    /// region then reads as the window background (#2981).
    pub viewport_left: f32,
    /// The right edge of that box.
    pub viewport_right: f32,
    /// How many rows the surface holds.
    pub rows: usize,
}

impl RowReach {
    /// The furthest row's bottom as the glass sees it.
    pub fn painted_bottom(self) -> f32 {
        self.content_bottom + self.offset
    }

    /// The box's own height.
    pub fn viewport_height(self) -> f32 {
        self.viewport_bottom - self.viewport_top
    }

    /// The frame this reading describes.
    pub fn frame(self) -> Frame {
        if self.rows == 0 {
            Frame::NoRows
        } else if self.viewport_height() <= SCROLL_SLOP {
            Frame::NoBox
        } else if self.painted_bottom() < self.viewport_top - SCROLL_SLOP {
            Frame::RowsAbove
        } else {
            Frame::RowsInside
        }
    }

    /// Whether every row sits above the box, which is the frame the reader
    /// reports as a black chat.
    pub fn is_blank(self) -> bool {
        self.frame() == Frame::RowsAbove
    }

    /// Whether the furthest row still runs past the box's bottom edge.
    ///
    /// At its bottom the furthest row ends exactly where the box does, so a
    /// reading that overflows is a transcript that has not reached its own
    /// bottom yet. The reader sees that as the next row's first pixel above the
    /// composer: a line of text cut off by the edge of the conversation.
    pub fn overflows_below(self) -> bool {
        self.rows > 0
            && self.viewport_height() > SCROLL_SLOP
            && self.painted_bottom() > self.viewport_bottom + SCROLL_SLOP
    }

    /// The offset that puts the furthest row's bottom on the box's bottom.
    ///
    /// The correction is derived from the rows, never from the scroll maximum:
    /// a maximum that is too large is what produced the blank frame, so
    /// trusting it again would land in the same place and ask for another
    /// frame forever.
    pub fn bottom_offset(self) -> f32 {
        (self.viewport_bottom - self.content_bottom).min(0.0)
    }
}

/// Read where the surface's rows ended up. Called during prepaint, after the
/// container has refilled its child bounds for this frame.
///
/// The bottom is the furthest child's, never the last one's by index: the
/// container measures its content from that same span, so a bottom taken from
/// index order alone would describe a shorter column than the one the maximum
/// was built from, and the correction could scroll a mid-transcript row down to
/// the box's bottom.
pub fn row_reach(scroll: &ScrollHandle) -> RowReach {
    let rows = scroll.children_count();
    let mut content_bottom = f32::MIN;
    for ix in 0..rows {
        if let Some(bounds) = scroll.bounds_for_item(ix) {
            content_bottom = content_bottom.max(f32::from(bounds.bottom()));
        }
    }
    let viewport = scroll.bounds();
    RowReach {
        content_bottom: if rows == 0 { 0.0 } else { content_bottom },
        offset: f32::from(scroll.offset().y),
        viewport_top: f32::from(viewport.top()),
        viewport_bottom: f32::from(viewport.bottom()),
        viewport_left: f32::from(viewport.left()),
        viewport_right: f32::from(viewport.right()),
        rows,
    }
}

/// Appends the caller's trailing rows inside the transcript's own scroll
/// (#3139).
///
/// The strips above the composer used to be siblings of the scroll container,
/// so each one took its height from the conversation and none of them could be
/// scrolled away. A row appended here is a row of the conversation: it moves
/// with the turns and gives the reader their height back.
///
/// The column has already spent half a rem of gutter on each side, so the
/// wrapper adds no inset of its own and a card handed in lands on the same
/// column the messages do. `flex_none` keeps a tall card tall: a plan with eight
/// tasks scrolls rather than being squeezed into what is left of the box.
fn with_trailing(col: Stateful<Div>, trailing: Vec<AnyElement>) -> Stateful<Div> {
    trailing.into_iter().fold(col, |col, row| {
        col.child(div().flex_none().w_full().min_w_0().child(row))
    })
}

/// What a prepaint reading asks the transcript to do about its offset (#3009).
///
/// Split out of the prepaint closure so the rule that ends the frame chain can
/// be tested without a window. The chain has no screenshot: an idle window that
/// asks for every frame looks exactly like an idle window that asks for none,
/// and the only symptom is a core burning behind a window doing nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SnapStep {
    /// Nothing an offset can fix: leave it alone and ask for nothing.
    Settle,
    /// Write this offset. This frame paints it, and another frame cannot change
    /// anything, so none is asked for.
    Paint(f32),
    /// Write this offset and ask for the one extra frame that shows it.
    Repaint(f32),
}

/// The correction this reading is worth, given what the last one asked for.
///
/// `last_snap` is the offset the previous frame requested. The correction is
/// written after the container has clamped its own offset for the frame, so the
/// frame paints right, but the next prepaint clamps it straight back: the
/// maximum is derived from the content size the previous layout measured, which
/// is the number that was short to begin with (#3027). So the same correction
/// comes back needing itself, and asking for another frame then repaints the
/// same pixels at the platform's maximum rate, which is the idle burn in #3009.
/// One retry per correction is what the reader needs; the second is the loop.
pub fn snap_step(reach: RowReach, following: bool, last_snap: Option<f32>) -> SnapStep {
    // No rows, or no box to put them in: an offset fixes neither, and asking
    // for a frame here repaints the same pixels forever (#2985).
    if matches!(reach.frame(), Frame::NoRows | Frame::NoBox) {
        return SnapStep::Settle;
    }
    if !(reach.is_blank() || (following && reach.overflows_below())) {
        return SnapStep::Settle;
    }
    let wanted = reach.bottom_offset();
    if last_snap.is_some_and(|prev| (prev - wanted).abs() < SCROLL_SLOP) {
        SnapStep::Paint(wanted)
    } else {
        SnapStep::Repaint(wanted)
    }
}

// A render entry point, so its arguments are the frame it draws rather than a
// bundle a caller could assemble differently (#2972). Same shape as the other
// render fns this tree already allows.
#[allow(clippy::too_many_arguments)]
pub fn view(
    state: &TranscriptState,
    scroll: &ScrollHandle,
    live: &LiveTurn,
    busy: bool,
    content_width: f32,
    rem_size: f32,
    mut handlers: HashMap<String, ClickHandler>,
    hooks: ViewHooks,
) -> Stateful<Div> {
    let content_width = transcript_content_width(content_width, rem_size);
    // Every row takes that column, single pane and split alike (#2979). The
    // two thirds cap that used to be computed here is what broke a single-pane
    // window: it measured the bubble against a width the row never had.
    let row_cap = message_max_width(content_width);
    let ViewHooks {
        attachments: attachment_handlers,
        drag,
        wheel,
        middle_click,
        ctx_used,
        ctx_max,
        live_click,
        live_press,
        live_edit,
        message_click,
        message_press,
        selection: selected,
        menu_dismiss,
        older: older_click,
        reactions,
        reaction_click,
        edit,
        edit_row,
        copy,
        copied,
        following,
        voice_pending,
        trailing,
        remote,
    } = hooks;
    if let Some(d) = &drag {
        d.texts.borrow_mut().clear();
    }
    let mut col = div()
        // The rows are the ground truth for where the bottom is (#2981). A
        // frame that leaves every row above the box paints as nothing but the
        // surface's own fill, which is the black chat the reader reports, and
        // nothing in the window notices: the scroll maximum is what put it
        // there, so it cannot be the thing that checks. Measuring the rows and
        // snapping the furthest one onto the box's bottom corrects the frame in
        // one step, and the extra frame is what shows it, because this one
        // already planned its bounds.
        //
        // Only that one frame is corrected. A surface with no rows has nothing
        // to snap, and a surface with no height cannot be fixed by an offset at
        // all, so asking for another frame there would repaint forever without
        // changing anything.
        //
        // A frame that leaves the furthest row running PAST the box is the
        // other half of the same rule (#3027). The snap to the bottom is taken
        // from the maximum the previous layout measured, so a row that lands
        // afterwards leaves the transcript one row short of its own bottom and
        // its top pixel shows above the composer: text cut in half by the edge
        // of the conversation. Corrected only while the reader is following, so
        // a reader parked in history keeps the place they chose.
        .on_children_prepainted({
            let reach_scroll = scroll.clone();
            // The last offset this handler asked a frame for (#3009). The
            // correction is written after the container has clamped its own
            // offset for this frame, so this frame paints it correctly, but the
            // next prepaint clamps it straight back: the maximum comes from the
            // content size the previous layout measured, which is the very
            // number that was short in the first place (#3027). So the same
            // correction can be needed again immediately, and asking for
            // another frame then cannot change anything. Remembering the value
            // stops the chain at the one extra frame that shows the corrected
            // paint, instead of running back to back for as long as the window
            // is visible, which is the idle burn in #3009.
            let last_snap = Rc::new(Cell::new(None::<f32>));
            move |_children, window, _cx| {
                let reach = row_reach(&reach_scroll);
                let (wanted, again) = match snap_step(reach, following, last_snap.get()) {
                    SnapStep::Settle => {
                        last_snap.set(None);
                        return;
                    }
                    SnapStep::Paint(wanted) => (wanted, false),
                    SnapStep::Repaint(wanted) => (wanted, true),
                };
                // Written every time, because prepaint has already clamped the
                // offset back and this is the value this frame has to paint at.
                let x = reach_scroll.offset().x;
                reach_scroll.set_offset(point(x, px(wanted)));
                if again {
                    last_snap.set(Some(wanted));
                    window.request_animation_frame();
                }
            }
        })
        .id("transcript")
        .flex()
        .flex_col()
        .flex_1()
        // A floor, not zero (#2980): the strips above the composer are all
        // allowed to ask for their own height, and without this the whole
        // column was squeezed to nothing and the chat painted as an empty
        // surface. The floor is what the strips have to leave.
        .min_h(px(TRANSCRIPT_MIN_H))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .gap_2()
        // Sides on the rem scale, like every other gutter in this window
        // (#3114): the composer's rows are built from the same step, so a zoom
        // moves the whole column together instead of sliding the field off the
        // conversation.
        //
        // No bottom padding (#3114): the session's own 8 is the whole gap
        // under the last row. This box used to add 8 of its own on top of the
        // session's 12, so the last card sat 20 from the composer and 8 from
        // the card above it, and the bottom of the conversation read as a
        // wider, looser band than the conversation itself.
        .px_2()
        .pt_2()
        // The chat history's own surface takes the message bubbles' curve, not
        // the card's (#3110): it is the box the bubbles live in, so a rounder
        // corner than theirs reads as two objects stacked at the edge instead
        // of one surface. No clip here: `overflow_y_scroll` above is this
        // element's scroll, and a later `overflow_hidden` would replace it and
        // stop the transcript scrolling. The session surface around it owns the
        // clip, which is why a scrolled row can no longer paint square over the
        // arc.
        .rounded(px(MESSAGE_RADIUS))
        .bg(rgb(surface_fill(palette::current().bg)));
    // The wheel is the reader's own hand on the transcript: the owning view
    // decides whether a tick releases its follow or gives it back (#2698).
    if let Some(wheel) = wheel {
        col = col.on_scroll_wheel(move |ev, window, cx| wheel(ev, window, cx));
    }
    // The scroll container owns this gesture, so a middle press on a row or
    // on empty transcript space lands on the same anchor (#2964).
    if let Some(middle_click) = middle_click {
        col = col.on_mouse_down(MouseButton::Middle, move |ev, window, cx| {
            middle_click(ev, window, cx);
            cx.stop_propagation();
        });
    }
    // A press on the transcript's background closes the open message menu
    // (#2613). Rows that handle their own press and the menu card itself stop
    // the event before it reaches here, so this only fires for a click outside.
    if let Some(dismiss) = menu_dismiss {
        col = col.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            dismiss(ev, window, cx);
        });
    }

    if state.session.is_none() {
        col = col.child(
            div()
                .text_sm()
                .text_color(rgb(palette::current().text_muted))
                .child("Select a session to read its transcript"),
        );
        return with_trailing(col, trailing);
    }
    // A read that failed must not erase a conversation the window already
    // holds (#2981). The error used to replace the whole transcript with one
    // line, and a line that carries no text paints as the surface's own fill,
    // which is a chat that reads as completely black until something reloads
    // it. The notice now rides above the rows that are still on screen, and
    // only stands alone when there is nothing else to draw.
    if let Some(err) = &state.error
        && state.turns.is_empty()
        && live.is_empty()
    {
        col = col.child(
            div()
                .text_sm()
                .text_color(rgb(palette::current().text_muted))
                .child(err.clone()),
        );
        return with_trailing(col, trailing);
    }
    if state.turns.is_empty() && live.is_empty() {
        col = col.child(
            div()
                .text_sm()
                .text_color(rgb(palette::current().text_muted))
                .child("No messages in this session"),
        );
        return with_trailing(col, trailing);
    }

    // The same notice, above the rows that are still there. It is the reason
    // the last reload did not land, which the reader needs, and it costs the
    // conversation nothing: the rows below it are the ones already on screen.
    if let Some(err) = &state.error {
        // Same column as the messages (#3169): the transcript's half rem plus
        // this 16 puts the words where every row above them sits.
        col = col.child(
            div()
                .px(card_inset())
                .text_xs()
                .text_color(rgb(palette::current().amber))
                .child(err.clone()),
        );
    }

    if state.hidden > 0 {
        col = col.child(block_view(
            &Block::Marker {
                hidden: state.hidden,
            },
            content_width,
            row_cap,
            &attachment_handlers,
            None,
            RowMode {
                full: true,
                // A marker is not a message: it has no body to fold (#3064).
                open: None,
                voice_pending: false,
                remote,
            },
        ));
    }
    // The turns past the drawn window wait behind their own marker (#2805),
    // the same bargain the terminal's history marker makes: the window is
    // what a screen can hold, not everything that was loaded.
    let drawn = TURN_WINDOW
        .saturating_add(state.older_loaded)
        .min(state.turns.len());
    let first = state.turns.len() - drawn;
    if first > 0 {
        let marker = older_turns_marker(first);
        // The click hangs off a stateful element: gpui's `on_click` lives on
        // `StatefulInteractiveElement`, not on a bare `Div`, and a
        // `ClickHandler` is an `Rc<dyn Fn>`, which is not an `Fn`, so it
        // forwards through a closure of its own.
        col = col.child(match older_click {
            Some(handler) => marker
                .id("older-turns-marker")
                .cursor_pointer()
                .on_click(move |event, window, cx| handler(event, window, cx))
                .into_any_element(),
            None => marker.into_any_element(),
        });
    }
    // A stop-flush's kept exchange draws after every persisted turn, above
    // the card the flush opened (#3334). The session gate keeps a stopgap
    // parked for another conversation out of this one: a reload for the
    // session it belongs to clears or keeps it, a switch away only parks it.
    let pending_turn = state
        .pending_stopped
        .as_ref()
        .filter(|p| state.session == Some(p.session))
        .map(|p| &p.turn);
    let last = if pending_turn.is_some() {
        state.turns.len()
    } else {
        state.turns.len().saturating_sub(1)
    };
    // A turn still being drawn by the live card is not drawn again from the
    // rows a reload just installed: the persisted copy has the same question,
    // the same header and the same answer, and the screen showed all three
    // twice. The card owns the exchange until `live` clears.
    let live_on_screen = busy || !live.is_empty();
    let newest_is_live = live_on_screen
        && pending_turn
            .or(state.turns.last())
            .is_some_and(|turn| newest_live_turn_matches(turn, live));
    // A merged read labels its rows by topic the way Telegram's All view does
    // (#2762): the name shows once, then again whenever the topic changes. A
    // single session carries no label, so nothing is drawn there.
    let mut shown_origin: Option<&str> = None;
    for (ti, turn) in state.turns.iter().chain(pending_turn).enumerate() {
        if ti < first {
            continue;
        }
        if persisted_turn_is_hidden(ti, last, newest_is_live) {
            continue;
        }
        if let Some(origin) = turn.origin.as_deref()
            && shown_origin != Some(origin)
        {
            col = col.child(origin_divider(origin, shown_origin.is_some()));
            shown_origin = Some(origin);
        }
        let folded = !state.expanded.contains(&turn.anchor);
        let full = state.details.contains(&turn.anchor);
        // The card's head sits above the turn's first non-user row, as in the
        // TUI (#759). Everything the turn did goes inside that same box, so a
        // settled turn keeps the shape it had while it ran (#2632): the
        // question above the card, the working-out in it, the answer below.
        let header_at = match turn.blocks.first() {
            Some(Block::Msg { role, .. }) if role == "user" => 1,
            _ => 0,
        };
        let carded = turn.header.is_some();
        // The answer this turn ends on, which is the row the clip belongs to
        // (#3092). A turn that answered twice draws the block once, under the
        // answer the reader is waiting on.
        let answer_at = turn
            .blocks
            .iter()
            .rposition(|block| matches!(block, Block::Msg { role, .. } if role == "assistant"));
        let mut pre: Vec<AnyElement> = Vec::new();
        let mut body: Vec<AnyElement> = Vec::new();
        let mut post: Vec<AnyElement> = Vec::new();
        for (i, block) in turn.blocks.iter().enumerate() {
            // A folded turn hides its working-out; the running turn's answer
            // is not shown twice because the stream owns it until it settles.
            if folded && !visible_when_folded(block, turn.final_idx, i) {
                continue;
            }
            // Folding bounds working-out, never the conversation. A deliverable
            // report kept visible by the fold gets the same full-body path as
            // the turn's final assistant message (#2855), and a prompt that
            // reads in the column is drawn in full (#3053). A prompt that does
            // not read in the column folds to its opening lines behind a
            // document card (#3064); that decision lives in the bubble, because
            // only the row knows whether the click that reopens it exists.
            let full_body = !folded
                || !carded
                || (matches!(block, Block::Msg { role, .. }
                    if role == "assistant" || role == "user")
                    && visible_when_folded(block, turn.final_idx, i));
            // The click that reopens a folded prompt, taken from the map the
            // row itself answers to (#3064). The card and the row open the same
            // reader, so they must not disagree about whether one exists.
            let open_click = match block {
                Block::Msg {
                    message_id: Some(id),
                    ..
                } => message_click.get(id),
                _ => None,
            };
            // Every row here belongs to a turn the live card is NOT drawing,
            // which is why it is on screen at all. Narration and thinking stay
            // inside the card; the answer a settled turn already produced
            // draws here, and keeps drawing while the next request runs. The
            // skip used to key on `busy` alone, so the previous answer
            // disappeared for the whole duration of a new turn (#2709).
            // The copy text only exists when drag-to-copy is armed. Building it
            // unconditionally parsed every block on every paint just to answer
            // "does this carry text", for a `Div` that comes out the same
            // either way (#2817).
            let mut selectable = None;
            let copy_text = drag.as_ref().map(|_| block_text(block));
            let child: Div = match (&drag, copy_text) {
                (Some(d), Some(text)) if !text.trim().is_empty() => {
                    let ordinal = {
                        let mut texts = d.texts.borrow_mut();
                        texts.push(text);
                        texts.len() - 1
                    };
                    selectable = Some(ordinal);
                    let selection = SelectionContext::new(d, ordinal);
                    match block {
                        Block::Thinking { content } => thinking_block(content, full),
                        _ => block_view(
                            block,
                            content_width,
                            row_cap,
                            &attachment_handlers,
                            Some(&selection),
                            RowMode {
                                full: full_body,
                                open: open_click,
                                // The clip belongs to the answer of the turn
                                // that just settled, which is the newest one
                                // drawn (#3092).
                                voice_pending: voice_pending && ti == last && answer_at == Some(i),
                                remote,
                            },
                        ),
                    }
                }
                _ => match block {
                    Block::Thinking { content } => thinking_block(content, full),
                    _ => block_view(
                        block,
                        content_width,
                        row_cap,
                        &attachment_handlers,
                        None,
                        RowMode {
                            full: full_body,
                            open: open_click,
                            voice_pending: voice_pending && ti == last && answer_at == Some(i),
                            remote,
                        },
                    ),
                },
            };
            // A stored row carries its own menu anchor and pick box (#2613).
            // While select mode is on the row is not wrapped for drag-to-copy:
            // a click there toggles the row, and two gestures competing for
            // the same press would make both unreliable.
            let child: AnyElement = match block {
                Block::Msg {
                    message_id: Some(id),
                    role,
                    ..
                } => {
                    let picked = selected.as_ref().map(|picks| picks.contains(id));
                    let editing = edit_row.as_ref().filter(|editing| editing.id == *id);
                    // Only a user row is editable (#2826): an answer is the
                    // model's, and rewriting one would leave a transcript that
                    // says the model wrote something it never did. A row whose
                    // field is already open gets no second pencil on top of it.
                    let edit_click = if role.as_str() == "user" && editing.is_none() {
                        edit.get(id)
                    } else {
                        None
                    };
                    // Only an answer carries a copy (#2750): the reader's own
                    // row is something he wrote, and a second way to copy it
                    // beside the pencil would crowd a row that already has its
                    // affordance.
                    let copy_click = if role.as_str() == "assistant" {
                        copy.get(id)
                    } else {
                        None
                    };
                    let row = message_row(
                        *id,
                        // The rewrite happens inside the card (#2826): the row
                        // becomes a field with a confirm and a cancel, rather
                        // than handing the text to the composer below.
                        match editing {
                            Some(editing) => inline_edit_box(editing),
                            None => child,
                        },
                        RowActions {
                            click: message_click.get(id),
                            press: message_press.get(id),
                            picked,
                            edit: edit_click,
                            copy: copy_click.map(|handler| (handler, copied == Some(*id))),
                        },
                    )
                    .into_any_element();
                    let row = match (&drag, selectable, picked) {
                        (_, _, Some(_)) => row,
                        (Some(d), Some(ordinal), None) => {
                            selectable_row(d, ordinal, row).into_any_element()
                        }
                        _ => row,
                    };
                    // The chips a row carries sit under it, in the same
                    // column, so a reaction reads as belonging to the message
                    // above it and not to the next one (#2825).
                    match reaction_chips(
                        *id,
                        reactions.get(id).map_or(&[][..], Vec::as_slice),
                        &reaction_click,
                    ) {
                        Some(chips) => div()
                            .flex()
                            .flex_col()
                            .w_full()
                            .child(row)
                            .child(chips)
                            .into_any_element(),
                        None => row,
                    }
                }
                _ => match (&drag, selectable) {
                    (Some(d), Some(ordinal)) => {
                        selectable_row(d, ordinal, child).into_any_element()
                    }
                    _ => child.into_any_element(),
                },
            };
            // Working-out rows ride inside the card; conversation rows keep
            // their place around it (#2632).
            if !carded {
                col = col.child(child);
            } else if i < header_at {
                pre.push(child);
            } else if folded || matches!(block, Block::Msg { .. }) {
                post.push(child);
            } else {
                body.push(child);
            }
        }
        col = col.children(pre);
        if carded
            && let Some(card) = settled_card(
                turn,
                body,
                row_cap,
                // The clip belongs to the answer that just settled, which is
                // the newest turn drawn (#3092).
                voice_pending && ti == last,
            )
        {
            // The listener is per turn and used exactly here, so it is taken
            // out of the map instead of cloned.
            col = col.child(match handlers.remove(&turn.anchor) {
                Some(click) => card.on_click(move |event, window, cx| click(event, window, cx)),
                None => card,
            });
        }
        col = col.children(post);
    }
    if !live.is_empty() {
        col = col.child(live_view(
            live,
            content_width,
            row_cap,
            state.live_expanded,
            (ctx_used, ctx_max),
            live_click.as_ref(),
            &attachment_handlers,
            LiveInteraction {
                drag: drag.as_ref(),
                press: &live_press,
                edit: &live_edit,
                edit_row: edit_row.as_ref(),
            },
            remote,
        ));
    }
    // Releasing the mouse ends the drag and copies the selected range (#2383,
    // #2529). A click that never moved selects nothing, so it copies nothing
    // and says nothing. A copy that landed drops the highlight and tells the
    // composer, which is what the terminal does on release (#2587).
    if let Some(d) = drag {
        // Rows end the drag under the pointer (see `selectable_row`). The pane
        // keeps the same path as a fallback for a release over its padding and
        // for a release past its last pixel, which is still the end of the
        // drag: without it the drag stayed armed and the next click extended a
        // stale selection instead of starting a new one (#2587).
        let on_up = d.clone();
        col = col.on_mouse_up(MouseButton::Left, move |_ev, window, app| {
            on_up.release(window, app)
        });
        let on_out = d.clone();
        col = col.on_mouse_up_out(MouseButton::Left, move |_ev, window, app| {
            on_out.release(window, app)
        });
    }
    with_trailing(col, trailing)
}

/// The owner's test feedback, pinned as logic: a stored assistant row with a
/// reasoning block, a tool ledger and a final answer must expand into
/// thinking, tool status and text, in that order. Before this seat the three
/// halves were only ever read, never executed.
#[cfg(test)]
mod tests {
    use super::*;

    /// A turn's answer must never sort above its own question (#3018).
    ///
    /// A topic family merges its sessions by time, and a turn's two rows carry
    /// the same second: the assistant row is created at turn start. The tie was
    /// broken on the row id, a random uuid, so half the turns came back
    /// answer-first and the question then drew alone at the bottom of the pane,
    /// below the answer it asked for.
    #[test]
    fn a_family_turn_keeps_its_question_above_its_answer() {
        let session = uuid::Uuid::from_u128(0x3018);
        let stamp = chrono::DateTime::from_timestamp(1_795_000_000, 0).expect("a valid second");
        let mut question = Message::new(
            session,
            "user".to_string(),
            "yes fix the hook".to_string(),
            2266,
        );
        question.created_at = stamp;
        // The answer's id sorts first: this is the pair that used to invert.
        question.id = uuid::Uuid::from_u128(0xffff_0000);
        let mut answer = Message::new(
            session,
            "assistant".to_string(),
            "hook fixed".to_string(),
            2267,
        );
        answer.created_at = stamp;
        answer.id = uuid::Uuid::from_u128(0x0001);
        assert!(
            answer.id < question.id,
            "the fixture has to lose the id tie, or it proves nothing"
        );

        let mut rows = [answer, question];
        rows.sort_by_key(family_row_order);
        assert_eq!(
            rows.iter().map(|m| m.role.as_str()).collect::<Vec<_>>(),
            vec!["user", "assistant"],
            "the question opens the turn, whatever the ids say"
        );
    }

    /// The chat's own fill has to read apart from the window's (#2981). The two
    /// were the same pixel, so a screenshot of a black chat could not say
    /// whether the surface had painted and lost its rows, or had not painted at
    /// all, and every report of the bug arrived without that answer. Three
    /// points of lift is the whole difference, and it is what the next
    /// screenshot is read for.
    #[test]
    fn the_surface_fill_is_readable_apart_from_the_window_fill() {
        for bg in [0x101010u32, 0xf7f5f2, 0x000000] {
            let fill = surface_fill(bg);
            assert_ne!(fill, bg, "{bg:#08x} came back unchanged");
            for shift in [16u32, 8, 0] {
                let before = (bg >> shift) & 0xff;
                let after = (fill >> shift) & 0xff;
                assert_eq!(
                    after,
                    (before + 3).min(0xff),
                    "channel {shift} of {bg:#08x}"
                );
            }
        }
        // A channel already at the top stays there instead of wrapping.
        assert_eq!(surface_fill(0xffffff), 0xffffff);
    }

    /// A reading of the box every case below shares: the transcript sits
    /// between y 42 and y 934, so the box is 892px tall.
    fn reach(content_bottom: f32, offset: f32, rows: usize) -> RowReach {
        RowReach {
            content_bottom,
            offset,
            viewport_top: 42.0,
            viewport_bottom: 934.0,
            viewport_left: 300.0,
            viewport_right: 1_300.0,
            rows,
        }
    }

    /// The frame the reader reports as a black chat (#2981): the surface keeps
    /// its fill and its corners, and every row sits above the box, so nothing
    /// is painted inside it. The reach has to name that frame, and the
    /// correction has to land the furthest row on the box's bottom without
    /// reading the scroll maximum that produced the state.
    #[test]
    fn a_surface_drawn_past_its_rows_is_the_blank_frame() {
        let parked = reach(1_042.0, -5_000.0, 26);
        assert_eq!(parked.frame(), Frame::RowsAbove);
        assert!(
            parked.is_blank(),
            "every row is above the box, which paints as a black chat"
        );
        assert_eq!(
            parked.bottom_offset(),
            -108.0,
            "the furthest row's bottom goes on the box's bottom, not on the bogus maximum"
        );
        let corrected = RowReach {
            offset: parked.bottom_offset(),
            ..parked
        };
        assert_eq!(
            corrected.painted_bottom(),
            corrected.viewport_bottom,
            "the corrected frame ends exactly where the box does"
        );
        assert_eq!(corrected.frame(), Frame::RowsInside);
        assert!(!corrected.is_blank());
    }

    /// A frame that is merely scrolled is not a blank one. Without this the
    /// correction would fire on every ordinary frame and fight the reader.
    #[test]
    fn a_scrolled_frame_is_not_blank() {
        let reading = reach(1_042.0, -108.0, 26);
        assert_eq!(reading.frame(), Frame::RowsInside);
        assert!(!reading.is_blank());
        // A transcript at its top shows its first row, whatever the rest does.
        let top = RowReach {
            offset: 0.0,
            ..reading
        };
        assert!(!top.is_blank());
        // A row ending on the box's top edge is still that row's last pixel.
        let flush = reach(42.5, 0.0, 1);
        assert!(!flush.is_blank());
    }

    /// The other half of the bottom (#3027): a following transcript whose
    /// furthest row still runs past the box is one row short of its own bottom,
    /// and the reader sees that row's top pixels cut off above the composer.
    /// The reach has to name it, and the correction has to land the row.
    #[test]
    fn a_row_past_the_box_bottom_is_one_frame_short() {
        // The box ends at 934 and the furthest row's bottom is drawn at 958:
        // 24px of it are under the composer.
        let short = reach(1_042.0, -84.0, 26);
        assert_eq!(short.painted_bottom(), 958.0);
        assert_eq!(short.frame(), Frame::RowsInside);
        assert!(
            !short.is_blank(),
            "the row is showing, which is why this frame looks fine until the \
             reader notices the cut"
        );
        assert!(
            short.overflows_below(),
            "a row 24px past the box is the frame to correct"
        );
        let corrected = RowReach {
            offset: short.bottom_offset(),
            ..short
        };
        assert_eq!(corrected.painted_bottom(), corrected.viewport_bottom);
        assert!(!corrected.overflows_below());
    }

    /// A transcript already landed on its bottom must not be corrected again,
    /// or the correction repaints the frame forever (#3027). Its own bottom
    /// padding is what separates the last row from the edge, so the row ends
    /// above the box even when the offset is exactly the maximum.
    #[test]
    fn a_landed_transcript_is_left_alone() {
        let landed = reach(1_042.0, -108.0, 26);
        assert_eq!(landed.painted_bottom(), 934.0);
        assert!(!landed.overflows_below());
        // And one with room to spare at the top is not short of its bottom
        // either: a short conversation rests on the box's top, not its bottom.
        let short = reach(200.0, 0.0, 2);
        assert!(!short.overflows_below());
    }

    /// A surface with nothing drawn is not a blank frame to correct: the empty
    /// states draw their own line and own the surface until rows arrive. It is
    /// still worth naming, because it is the other way a chat reads as black.
    #[test]
    fn a_surface_with_no_rows_is_left_alone() {
        let empty = reach(0.0, -9_000.0, 0);
        assert_eq!(empty.frame(), Frame::NoRows);
        assert!(!empty.is_blank());
    }

    /// Rows behind a box that lost its height are a different frame, and the
    /// offset cannot reach them (#2985). Correcting here would ask for a frame
    /// that changes nothing and then ask again.
    #[test]
    fn rows_behind_a_heightless_box_are_not_corrected() {
        let collapsed = RowReach {
            content_bottom: 1_042.0,
            offset: -108.0,
            viewport_top: 42.0,
            viewport_bottom: 42.0,
            viewport_left: 300.0,
            viewport_right: 1_300.0,
            rows: 26,
        };
        assert_eq!(collapsed.viewport_height(), 0.0);
        assert_eq!(collapsed.frame(), Frame::NoBox);
        assert!(
            !collapsed.is_blank(),
            "no offset puts a row inside a box with nothing to put it in"
        );
    }

    /// Content shorter than the box belongs at the top, so the correction can
    /// never scroll a short transcript off its own first row.
    #[test]
    fn a_short_transcript_lands_at_its_top() {
        let short = reach(200.0, -900.0, 2);
        assert_eq!(short.bottom_offset(), 0.0);
        let corrected = RowReach {
            offset: 0.0,
            ..short
        };
        assert!(!corrected.is_blank());
    }

    /// The frame chain that burned a core in an idle window (#3009). The
    /// correction is written after the container clamped its own offset, so the
    /// next prepaint clamps it back and the same correction is needed again:
    /// asking for a frame every time repaints identical pixels at the platform's
    /// maximum rate for as long as the window is visible. One retry shows the
    /// corrected paint; the second is the loop.
    #[test]
    fn a_blank_frame_asks_for_one_retry_then_settles() {
        let blank = reach(1_042.0, -5_000.0, 26);
        assert!(blank.is_blank(), "every row sits above the box");
        assert_eq!(
            snap_step(blank, true, None),
            SnapStep::Repaint(-108.0),
            "the first reading is the one worth a frame"
        );
        assert_eq!(
            snap_step(blank, true, Some(-108.0)),
            SnapStep::Paint(-108.0),
            "the same correction again cannot change anything, so it paints \
             and stops"
        );
        // And it stays settled on every later frame, not just the second.
        assert_eq!(
            snap_step(blank, true, Some(-108.0)),
            SnapStep::Paint(-108.0)
        );
    }

    /// The degenerate reading that made the chain unconditional: rows are
    /// counted but no child bounds came back, so `row_reach` leaves the content
    /// bottom at `f32::MIN`, the frame reads as blank, and the correction is
    /// "offset 0" when the offset is already 0. Writing 0 over 0 changes
    /// nothing, so asking for a frame there is a loop with no visible symptom
    /// at all (#3009). It must stop on the second frame like every other
    /// correction.
    #[test]
    fn a_blank_frame_already_at_offset_zero_asks_once() {
        let nowhere = RowReach {
            content_bottom: f32::MIN,
            offset: 0.0,
            ..reach(0.0, 0.0, 26)
        };
        assert_eq!(nowhere.frame(), Frame::RowsAbove);
        assert_eq!(nowhere.bottom_offset(), 0.0, "nothing to move it to");
        assert_eq!(snap_step(nowhere, true, None), SnapStep::Repaint(0.0));
        assert_eq!(
            snap_step(nowhere, true, Some(0.0)),
            SnapStep::Paint(0.0),
            "the same no-op correction again cannot change the frame"
        );
    }

    /// The #3027 half of the same rule: a following transcript one row short of
    /// its bottom is corrected once, and the retry is where it ends.
    #[test]
    fn an_overflowing_following_frame_asks_for_one_retry_then_settles() {
        let short = reach(1_042.0, -84.0, 26);
        assert!(short.overflows_below());
        assert_eq!(snap_step(short, true, None), SnapStep::Repaint(-108.0));
        assert_eq!(
            snap_step(short, true, Some(-108.0)),
            SnapStep::Paint(-108.0)
        );
    }

    /// A reader parked in history keeps the place they chose, so the overflow
    /// correction never runs for them (#3027).
    #[test]
    fn a_parked_reader_is_never_snapped_past_the_box() {
        let short = reach(1_042.0, -84.0, 26);
        assert_eq!(snap_step(short, false, None), SnapStep::Settle);
    }

    /// Nothing drawn and nothing to draw into: both are frames an offset cannot
    /// fix, so neither asks for one (#2985).
    #[test]
    fn an_empty_surface_and_a_heightless_box_ask_for_no_frame() {
        let empty = reach(0.0, -9_000.0, 0);
        assert_eq!(empty.frame(), Frame::NoRows);
        assert_eq!(snap_step(empty, true, None), SnapStep::Settle);
        let collapsed = RowReach {
            viewport_bottom: 42.0,
            ..reach(1_042.0, -108.0, 26)
        };
        assert_eq!(collapsed.frame(), Frame::NoBox);
        assert_eq!(snap_step(collapsed, true, None), SnapStep::Settle);
    }

    /// A correction that lands somewhere new is a new correction, and it gets
    /// its own frame. Only the repeat of the same offset is the loop.
    #[test]
    fn a_correction_that_moves_again_asks_again() {
        let blank = reach(1_042.0, -5_000.0, 26);
        assert_eq!(
            snap_step(blank, true, Some(-84.0)),
            SnapStep::Repaint(-108.0),
            "a stale request from a different frame must not silence this one"
        );
    }

    /// A landed transcript settles and clears the memory of the last request,
    /// so the next genuine short frame is corrected instead of being mistaken
    /// for a repeat.
    #[test]
    fn a_landed_frame_settles_and_forgets_the_last_request() {
        let landed = reach(1_042.0, -108.0, 26);
        assert!(!landed.is_blank());
        assert!(!landed.overflows_below());
        assert_eq!(snap_step(landed, true, Some(-108.0)), SnapStep::Settle);
    }

    #[test]
    fn a_stopped_turn_keeps_only_a_reading_of_its_own() {
        let kept = TurnMetrics::measured(120, Some(4_000), 200_000, 42.0, 6)
            .expect("a turn that streamed keeps its reading");
        assert_eq!(kept.ctx_used, 4_000);
        assert_eq!(kept.ctx_max, 200_000);
        assert_eq!(kept.tps, Some(42.0));
        assert_eq!(kept.tool_calls, 6);

        // Nothing streamed: no reading of its own, and the previous turn's
        // budget must not be borrowed.
        assert!(TurnMetrics::measured(0, Some(4_000), 200_000, 42.0, 6).is_none());
        // Streamed, but the budget had not been read yet.
        assert!(TurnMetrics::measured(120, None, 200_000, 42.0, 6).is_none());
        // A zero rate is not a rate, and the record still stands.
        let quiet = TurnMetrics::measured(120, Some(4_000), 200_000, 0.0, 6)
            .expect("tokens alone still make a record");
        assert_eq!(quiet.tps, None);
    }

    /// A turn that finishes freezes its clock without claiming it was stopped
    /// (#2954). The live card used to keep counting until the reload proved the
    /// row had landed, so the span the reader watched ran past the turn's own,
    /// and `stopped` is the verdict that paints the stop glyph and the
    /// "Stopped" lead, which a finished turn must never show.
    #[test]
    fn freezing_the_clock_does_not_claim_the_turn_was_stopped() {
        let mut live = LiveTurn::default();
        live.begin("a question".to_string());
        // Backdate the start so the clock has a whole span on it.
        live.started = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
        live.freeze();
        assert!(live.stopped_at.is_some(), "the clock has an end");
        assert!(!live.stopped, "a finished turn is not a stopped turn");
        assert!(
            live.elapsed_secs() >= 5,
            "the clock reads the turn's own span: {}",
            live.elapsed_secs()
        );

        // The end is set once, so a second freeze cannot move it.
        let end = live.stopped_at;
        live.freeze();
        assert_eq!(live.stopped_at, end, "the end is set once");

        // A real stop still claims the verdict, and keeps the earlier end.
        live.stop();
        assert!(live.stopped, "a stop is a verdict");
        assert_eq!(live.stopped_at, end, "a stop after the end keeps the end");
    }

    /// The live card never paints compaction scaffold (2026-11-26 GUI leak).
    /// A question can carry the banner pasted inside it, and a restart-resume
    /// seeds `begin` from ledger rows, so the card's question text is stripped
    /// at the seam rather than trusted at every caller.
    #[test]
    fn the_live_question_never_carries_the_compaction_banner() {
        let mut live = LiveTurn::default();
        live.begin(
            "we are leaking the prompt [CONTEXT COMPACTION — DELTA SEGMENT. Obligation status: OPEN"
                .to_string(),
        );
        let shown = live.user.as_deref().expect("the question is held");
        assert!(
            !shown.contains("[CONTEXT COMPACTION"),
            "the banner never paints: {shown}"
        );
        assert!(
            shown.starts_with("we are leaking the prompt"),
            "the user's own words survive: {shown}"
        );

        // The full-context marker as the WHOLE question (the resume seed the
        // restart bug shipped): the card holds the hidden note, not the
        // summary.
        live.begin(
            "[CONTEXT COMPACTION — The conversation was automatically compacted.".to_string(),
        );
        let shown = live.user.as_deref().expect("the question is held");
        assert!(
            !shown.contains("automatically compacted"),
            "the summary body never paints: {shown}"
        );
    }

    /// Perceived brightness of a packed RGB colour, 0..=255.
    fn luma(color: u32) -> u32 {
        let r = (color >> 16) & 0xff;
        let g = (color >> 8) & 0xff;
        let b = color & 0xff;
        (r * 299 + g * 587 + b * 114) / 1000
    }

    /// The bubble's visible tone once the glass alpha lands on the canvas.
    fn over(ink: u32, canvas: u32, alpha: u32) -> u32 {
        let a = alpha.min(255);
        let mix = |shift: u32| {
            let ink = (ink >> shift) & 0xff;
            let canvas = (canvas >> shift) & 0xff;
            (ink * a + canvas * (255 - a)) / 255
        };
        (mix(16) << 16) | (mix(8) << 8) | mix(0)
    }

    /// #2947: `.px_2()` spends half a rem at each side, at every UI scale.
    #[test]
    fn transcript_width_excludes_both_horizontal_padding_sides() {
        assert_eq!(transcript_content_width(660.0, 16.0), 644.0);
        assert_eq!(transcript_content_width(660.0, 20.0), 640.0);
        assert_eq!(transcript_content_width(8.0, 16.0), 0.0);
    }

    #[test]
    fn drag_copy_segment_range_does_not_overflow_when_segment_is_past_selection() {
        let drag = CopyDrag::default();
        drag.texts.borrow_mut().push("0123456789extra".into());
        drag.anchor.set(Some(TextPoint::new(0, 0)));
        drag.end.set(Some(TextPoint::new(0, 3)));

        // A segment past the selection release point must safely return None without panicking.
        assert_eq!(drag.segment_range(0, 4, 2), None);

        // Drag with anchor 10 and end 3 normalizes to 3..10.
        let drag_rev = CopyDrag::default();
        drag_rev.texts.borrow_mut().push("0123456789extra".into());
        drag_rev.anchor.set(Some(TextPoint::new(0, 10)));
        drag_rev.end.set(Some(TextPoint::new(0, 3)));
        assert_eq!(drag_rev.segment_range(0, 12, 2), None);

        // Fully covered segment returns the exact segment range.
        assert_eq!(drag_rev.segment_range(0, 4, 3), Some(0..3));

        // Partial overlap at the start.
        assert_eq!(drag_rev.segment_range(0, 2, 3), Some(1..3));

        // Partial overlap at the end.
        assert_eq!(drag_rev.segment_range(0, 8, 4), Some(0..2));
    }

    #[test]
    fn drag_copy_within_block_has_a_visible_range_and_clipboard_payload() {
        let drag = CopyDrag::default();
        drag.texts.borrow_mut().push("select a small range".into());
        drag.anchor.set(Some(TextPoint::new(0, 7)));
        drag.end.set(Some(TextPoint::new(0, 16)));
        assert_eq!(drag.range(), Some((0, 0)));
        assert!(drag.has_selection());
        assert_eq!(drag.copied_text().as_deref(), Some("a small r"));
        assert_eq!(
            drag.clipboard_item()
                .and_then(|item| item.text())
                .as_deref(),
            Some("a small r")
        );
    }

    #[test]
    fn drag_copy_across_blocks_preserves_partial_rows_and_blank_lines() {
        let drag = CopyDrag::default();
        drag.texts
            .borrow_mut()
            .extend([Rc::from("first"), Rc::from("second"), Rc::from("third")]);
        drag.anchor.set(Some(TextPoint::new(2, 4)));
        drag.end.set(Some(TextPoint::new(0, 2)));
        assert_eq!(drag.copied_text().as_deref(), Some("rst\n\nsecond\n\nthir"));
    }

    #[test]
    fn drag_copy_cmd_and_ctrl_chords_are_equivalent() {
        assert!(copy_select::is_copy_chord("c", true, false));
        assert!(copy_select::is_copy_chord("c", false, true));
        assert!(!copy_select::is_copy_chord("c", false, false));
        assert!(!copy_select::is_copy_chord("x", true, false));
    }

    #[test]
    fn drag_copy_markdown_copy_text_matches_visible_segments() {
        assert_eq!(
            markdown_copy_text("## Head\n\nbody", markdown::MdFlow::Prose),
            "Head\nbody"
        );
        assert_eq!(
            markdown_copy_text(
                "| A | B |\n| --- | --- |\n| 1 | 2 |",
                markdown::MdFlow::Prose
            ),
            "A\nB\n1\n2"
        );
    }

    /// The ladder steps down strictly and the body stays smallest, so a
    /// heading can never look like prose again (#2521).
    #[test]
    fn headings_step_down_from_h1_to_body() {
        assert!(heading_size(1, 13.0) > heading_size(2, 13.0));
        assert!(heading_size(2, 13.0) > heading_size(3, 13.0));
        assert!(
            heading_size(3, 13.0) > heading_size(0, 13.0),
            "h3 still beats body"
        );
        assert_eq!(heading_size(0, 13.0), 13.0, "body stays 13px");
        // The ladder rides the row's own size, so a 16px user row keeps its
        // heading steps above 16 instead of dropping to the answer's scale.
        assert_eq!(heading_size(0, 16.0), 16.0);
        assert_eq!(heading_size(1, 16.0), 23.0);
        assert_eq!(heading_weight(1), gpui::FontWeight::BOLD);
        assert_eq!(heading_weight(0), gpui::FontWeight::NORMAL);
    }

    /// #2569: only the user message paints a bubble. The assistant answer is
    /// drawn straight onto the history background, so a long reply is not one
    /// more card.
    #[test]
    fn only_user_messages_paint_a_bubble_surface() {
        assert!(bubble_has_surface("user"));
        assert!(!bubble_has_surface("assistant"));
        assert!(!bubble_has_surface("system"));
        assert!(!bubble_has_surface("tool"));

        let src = include_str!("transcript.rs");
        let body = src
            .split("fn bubble(")
            .nth(1)
            .and_then(|rest| rest.split("/// The files").next())
            .expect("message bubble renderer");
        let (shared, guarded) = body
            .split_once("if bubble_has_surface(role)")
            .expect("the user-only surface guard");
        assert!(
            !shared.contains(".bg("),
            "the shared column stays transparent for every role"
        );
        assert!(
            guarded.contains(".bg(glass_fill(message_surface(role)))"),
            "the user surface is painted behind the guard"
        );
    }

    /// #2569: the user bubble is a neutral step off the history canvas, lighter
    /// on dark themes and darker on light ones, and it never borrows a role
    /// accent, so no hue is introduced.
    #[test]
    fn the_user_bubble_is_a_neutral_step_off_the_history_canvas() {
        let dark = palette::ORGN;
        let light = palette::Palette {
            bg: 0xf5f5f5,
            panel: 0xffffff,
            ..dark
        };
        // A non-default light palette proves the direction follows the canvas
        // rather than one hardcoded theme.
        let warm_light = palette::Palette {
            bg: 0xfaf4e8,
            panel: 0xfffdf8,
            ..dark
        };

        for (label, p) in [("dark", dark), ("light", light), ("warm light", warm_light)] {
            let surface = message_surface_for(&p, "user");
            assert!(
                surface <= 0x00ff_ffff,
                "{label}: the surface stays valid RGB, got {surface:#08x}"
            );
            assert_ne!(surface, p.bg, "{label}: the bubble has a visible step");
            let canvas = luma(p.bg);
            let bubble = luma(surface);
            assert!(
                bubble.abs_diff(canvas) <= 20,
                "{label}: the step stays subtle, {bubble} against {canvas}"
            );
            if palette_is_dark(p.bg) {
                assert!(
                    bubble > canvas,
                    "{label}: the bubble lifts off a dark canvas, {bubble} against {canvas}"
                );
            } else {
                assert!(
                    bubble < canvas,
                    "{label}: the bubble sinks into a light canvas, {bubble} against {canvas}"
                );
            }
            // The glass thins the fill, so check the composite at the most
            // transparent stop: the step must still be visible and still point
            // the same way.
            let visible = luma(over(
                surface,
                p.bg,
                opencrabs::ui_core::card::GLASS_ALPHA_BOTTOM,
            ));
            assert!(
                visible.abs_diff(canvas) >= 6,
                "{label}: the glassed step stays visible, {visible} against {canvas}"
            );
            assert!(
                visible.abs_diff(canvas) <= 20,
                "{label}: the glassed step stays subtle, {visible} against {canvas}"
            );
            if palette_is_dark(p.bg) {
                assert!(
                    visible > canvas,
                    "{label}: the glassed bubble lifts off a dark canvas, {visible} against {canvas}"
                );
            } else {
                assert!(
                    visible < canvas,
                    "{label}: the glassed bubble sinks into a light canvas, {visible} against {canvas}"
                );
            }
        }

        // Recolouring every role accent must not move the surface: the bubble
        // is depth, not colour.
        let recoloured = palette::Palette {
            blue: 0x00ff00,
            green: 0xff00ff,
            amber: 0x123456,
            ..dark
        };
        assert_eq!(
            message_surface_for(&dark, "user"),
            message_surface_for(&recoloured, "user"),
            "the bubble does not read role colours"
        );
        assert_eq!(message_surface_for(&dark, "assistant"), dark.bg);
    }

    /// #2569: the bubble keeps its inner breathing room, readable user text,
    /// and an attachment budget that excludes the bubble's own padding.
    /// #2571: its corner is the message token, tighter than a card.
    #[test]
    fn message_bubbles_pad_and_shrink_attachment_budget() {
        let src = include_str!("transcript.rs");
        // The bubble's own body, not the stretch of file after it: the fold
        // tile that follows carries the card radius on purpose (#3064), and it
        // belongs to its own function.
        let bubble = src
            .split("fn bubble(")
            .nth(1)
            .and_then(|rest| rest.split("\nfn ").next())
            .expect("message bubble renderer");
        assert!(bubble.contains(".rounded(px(MESSAGE_RADIUS))"));
        assert!(!bubble.contains(".rounded(px(CARD_RADIUS))"));
        assert!(bubble.contains(".px(px(MESSAGE_PAD_X))"));
        assert!(bubble.contains(".py(px(MESSAGE_PAD_Y))"));
        assert!(bubble.contains("glass_fill(message_surface(role))"));
        assert!(bubble.contains("(max_width - 2.0 * MESSAGE_PAD_X).max(0.0)"));
        // The call carries the remote flag now, so rustfmt writes it across
        // lines; the pin compares the source with its whitespace collapsed, or
        // it reads as a broken renderer when only the layout moved.
        let flat: String = bubble.split_whitespace().collect();
        assert!(flat.contains("history_attachments(&paths,attachment_width,handlers,remote"));
        const {
            assert!(USER_TEXT_SIZE > PLAIN_TEXT_SIZE);
        }
    }

    /// #2979: every row takes the column it is painted into, single pane and
    /// split alike. The two thirds cap is gone: in a single pane it measured
    /// the bubble against a width the row never had, so the column collapsed to
    /// a few pixels and the text wrapped one glyph per line, while the same row
    /// in a split, which took no cap, drew correctly.
    #[test]
    fn every_row_takes_the_whole_column() {
        assert_eq!(
            message_max_width(600.0),
            600.0,
            "a row may use the whole column"
        );
        assert_eq!(
            message_max_width(0.0),
            0.0,
            "an unmeasured window gives no width rather than going negative"
        );
    }

    /// #2976: `max_w` and `max_w_full` are the same setter, both writing
    /// `max_size.width` (`gpui-macros-0.2.2/src/styles.rs`), so a percentage max
    /// placed after the pixel cap silently replaced it. The bubble then had no
    /// usable cap: a percentage max is ignored while a row is measured, so the
    /// column sized to max-content and painted one endless line. The cap must
    /// be the only max on that column, and a user row must not stretch it.
    ///
    /// #2978: the cap is the caller's, and it is absent in a split window,
    /// where the row's own width is the measure.
    ///
    /// #2981: the column must declare no width at all. #2979 added a
    /// full-width declaration to it, a percentage width on a parent whose
    /// width is still indefinite while the row is measured, and the row then
    /// wrapped far taller than its text. The pre-#2935 shape had no width
    /// declaration on this column and this test keeps it that way.
    ///
    /// The row body is a block box again too. The right-align work made it a
    /// flex row pushed to its end, so a row wider than the pane lost its own
    /// start at the left edge and the reader scrolled through blank height
    /// (#2981).
    #[test]
    fn the_bubble_max_is_the_pixel_cap_and_nothing_after_it() {
        let src = include_str!("transcript.rs");
        let bubble = src
            .split("fn bubble(")
            .nth(1)
            .and_then(|rest| rest.split("/// A forwarded copy").next())
            .expect("message bubble renderer");
        assert!(
            !bubble.contains(".w_full()"),
            "the bubble column takes its content width, never the row's"
        );
        assert!(bubble.contains(".when(row_cap > 0.0, |d| d.max_w(px(row_cap)))"));
        // Comments in the body name the helper that used to follow the cap, so
        // the scan reads code lines only.
        let code = bubble
            .lines()
            .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code.contains("max_w_full"),
            "a percentage max overwrites the pixel cap on the same field"
        );
        let row = src
            .split("fn message_row(")
            .nth(1)
            .and_then(|rest| rest.split("fn inline_edit_box(").next())
            .expect("message row");
        assert!(
            !row.contains("justify_end") && !row.contains("mine"),
            "a stored row keeps the left margin and its body stays a block box"
        );
        let live = src
            .split("fn live_user_row(")
            .nth(1)
            .and_then(|rest| rest.split("fn live_view(").next())
            .expect("live user row");
        assert!(
            !live.contains("justify_end"),
            "a sent row keeps the left margin too"
        );
    }

    /// #2977: gpui only wraps a run of text that was measured against a
    /// definite width (`gpui-0.2.2/src/elements/text.rs`), so a tool row's text
    /// needs a width of its own before it can break at all. Three lines is
    /// where a command stops, in the card and in the live card alike.
    #[test]
    fn tool_rows_take_a_width_and_wrap_to_three_lines() {
        let src = include_str!("transcript.rs");
        let ledger = src
            .split("fn tools_block(")
            .nth(1)
            .and_then(|rest| rest.split("/// One call's drawn text").next())
            .expect("tool ledger");
        for needle in [".flex_1()", ".min_w_0()", ".line_clamp(3)"] {
            assert!(ledger.contains(needle), "tool rows must carry {needle}");
        }
        let live = src
            .split("fn live_card_line(")
            .nth(1)
            .and_then(|rest| rest.split("fn live_card(").next())
            .expect("live card line");
        assert!(live.contains(".line_clamp(3)"));
    }

    /// #2571: only the message surface gets the tighter corner. The shared card
    /// and Seeker radii keep their values, so no other panel, table, ledger,
    /// composer, sidebar or plan strip moves with the chat change.
    ///
    /// #2618: the live card is the same surface, painted before the turn
    /// persists, so it takes the message radius too. The settled card it turns
    /// into keeps it, or the corner visibly jumps the moment a turn finishes.
    /// Three uses, all the message surface.
    #[test]
    fn only_the_message_surface_uses_the_tighter_radius() {
        let src = include_str!("transcript.rs");
        const {
            assert!(MESSAGE_RADIUS < CARD_RADIUS);
            assert!(opencrabs::ui_core::card::SEEKER_RADIUS > CARD_RADIUS);
        }
        assert_eq!(MESSAGE_RADIUS, 12.0);
        assert_eq!(CARD_RADIUS, 24.0);
        assert_eq!(opencrabs::ui_core::card::SEEKER_RADIUS, 32.0);
        // The token is declared once and applied where a message is painted:
        // the settled bubble, the settled card and the live card that becomes
        // it, and the session card that clips them all (#3110). Every other
        // rounded surface in this file still reads CARD_RADIUS. Count on the
        // production half only: this file includes itself, so the literals in
        // this test would otherwise match themselves.
        let production = src
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("production source before the test module");
        assert_eq!(production.matches("const MESSAGE_RADIUS").count(), 1);
        let message_radius_uses = production
            .lines()
            .filter(|line| line.contains("px(MESSAGE_RADIUS)"))
            .count();
        assert_eq!(
            message_radius_uses, 4,
            "the bubble, the settled card, the live card and the session card apply the message radius, found {message_radius_uses} uses"
        );
        let settled = production
            .split("fn settled_card(")
            .nth(1)
            .and_then(|rest| rest.split("fn live_card(").next())
            .expect("settled turn card body");
        assert!(
            settled.contains(".rounded(px(MESSAGE_RADIUS))"),
            "the settled card keeps the radius the live card painted"
        );
        let live = production
            .split("fn live_card(")
            .nth(1)
            .and_then(|rest| rest.split("fn live_card_footer(").next())
            .expect("live card body");
        assert!(
            live.contains(".rounded(px(MESSAGE_RADIUS))"),
            "the live card takes the message radius"
        );
        assert!(
            !live.contains(".rounded(px(CARD_RADIUS))"),
            "the live card must not keep the pudgy card radius"
        );
        let cell = src
            .split("fn attachment_cell(")
            .nth(1)
            .and_then(|rest| rest.split("/// The last cell").next())
            .expect("attachment cell");
        assert!(
            cell.contains(".rounded(px(CARD_RADIUS))"),
            "attachment tiles keep the card radius"
        );
    }

    /// #2639: the working-out rows are rows, not boxes. The panels nested a
    /// card-radius (24) surface inside a card that draws the message radius
    /// (12), so the inner corners were twice as round as the outer ones, and
    /// every ledger painted its own fill on top of the card's.
    #[test]
    fn the_working_out_rows_draw_no_inner_panel() {
        let src = include_str!("transcript.rs");
        let production = src
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("production source before the test module");
        for (name, end) in [
            ("fn thinking_block(", "/// A tool ledger:"),
            ("fn tools_block(", "/// One call's status mark"),
        ] {
            let body = production
                .split(name)
                .nth(1)
                .and_then(|rest| rest.split(end).next())
                .unwrap_or_else(|| panic!("{name} body"));
            for forbidden in [".rounded(", ".bg(", ".border_", ".p_3()"] {
                assert!(
                    !body.contains(forbidden),
                    "{name} must not draw {forbidden}: the card owns the frame"
                );
            }
        }
        assert!(
            !production.contains("\u{b7} thinking \u{b7}"),
            "the reasoning block lost its caption"
        );
    }

    /// #2796: the picture is painted from the square cache, so the radius it is
    /// given lands on a quad that is exactly the tile's box. #2536 gave the
    /// picture the concentric radius but left `Cover` painting a larger quad,
    /// so the arc sat outside the tile's and its test, which only looked for
    /// the string, stayed green over a tile that still bled.
    #[test]
    fn attachment_media_clips_inside_the_card_radius() {
        let src = include_str!("transcript.rs");
        let cell = src
            .split("fn attachment_cell(")
            .nth(1)
            .and_then(|rest| rest.split("/// The last cell").next())
            .expect("attachment cell");
        assert!(cell.contains(".rounded(px(CARD_RADIUS))"));
        assert!(cell.contains(".overflow_hidden()"));
        assert!(
            cell.contains("crate::thumbs::picture(") && cell.contains("px(concentric_radius(1.0))"),
            "the tile paints the square crop at the concentric radius"
        );
        // The comment above the call names `Cover` while explaining why it was
        // wrong, so the guard has to read code rather than prose. Same trap the
        // #2793 scans hit, one layer down.
        let code = cell
            .lines()
            .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code.contains("Cover"),
            "a cover fit paints outside the tile, whatever radius it is given"
        );
        assert_eq!(concentric_radius(1.0), CARD_RADIUS - 1.0);
    }

    /// The stored-rows split with nothing remembered, which is what most
    /// seats here exercise. Metrics have their own seats.
    fn turns(rows: &[Message], total: i64) -> (usize, Vec<Turn>) {
        turns_with_origins(rows, total, &HashMap::new(), &HashMap::new())
    }

    fn row(role: &str, content: &str, sequence: i32) -> Message {
        Message::new(
            uuid::Uuid::nil(),
            role.to_string(),
            content.to_string(),
            sequence,
        )
    }

    fn completed_history_row(sequence: i32, task_count: usize) -> Message {
        use opencrabs::tui::plan::{PlanDocument, PlanStatus, PlanTask, TaskStatus, TaskType};

        let session_id = uuid::Uuid::new_v4();
        let mut plan = PlanDocument::new(session_id, "Ship GUI history".to_string());
        plan.status = PlanStatus::Active;
        for order in 1..=task_count {
            let mut task = PlanTask::new(
                order,
                format!("Resolved task {order}"),
                "description".to_string(),
                TaskType::Test,
            );
            task.status = if order % 2 == 0 {
                TaskStatus::Skipped
            } else {
                TaskStatus::Completed
            };
            plan.add_task(task);
        }
        let content = serde_json::to_string(&CompletedPlanPayload { version: 1, plan })
            .expect("completed plan fixture serializes");
        let mut message = row(PLAN_COMPLETED_ROLE, &content, sequence);
        message.id = uuid::Uuid::new_v4();
        message.session_id = session_id;
        message
    }

    /// Every block of every turn, in order, which is what the pre-fold pane
    /// drew and what the ordering seats below assert on.
    fn flat(rows: &[Message], total: i64) -> Vec<Block> {
        turns(rows, total)
            .1
            .into_iter()
            .flat_map(|t| t.blocks)
            .collect()
    }

    #[test]
    fn gui_completed_plan_history_decodes_after_answer_in_older_turn() {
        let completed = completed_history_row(3, 8);
        let completed_id = completed.id;
        let rows = [
            row("user", "ship it", 1),
            row("assistant", "Final answer", 2),
            completed,
            row("user", "next question", 4),
        ];

        let (_, turns) = turns(&rows, 4);
        assert_eq!(turns.len(), 2, "the next user row opens a new turn");
        let older = &turns[0];
        assert_eq!(older.final_idx, Some(1));
        assert!(matches!(
            &older.blocks[1],
            Block::Msg { role, content, .. }
                if role == "assistant" && content == "Final answer"
        ));

        let (card_index, message_id, plan) = older
            .blocks
            .iter()
            .enumerate()
            .find_map(|(index, block)| match block {
                Block::CompletedPlan { message_id, plan } => Some((index, *message_id, plan)),
                _ => None,
            })
            .expect("valid durable row becomes a completed-plan block");
        assert_eq!(card_index, 2, "the checklist follows the final answer");
        assert_eq!(message_id, completed_id);
        assert_eq!(plan.tasks.len(), 8);
        assert_eq!(plan.header(), "Plan · Ship GUI history · 8 tasks · 100%");

        let text = block_text(&older.blocks[card_index]);
        for order in 1..=8 {
            assert!(
                text.contains(&format!("☑ {order}. Resolved task {order}")),
                "historical rendering must not window task {order}: {text}"
            );
        }
        assert!(text.ends_with(opencrabs::ui_core::plan_history::COMPLETED_PLAN_FOOTER));
        assert!(!text.contains("\"tasks\""));
        assert!(!text.contains("session_id"));
    }

    #[test]
    fn gui_completed_plan_history_fold_and_copy_keep_full_checklist() {
        let rows = [
            row("user", "ship it", 1),
            row("assistant", "Final answer", 2),
            completed_history_row(3, 8),
        ];
        let (_, turns) = turns(&rows, 3);
        let turn = &turns[0];
        let card_index = turn
            .blocks
            .iter()
            .position(|block| matches!(block, Block::CompletedPlan { .. }))
            .expect("completed card exists");

        assert!(visible_when_folded(
            &turn.blocks[card_index],
            turn.final_idx,
            card_index
        ));
        assert!(
            turn.header.is_none(),
            "a read-only card is not a hidden working-out step"
        );

        let copied = block_text(&turn.blocks[card_index]);
        assert!(copied.contains("☑ 7. Resolved task 7"));
        assert!(copied.contains("☑ 8. Resolved task 8"));
        assert!(copied.ends_with("Plan completed and archived."));
        assert!(!copied.contains("\"plan\""));

        let drag = CopyDrag::default();
        drag.texts.borrow_mut().push(copied.clone());
        drag.anchor.set(Some(TextPoint::new(0, 0)));
        drag.end.set(Some(TextPoint::new(0, copied.len())));
        assert_eq!(
            drag.clipboard_item()
                .and_then(|item| item.text())
                .as_deref(),
            Some(&*copied),
            "drag copy returns the visible checklist, never stored JSON"
        );
    }

    #[test]
    fn gui_completed_plan_history_malformed_rows_never_render_json() {
        let malformed = row(
            PLAN_COMPLETED_ROLE,
            "{\"secret\":\"GUI-PLAN-JSON-SENTINEL\"}",
            2,
        );
        assert!(row_blocks(&malformed, None).is_empty());

        let mut unsupported = completed_history_row(3, 2);
        unsupported.content = unsupported
            .content
            .replace("\"version\":1", "\"version\":2");
        assert!(row_blocks(&unsupported, None).is_empty());

        let blocks = flat(&[row("user", "question", 1), malformed], 2);
        assert_eq!(blocks.len(), 1, "only the ordinary user row remains");
        assert!(!block_text(&blocks[0]).contains("GUI-PLAN-JSON-SENTINEL"));
    }

    /// #2756: a seed that still sits in the ledger must not paint. The plan
    /// approval prompt is uppercase and the old filter only knew the title
    /// case spelling, so 145 of them rendered as user bubbles.
    #[test]
    fn gui_transcript_never_paints_an_internal_seed() {
        for seed in [
            "[SYSTEM: PLAN APPROVED] The user approved the checklist.",
            "[System: You just rebuilt yourself from source and restarted]",
        ] {
            assert!(
                row_blocks(&row("user", seed, 1), None).is_empty(),
                "{seed} is scaffolding, not a conversation row"
            );
        }
        // A message the user typed is still a row of its own.
        assert_eq!(row_blocks(&row("user", "hello", 1), None).len(), 1);
    }

    /// #3456: a question a paired app sent over A2A says so on its bubble,
    /// and a question typed here does not.
    #[test]
    fn a_remote_question_is_labelled_with_its_origin() {
        let header = |origin: Option<&str>| {
            let mut m = row("user", "what is on the tv", 1);
            m.origin = origin.map(str::to_string);
            match row_blocks(&m, None).into_iter().next() {
                Some(Block::Msg { time, .. }) => time,
                _ => panic!("the question drew no bubble"),
            }
        };
        assert!(
            header(Some("a2a")).ends_with("via Crab Remote"),
            "{}",
            header(Some("a2a"))
        );
        assert!(!header(None).contains("via"), "{}", header(None));
    }

    /// #3052: a phantom iteration persisted by a model that streams its chain
    /// inline carries the blocked marker and nothing else the split used to
    /// look for, so the row painted both markers and the narration they guard.
    #[test]
    fn gui_phantom_blocked_row_never_paints_its_markers() {
        let content = "<!-- phantom_blocked=1 -->\n\n\
                       Committed `abc1234` on shared main.\n\n\
                       <!-- /phantom_blocked=1 -->\n";
        let blocks = row_blocks(&row("assistant", content, 1), None);
        assert!(
            !blocks.is_empty(),
            "the blocked section still renders as a folded step"
        );
        for block in &blocks {
            let text = block_text(block);
            assert!(
                !text.contains("phantom_blocked"),
                "marker leaked into the row: {text}"
            );
            assert!(
                !matches!(block, Block::Msg { .. }),
                "blocked narration must never become a message row: {text}"
            );
        }
        let folded = blocks.iter().find_map(|block| match block {
            Block::Thinking { content } => Some(content.clone()),
            _ => None,
        });
        let folded = folded.expect("the blocked section folds into a thinking block");
        assert!(folded.contains(reasoning_split::BLOCKED_LABEL));
        assert!(folded.contains("Committed `abc1234` on shared main."));
    }

    /// The card's narration lines, in order, so a test reads the words the
    /// pane paints instead of the buffer they came from.
    fn narration_lines(live: &LiveTurn) -> Vec<String> {
        live_card_lines(live)
            .into_iter()
            .filter_map(|(_, line)| match line {
                LiveCardLine::Narration(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    /// The settle test measures the session, not the window (#2705): a
    /// conversation past `WINDOW` rows keeps growing in the ledger while the
    /// windowed turn count stays flat.
    #[test]
    fn row_total_counts_the_rows_the_window_hid() {
        let state = TranscriptState {
            hidden: 135,
            rows: vec![row("user", "in the window", 1)],
            ..Default::default()
        };
        assert_eq!(
            state.row_total(),
            136,
            "the total the ledger reports is what a settle test has to read"
        );
    }

    #[test]
    fn preview_handlers_cover_the_live_turn() {
        // #2395: the live turn draws its user rows through the same block
        // renderer as stored turns, so those tiles need the same handlers.
        // Counting only stored rows left a picture sent a second ago tiled
        // but dead until the turn settled.
        let state = TranscriptState {
            turns: turns(&[row("user", "old <<IMG:/tmp/old.png>>", 1)], 1).1,
            ..Default::default()
        };
        // A queued message the agent took mid-turn is drawn as a user row too,
        // and it can carry the same file as the stored turn behind it.
        let live = LiveTurn {
            user: Some("fresh <<IMG:/tmp/fresh.png>>".to_string()),
            injected: vec!["queued <<IMG:/tmp/old.png>>".to_string()],
            ..Default::default()
        };

        let keys = attachment_paths_with_live(&state, &live);
        assert!(
            keys.iter().any(|k| k.ends_with("old.png")),
            "a stored tile keeps its handler"
        );
        assert!(
            keys.iter().any(|k| k.ends_with("fresh.png")),
            "the live row's tile gets one too"
        );
        assert_eq!(
            keys.iter().filter(|k| k.ends_with("old.png")).count(),
            1,
            "a path shown twice is listed once, so one handler serves both tiles"
        );
    }

    #[test]
    fn intermediate_text_is_not_appended_twice() {
        // The provider sends the same narration as streamed chunks and again
        // as intermediate text. Both paths land in the card, and the paragraph
        // must appear once (#2442).
        let mut live = LiveTurn::default();
        live.begin("question".into());
        live.note_chunk_at("Checking the parser now.", std::time::Instant::now());
        live.push_narration("Checking the parser now.");
        assert_eq!(
            live.stream, "",
            "the streamed copy moved into the card instead of staying in the answer"
        );
        assert_eq!(
            narration_lines(&live),
            vec!["Checking the parser now.".to_string()],
            "the paragraph appears once"
        );

        // New narration becomes its own card entry.
        live.push_narration("And the writer.");
        assert_eq!(
            narration_lines(&live),
            vec![
                "Checking the parser now.".to_string(),
                "And the writer.".to_string()
            ],
            "the card keeps both paragraphs, in the order they arrived"
        );

        // Reasoning takes the same guard.
        live.push_reasoning_at("think about it", std::time::Instant::now());
        live.push_reasoning_at("think about it", std::time::Instant::now());
        assert_eq!(live.reasoning, "think about it");

        // Anything still streaming when a tool starts is narration, so it
        // joins the card before the row rather than leaking into the answer.
        live.note_chunk_at("one more line", std::time::Instant::now());
        live.push_tool(ToolCall::running("bash".into(), "bash: ls".into()));
        assert_eq!(
            narration_lines(&live),
            vec![
                "Checking the parser now.".to_string(),
                "And the writer.".to_string(),
                "one more line".to_string()
            ],
            "the pending stream flushed into the card"
        );
        assert_eq!(live.stream, "", "the answer bubble starts clean");
    }

    /// #3043: the copy of the narration is cut from wherever it sits in the
    /// pending stream, not only from its end.
    ///
    /// Cutting the end alone left the paragraph on screen twice whenever the
    /// turn streamed anything after it: the card's head previewed the sentence
    /// and the answer bubble under the card drew it again. What the turn really
    /// answered is not touching, before or after the copy.
    #[test]
    fn the_narration_copy_is_cut_wherever_it_sits_in_the_stream() {
        let now = std::time::Instant::now();
        let mut live = LiveTurn::default();
        live.begin("question".into());
        live.note_chunk_at(
            "Checking the parser now.\nThe parser is fine, moving on.",
            now,
        );
        live.push_narration("Checking the parser now.");
        assert_eq!(
            live.stream, "The parser is fine, moving on.",
            "only the paragraph the card owns leaves the stream"
        );

        // And the other way round: the answer ran ahead of the paragraph.
        let mut ahead = LiveTurn::default();
        ahead.begin("question".into());
        ahead.note_chunk_at("Padding before. Then the sentence.", now);
        ahead.push_narration("Then the sentence.");
        assert_eq!(
            ahead.stream, "Padding before.",
            "the copy goes, the answer stays"
        );
    }

    /// #3021: the service discards a streamed iteration and the card has to
    /// drop it too. The answer bubble reads `stream`, so a phantom's working-out
    /// stayed on screen as the answer until the turn settled and the reload
    /// erased it. The terminal drained its buffer on the same event; the desktop
    /// had no arm for it.
    #[test]
    fn a_discarded_iteration_leaves_the_card() {
        let now = std::time::Instant::now();
        let mut live = LiveTurn::default();
        live.begin("question".into());

        // What a Kimi turn streams: the chain of thought arrives as content, so
        // it lands in the answer bubble, and the intermediate text that follows
        // carries no text to move it into the card.
        live.note_chunk_at("Let me think about the parser.", now);
        live.push_reasoning_at("Let me think about the parser.", now);
        assert_eq!(
            live.answer(),
            Some("Let me think about the parser."),
            "the chain is what the bubble drew before the strip"
        );

        live.strip_streamed(usize::MAX);
        assert_eq!(live.stream, "", "the discarded text leaves the bubble");
        assert_eq!(live.reasoning, "", "and the reasoning it also fed");
        assert_eq!(
            live.answer(),
            None,
            "nothing is drawn in the answer's place"
        );
        assert!(
            narration_lines(&live).is_empty(),
            "the card kept a row for an iteration that never happened"
        );
    }

    /// A call that really ran keeps its own narration, and a partial strip is a
    /// preamble cut, not a wipe (#3021).
    #[test]
    fn a_strip_keeps_what_a_call_committed() {
        let now = std::time::Instant::now();
        let mut live = LiveTurn::default();
        live.begin("question".into());

        // Iteration one ran a tool, so its narration is part of the turn.
        live.note_chunk_at("Reading the file.", now);
        live.push_tool(ToolCall::running(
            "read_file".into(),
            "read_file: src/main.rs".into(),
        ));

        // Iteration two streamed a preamble and a draft after it. The service
        // strips the preamble only, because the draft that follows it may be
        // real.
        live.note_chunk_at("I cannot use tools. The fix is this.", now);
        live.strip_streamed("I cannot use tools.".len());
        assert_eq!(
            live.stream, " The fix is this.",
            "the draft after the preamble survives"
        );
        assert_eq!(
            narration_lines(&live),
            vec!["Reading the file.".to_string()],
            "the committed narration stays"
        );

        // A whole iteration is discarded: what came after the last call goes,
        // and the rows before it stay.
        live.push_narration("I did it.");
        live.strip_streamed(usize::MAX);
        assert_eq!(live.stream, "", "the draft goes with the iteration");
        assert_eq!(
            narration_lines(&live),
            vec!["Reading the file.".to_string()],
            "narration before the call belongs to work that ran"
        );
    }

    #[test]
    fn tokens_per_second_needs_a_running_turn() {
        let mut live = LiveTurn::default();
        assert_eq!(live.tokens_per_sec(), 0.0);
        live.begin("question".into());
        live.note_chunk_at("hello", std::time::Instant::now());
        assert!(live.tokens_per_sec() >= 0.0);
    }

    #[test]
    fn reasoning_ledger_and_answer_expand_in_order() {
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true},{\"d\":\"read_file: src/main.rs\",\"s\":false}] -->\n";
        let content = format!(
            "<!-- reasoning -->I should check the parser.<!-- /reasoning -->{ledger}Done: the fix is in."
        );
        let answer_row = row("assistant", &content, 1);
        let answer_id = answer_row.id;
        let blocks = flat(&[answer_row], 1);

        let thinking = blocks.iter().position(
            |b| matches!(b, Block::Thinking { content } if content.contains("check the parser")),
        );
        let tools = blocks.iter().position(|b| matches!(b, Block::Tools { .. }));
        let answer = blocks.iter().position(
            |b| matches!(b, Block::Msg { content, .. } if content.contains("the fix is in")),
        );
        let thinking = thinking.expect("reasoning block must become thinking");
        let tools = tools.expect("tool ledger must become a Tools block");
        let answer = answer.expect("the final answer must stay a message");
        assert!(
            thinking < tools && tools < answer,
            "order must follow the row"
        );
        assert!(
            matches!(
                &blocks[answer],
                Block::Msg { message_id: Some(id), .. } if *id == answer_id
            ),
            "the completion keeps the stored id its right-click menu needs (#2860)"
        );

        let calls = match &blocks[tools] {
            Block::Tools { calls } => calls,
            _ => unreachable!(),
        };
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].description, "bash: cargo test");
        assert!(calls[0].success);
        assert_eq!(calls[1].description, "read_file: src/main.rs");
        assert!(
            !calls[1].success,
            "a failed call must not render as success"
        );
    }

    #[test]
    fn gui_tool_ledger_survives_a_compaction_banner_in_its_output() {
        let content = concat!(
            "Checking the marker.\n",
            "<!-- tools-v2: [{\"d\":\"bash: grep banner\",\"s\":true,",
            "\"o\":\"match: [CONTEXT COMPACTION DELTA SEGMENT\"}] -->\n",
            "Done."
        );
        let blocks = row_blocks(&row("assistant", content, 1), None);
        let calls = blocks
            .iter()
            .find_map(|block| match block {
                Block::Tools { calls } => Some(calls),
                _ => None,
            })
            .expect("the banner-bearing ledger stays a folded tool block");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].description, "bash: grep banner");
        assert!(
            blocks.iter().any(|block| matches!(
                block,
                Block::Msg { content, .. } if content == "Done."
            )),
            "the answer after the ledger survives"
        );
        assert!(
            !blocks.iter().any(|block| matches!(
                block,
                Block::Msg { content, .. }
                    if content.contains("<!-- tools-v2:") || content.contains("\"d\":")
            )),
            "no raw tool envelope leaks into a message block"
        );
    }

    #[test]
    fn gui_assistant_prose_still_strips_an_embedded_compaction_banner() {
        let content = concat!(
            "Visible answer [CONTEXT COMPACTION DELTA SEGMENT\n",
            "hidden scaffold\n",
            "<!-- tools-v2: [{\"d\":\"bash: must stay hidden\",\"s\":true}] -->"
        );
        let blocks = row_blocks(&row("assistant", content, 1), None);
        assert_eq!(blocks.len(), 1);
        assert!(matches!(
            &blocks[0],
            Block::Msg { content, .. } if content == "Visible answer"
        ));

        let blocks = row_blocks(
            &row(
                "assistant",
                "Plain answer [CONTEXT COMPACTION DELTA SEGMENT\nhidden scaffold",
                2,
            ),
            None,
        );
        assert_eq!(blocks.len(), 1);
        assert!(matches!(
            &blocks[0],
            Block::Msg { content, .. } if content == "Plain answer"
        ));
    }

    #[test]
    fn reply_quotes_the_visible_answer_without_storage_artifacts() {
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true}] -->\n";
        let content = format!(
            "<!-- reasoning -->\nI should check the parser.\n<!-- /reasoning -->\n{ledger}Talk to the crab..."
        );
        let answer = row("assistant", &content, 1);

        assert_eq!(reply_text(&answer), "Talk to the crab...");
        assert_eq!(reply_preview(&answer), "Talk to the crab...");
        assert_eq!(
            quote_prefix(std::slice::from_ref(&answer)),
            "> Talk to the crab...\n"
        );

        let user = row("user", "<!-- reasoning --> is literal user text", 2);
        // The user row runs the same all-roles ledger strip the terminal
        // applies (#3190): the marker is never visible text, so the reply
        // quote carries only the words outside it.
        assert_eq!(reply_text(&user), "is literal user text");
    }

    #[test]
    fn hidden_history_is_announced_not_silently_dropped() {
        let (hidden, _) = turns(&[row("user", "hi", 1)], 250);
        assert_eq!(
            hidden, 249,
            "a windowed load must announce the older rows it hid"
        );
    }

    /// The owner's complaint, pinned: a turn that ran tools must fold behind
    /// the TUI's own header line, keep the question and the answer on screen,
    /// and hide the thinking and the ledger until it is opened.
    #[test]
    fn a_worked_turn_folds_to_the_tui_header() {
        // The exact shape the tool loop persists: every marker opens a line
        // (`messaging.rs` writes `\n<!-- tools-v2: ... -->\n`), and the
        // ledger scan only accepts an opener at a line start (#1587). A
        // single-line fixture would test a grammar that never occurs.
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true},{\"d\":\"read_file: src/main.rs\",\"s\":false}] -->\n";
        let assistant = format!(
            "<!-- reasoning -->\nthinking hard.\n<!-- /reasoning -->\n{ledger}Done: the fix is in."
        );
        let rows = [row("user", "fix it", 1), row("assistant", &assistant, 2)];
        let (_, mut turns) = turns(&rows, 2);
        assert_eq!(turns.len(), 1, "one question plus its answer is one turn");
        let turn = turns.pop().unwrap();

        let header = turn
            .header
            .as_deref()
            .expect("a turn that ran tools must carry a fold header");
        // `format_turn_header` flips the mark to a cross when any call
        // failed, so the fixture (one success, one failure) must read
        // "\u{2717} 2 steps \u{b7} 2 tool calls \u{b7} 1 failed".
        assert!(
            header.starts_with("\u{2717}")
                && header.contains("2 steps")
                && header.contains("2 tool calls")
                && header.contains("1 failed"),
            "the header is the TUI's grammar, got {header:?}"
        );

        let shown: Vec<bool> = turn
            .blocks
            .iter()
            .enumerate()
            .map(|(i, b)| visible_when_folded(b, turn.final_idx, i))
            .collect();
        // user, (thinking hidden), (tools hidden), answer
        assert_eq!(
            shown,
            vec![true, false, false, true],
            "fold hides exactly the working-out"
        );
        let answer = turn.blocks.last().unwrap();
        assert!(
            matches!(answer, Block::Msg { content, .. } if content.contains("the fix is in")),
            "the final answer must stay visible when folded"
        );
    }

    /// A plain question and answer did no work, so it earns no header at all,
    /// the way `format_turn_header` returns None for zero steps.
    #[test]
    fn a_plain_exchange_gets_no_fold_header() {
        let rows = [row("user", "hi", 1), row("assistant", "hello", 2)];
        let (_, turns) = turns(&rows, 2);
        assert!(turns[0].header.is_none());
    }

    /// Both card states use the vector arrow instead of a tiny text triangle,
    /// and the live card holds exactly one, on the first line of its head
    /// (#3046): the three rows share one arrow, so the block reads as one
    /// foldable item rather than three.
    #[test]
    fn the_fold_header_uses_the_vector_disclosure_arrow() {
        // Read the file up to its own test module. The whole-file scan counted
        // this assertion's own needle as a fourth call site and found
        // `fn fold_chevron(` inside the line that forbids it, so the pin
        // failed on itself instead of on the card (#2998).
        let source = include_str!("transcript.rs");
        let body = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("the test module marker is still in the file");
        assert_eq!(
            body.matches("disclosure_icon(").count(),
            2,
            "the settled head and the live head's first row, one arrow each"
        );
        assert!(!body.contains("fn fold_chevron("));
    }

    /// #2323: the timer used to vanish on every settled turn because the
    /// header subtracted two timestamps that are equal by construction. The
    /// duration stamped at turn end wins.
    #[test]
    fn the_turn_timer_reads_the_stamped_duration() {
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true}] -->\n";
        let content = format!("{ledger}Done, the suite is green.");
        let mut answer = row("assistant", &content, 2);
        answer.duration_secs = Some(165);
        let rows = [row("user", "fix it", 1), answer];
        let (_, mut turns) = turns(&rows, 2);
        let header = turns
            .pop()
            .and_then(|t| t.header)
            .expect("a turn that ran tools carries a header");
        assert!(
            header.contains("2m 45s"),
            "the stamped 165s must reach the header, got {header:?}"
        );
    }

    /// A turn written before the stamp existed still gets a timer: the row
    /// span is the fallback, exactly as in the TUI.
    #[test]
    fn an_unstamped_turn_falls_back_to_the_row_span() {
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true}] -->\n";
        let content = format!("{ledger}Done.");
        let mut question = row("user", "fix it", 1);
        question.created_at -= chrono::TimeDelta::seconds(90);
        let rows = [question, row("assistant", &content, 2)];
        let (_, mut turns) = turns(&rows, 2);
        let header = turns
            .pop()
            .and_then(|t| t.header)
            .expect("a turn that ran tools carries a header");
        assert!(
            header.contains("1m 30s"),
            "the span between the rows is 90s, got {header:?}"
        );
    }

    /// #2468 with #3046: the live lead must never define its own width. It was
    /// the only child of the head row that could shrink, and the row sized
    /// itself from the lead it was about to contain, so the text was measured
    /// against roughly one character and stacked vertically until a zoom forced
    /// a fresh measure. The card takes its width from the pane, the head owns
    /// that width, and the status line takes it.
    ///
    /// The head is ONE status line, in one order: the sentence the turn is
    /// speaking, the call it is running right now, and the statistics, all
    /// divided by the accent dot. The line wraps to the width it is given, so a
    /// split pane takes two or three lines and a wide pane takes one, and
    /// nothing on it is clamped: a figure cut in half costs more than a line.
    #[test]
    fn the_head_is_one_wrapped_status_line() {
        const SRC: &str = include_str!("transcript.rs");
        // Substring scans, never byte offsets: this file is the thing being
        // read, so a hand-rolled index is one rustfmt pass away from a panic
        // mid-codepoint.
        let card = SRC
            .split_once("fn live_card(")
            .expect("the live card")
            .1
            .split_once("fn live_card_footer(")
            .expect("the card footer")
            .0;
        let head = card
            .split_once("let mut segments: Vec<String> = Vec::new();")
            .expect("the segment list")
            .1
            .split_once("let mut card = div()")
            .expect("the card itself")
            .0;
        assert!(
            head.contains("let status_line = segments.join(\" \\u{b7} \");"),
            "one line, dot-divided, built from the segments as they arrive"
        );
        assert!(
            src_at(head, "segments.push(paragraph.clone())") < src_at(head, "segments.push(lead)")
                && src_at(head, "segments.push(lead)") < src_at(head, "segments.push(footer)"),
            "the order is the turn's own: the sentence, then the call, then the numbers"
        );
        let status = head
            .split_once("live_entry_text(")
            .expect("the status text")
            .1;
        assert!(
            status.contains("None,"),
            "the status line is unclamped, so it wraps instead of clipping"
        );
        assert!(
            !head.contains(".flex_col()"),
            "the segments share one line, they do not stack into three blocks"
        );
        assert!(
            !card.contains("narration_clamp") && !card.contains("let clamp = Some(1);"),
            "no per-row clamps survive: the clamp is what cut the words off"
        );
    }

    /// #3046: the clock leads the head line until the turn calls or speaks, and
    /// closes the numbers from that moment on. It led a whole turn once, where
    /// the spinning dot used to be, and stayed in front of the sentence and the
    /// call after they arrived. The rule is one move per turn: count from zero
    /// in the arrow's slot until the card has a call or a sentence, then sit at
    /// the end of the statistics, which is where the Telegram footer and the
    /// settled card keep it.
    ///
    /// The numbers are not something to say. The budget is measured before the
    /// turn has called or spoken, so letting it end the leading clock meant the
    /// clock was never seen counting from zero at all, and two panes showed two
    /// different heads for the same state of a turn.
    #[test]
    fn the_clock_leads_until_the_turn_calls_or_speaks() {
        const SRC: &str = include_str!("transcript.rs");
        let card = SRC
            .split_once("fn live_card(")
            .expect("the live card")
            .1
            .split_once("fn live_card_footer(")
            .expect("the numbers")
            .0;
        let slot = card
            .split_once("let mut slot = if live.stopped {")
            .expect("the finished flag")
            .1
            .split_once("let (lead, _) = live_status_line(live);")
            .expect("the status line")
            .0;
        assert!(
            !slot.contains("clock_glyph("),
            "the slot is declared with the verdict only"
        );
        assert!(
            slot.contains("\"\\u{2705}\""),
            "a finished turn shows the tick"
        );
        assert!(
            !slot.contains("SPINNER_FRAMES"),
            "and it never animates: the clock is the progress"
        );
        // Written once, in one of the two places, decided together: the slice
        // from the idle test to the join holds the clock's build and the branch
        // that seats it, and no other clock is built anywhere in it.
        let segments = card
            .split_once("let idle = live.tools.is_empty()")
            .expect("the idle test")
            .1
            .split_once("let status_line = segments.join(")
            .expect("the join")
            .0;
        assert!(
            card.contains("let idle = live.tools.is_empty()"),
            "nothing called yet is the only state that lets the clock lead"
        );
        assert!(
            segments.contains("collapsed_narration(live).is_none()"),
            "and nothing spoken yet"
        );
        assert!(
            !card.contains("has_footer"),
            "the numbers never move the clock: the budget lands before the first call"
        );
        assert!(
            segments.contains("let clock_in_slot = idle && !finished;"),
            "the clock leads only the line a message begins on"
        );
        assert!(
            card.contains(
                "let pulse_timer = !finished && live.tools.iter().any(|call| !call.done);"
            ),
            "only the active tool's live-card timer pulses"
        );
        assert!(
            card.contains("timer_pulse_opacity(") && card.contains("animation_phase()"),
            "the timer reads the shared slow animation phase"
        );
        assert!(
            segments.contains("if clock_in_slot {"),
            "and one flag seats it, so the paint cannot read a different state"
        );
        assert!(
            card.contains("let slot_colour = if clock_in_slot {"),
            "it counts in the accent it keeps after it moves, not in grey"
        );
        assert!(
            segments.contains("slot = Some(clock.clone());"),
            "that line puts the clock in the arrow's slot"
        );
        assert!(
            segments.contains("segments.push(clock.clone());"),
            "the first call or the first narration ends the line on the clock"
        );
        assert_eq!(
            segments.matches("live.elapsed_secs()").count(),
            1,
            "built once, then moved: no second clock to disagree with the first"
        );
        let footer = SRC
            .split_once("fn live_card_footer(")
            .expect("the numbers")
            .1
            .split_once("/// One block, drawn.")
            .expect("the footer's end")
            .0;
        assert!(
            !footer.contains("clock_glyph("),
            "the numbers never build a clock of their own"
        );
    }

    /// #3046: several numbers on one line are one line only while the reader
    /// can tell where each starts. The live head's numbers arrive as the footer
    /// string, whose clauses `stats_line` divides with the same middle dot the
    /// Telegram footer uses, and the settled head divides its verdict from the
    /// numbers the same way.
    #[test]
    fn the_head_segments_are_divided_by_the_accent_dot() {
        const SRC: &str = include_str!("transcript.rs");
        let footer = SRC
            .split_once("fn live_card_footer(")
            .expect("the card footer")
            .1
            .split_once("/// One block, drawn.")
            .expect("the footer's end")
            .0;
        assert!(
            footer.contains("stats_line(parts)"),
            "the count, the budget, the rate and the clock are one divided sentence"
        );
        let stats = SRC
            .split_once("fn stats_line(")
            .expect("the stats line")
            .1
            .split_once("/// One conversation turn, folded")
            .expect("the stats line's end")
            .0;
        assert!(
            stats.contains(&["parts.join(\" \\u", "{b7} \")"].concat()),
            "the clauses are divided by the middle dot"
        );
        let settled = SRC
            .split_once("fn settled_card(")
            .expect("the settled card")
            .1
            .split_once("fn live_card(")
            .expect("the live card")
            .0;
        assert!(
            settled.contains("head = head.child(head_dot(accent))"),
            "the verdict and its numbers are divided on the finished card's line"
        );
    }

    /// #3046: the heads used to mix plain `.text_xs()` divs with `StyledText`
    /// runs at `SMALL_TEXT_SIZE`, so a glyph, a word and a number on one line
    /// came out at two sizes and the report read as larger text overlapping
    /// smaller text. Every head segment, dots included, now goes through
    /// `head_run`, which is the only place a head size can come from.
    #[test]
    fn the_head_draws_every_segment_at_one_size() {
        const SRC: &str = include_str!("transcript.rs");
        let production = SRC
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("production source before the test module");
        let live = production
            .split_once("fn live_card(")
            .expect("the live card")
            .1
            .split_once("fn live_card_footer(")
            .expect("the card footer")
            .0;
        let settled = production
            .split_once("fn settled_card(")
            .expect("the settled card")
            .1
            .split_once("fn live_card(")
            .expect("the live card")
            .0;
        // The live head draws its clock slot through `head_run` and its status
        // line as ONE `live_entry_text` at the same size, so a single glyph
        // slot is the whole of its `head_run` use (#3046). The settled head
        // keeps its verdict and its numbers as two runs.
        for (name, head) in [("live", live), ("settled", settled)] {
            assert!(
                !head.contains(".text_xs()"),
                "the {name} head must not set a size of its own, or it drifts off the line"
            );
            assert!(
                head.contains("head_run("),
                "the {name} head draws its clock slot through head_run"
            );
        }
        assert!(
            live.contains("small_style(SMALL_TEXT_SIZE, accent)"),
            "the live status line is one run at the head's one size"
        );
        let run = production
            .split_once("fn head_run(")
            .expect("the head run")
            .1
            .split_once("fn head_dot(")
            .expect("the head dot")
            .0;
        assert!(
            run.contains("small_style(SMALL_TEXT_SIZE, colour)"),
            "head_run is where the head's one size is decided"
        );
        let dot = production
            .split_once("fn head_dot(")
            .expect("the head dot")
            .1
            .split_once("fn live_status_line(")
            .expect("the status line")
            .0;
        assert!(
            dot.contains("head_run("),
            "the dot is punctuation inside the line, not a smaller glyph beside it"
        );
    }

    /// Zero is not a duration worth printing: the segment is omitted rather
    /// than reading "0s".
    #[test]
    fn a_zero_duration_is_omitted_from_the_header() {
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true}] -->\n";
        let content = format!("{ledger}Done.");
        let rows = [row("user", "fix it", 1), row("assistant", &content, 2)];
        let (_, mut turns) = turns(&rows, 2);
        let header = turns
            .pop()
            .and_then(|t| t.header)
            .expect("a turn that ran tools carries a header");
        assert_eq!(
            header, "\u{2713} 1 step \u{b7} 1 tool call",
            "an equal stamp must drop the duration segment, not print 0s"
        );
    }

    /// #2327: the fold header counts the calls, so the expanded ledger must
    /// list them without repeating the count it already shows.
    #[test]
    fn the_expanded_ledger_does_not_repeat_the_header_count() {
        let calls = [
            ToolCall {
                name: "bash".to_string(),
                task_id: None,
                description: "bash: cargo test".to_string(),
                success: true,
                done: true,
            },
            ToolCall {
                name: "read_file".to_string(),
                task_id: None,
                description: "read_file: src/gui/main.rs".to_string(),
                success: false,
                done: true,
            },
        ];
        let ledger = tool_ledger_text(&calls);
        assert!(
            !ledger.contains("tool call"),
            "the count belongs to the header, not the body, got {ledger:?}"
        );
        assert_eq!(
            ledger, "\u{2705} bash: cargo test\n\u{274c} read_file: src/gui/main.rs",
            "each call keeps its own mark, in the Telegram trio the card uses"
        );
    }

    /// #2324: the settled card carries the turn's OWN ctx and rate, in the
    /// Telegram footer's wording, because the shared turn header keeps ctx
    /// out (#744).
    #[test]
    fn a_settled_turn_prints_its_own_ctx_and_rate() {
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true}] -->\n";
        let content = format!("{ledger}Done.");
        let rows = [row("user", "fix it", 1), row("assistant", &content, 2)];
        let (_, plain) = turns(&rows, 2);
        let anchor = plain[0].anchor.clone();

        let mut known: HashMap<String, TurnMetrics> = HashMap::new();
        known.insert(
            anchor,
            TurnMetrics {
                ctx_used: 68_000,
                ctx_max: 200_000,
                tps: Some(58.0),
                tool_calls: 0,
            },
        );
        let (_, mut turns) = turns_with_origins(&rows, 2, &known, &HashMap::new());
        let turn = turns.pop().expect("one turn");
        let segments = turn
            .metrics
            .expect("a remembered turn prints its metrics")
            .segments();
        const CTX: &str = "\u{1f9e0} ctx: 68K/200K 34%";
        const RATE: &str = "\u{26a1}\u{fe0f} 58 tok/s";
        assert_eq!(
            segments,
            vec![CTX.to_string(), RATE.to_string()],
            "the card adds the icons it is read by, and the rate is its own stat"
        );
    }

    /// #2632: a persisted row that lost its ledger must not turn the settled
    /// card into "this turn did nothing". What the live card counted is the
    /// floor, so finishing changes the verb and never the numbers.
    #[test]
    fn a_row_that_lost_its_ledger_keeps_the_live_tally() {
        let mut rows = [
            row("user", "check the logs", 1),
            row("assistant", "All clear.", 2),
        ];
        // The clock is part of the same footer, so the turn carries one.
        rows[1].duration_secs = Some(1);
        let (_, plain) = turns(&rows, 2);
        let anchor = plain[0].anchor.clone();

        let mut known: HashMap<String, TurnMetrics> = HashMap::new();
        known.insert(
            anchor,
            TurnMetrics {
                ctx_used: 53_000,
                ctx_max: 200_000,
                tps: Some(31.0),
                tool_calls: 4,
            },
        );
        let (_, mut turns) = turns_with_origins(&rows, 2, &known, &HashMap::new());
        let turn = turns.pop().expect("one turn");
        assert_eq!(
            turn.summary.tool_calls, 4,
            "a row with no ledger still knows how many calls the turn made"
        );
        const FOOTER: &str = concat!(
            "\u{1f6e0}\u{fe0f} 4 tool calls \u{b7} \u{1f9e0} ctx: 53K/200K 26% \u{b7} ",
            "\u{26a1}\u{fe0f} 31 tok/s \u{b7} \u{23f1} 0:01",
        );
        let footer = turn_footer_text(&turn);
        assert_eq!(footer.as_deref(), Some(FOOTER), "every segment, in order");
    }

    /// A provider that reports no rate still gets the honest half: ctx only,
    /// never a fabricated tok/s (#2632).
    #[test]
    fn a_turn_without_a_rate_prints_ctx_only() {
        let metrics = TurnMetrics {
            ctx_used: 12_000,
            ctx_max: 200_000,
            tps: None,
            tool_calls: 0,
        };
        assert_eq!(
            metrics.segments(),
            vec!["\u{1f9e0} ctx: 12K/200K 6%".to_string()]
        );
    }

    /// No record means no segment: borrowing the session's current number
    /// would be a lie about what an older turn cost (#2324 D3).
    #[test]
    fn a_turn_with_no_record_prints_no_metrics() {
        let ledger = "\n<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true}] -->\n";
        let content = format!("{ledger}Done.");
        let rows = [row("user", "fix it", 1), row("assistant", &content, 2)];
        let (_, mut turns) = turns(&rows, 2);
        let turn = turns.pop().expect("one turn");
        assert!(turn.metrics.is_none());
        assert!(
            turn.metrics
                .as_ref()
                .map(|m| m.segments())
                .unwrap_or_default()
                .is_empty(),
            "nothing remembered means no segment to print"
        );
    }

    /// #3046: a session with no usage record has no budget to report, and
    /// `0/200K 0%` reads as a measured empty window instead of as no measurement
    /// at all. The segment removes itself, and so does the dot that would have
    /// introduced it.
    #[test]
    fn an_unknown_context_prints_no_budget() {
        assert_eq!(ctx_segment(0, 200_000), None, "no usage, no budget");
        assert_eq!(ctx_segment(12_000, 0), None, "no window, no percentage");

        let mut live = LiveTurn::default();
        live.begin("run it".into());
        live.push_tool(ToolCall::running("bash".into(), "bash: git status".into()));
        let footer = live_card_footer(&live, (None, 200_000)).expect("a footer once a tool ran");
        assert!(
            !footer.contains("ctx:"),
            "a head with no budget says nothing about one: {footer}"
        );
        assert!(
            footer.starts_with("\u{1f6e0}\u{fe0f} 1 tool call"),
            "the count still leads the line: {footer}"
        );
    }

    /// #3046: the four statistics are four clauses of one sentence, divided by
    /// the same dot the Telegram footer uses. The pipe that used to separate the
    /// rate from the budget made one number look like an appendix of another.
    #[test]
    fn the_head_stats_divide_by_a_dot_not_a_pipe() {
        let turn = Turn {
            header: None,
            summary: TurnSummary {
                tool_calls: 2,
                duration_secs: 24,
                ..Default::default()
            },
            metrics: Some(TurnMetrics {
                ctx_used: 74_000,
                ctx_max: 200_000,
                tps: Some(285.0),
                tool_calls: 2,
            }),
            anchor: "a".into(),
            blocks: Vec::new(),
            final_idx: None,
            origin: None,
        };
        let footer = turn_footer_text(&turn).expect("a turn with four numbers");
        assert!(
            !footer.contains('|'),
            "no pipe divides the statistics: {footer}"
        );
        assert_eq!(
            footer.matches('\u{b7}').count(),
            3,
            "four segments, three dots: {footer}"
        );
        for glyph in [
            "\u{1f6e0}\u{fe0f} 2 tool calls",
            "\u{1f9e0} ctx: 74K/200K 37%",
            "\u{26a1}\u{fe0f} 285 tok/s",
            "\u{23f1} 0:24",
        ] {
            assert!(footer.contains(glyph), "the line carries {glyph}: {footer}");
        }
    }

    /// #3046: a closed card is its head and nothing else. The ledger hangs off
    /// the opened card, so a turn running six calls (and narrating between
    /// them, at paragraph length) does not grow a wall of rows under a block
    /// the reader never opened.
    #[test]
    fn a_closed_card_draws_no_ledger() {
        let mut live = LiveTurn::default();
        live.begin("run them".into());
        for n in 0..6 {
            live.push_tool(ToolCall::running("bash".into(), format!("bash: step {n}")));
        }
        assert_eq!(live_card_lines(&live).len(), 6, "the body keeps every row");

        const SRC: &str = include_str!("transcript.rs");
        let card = SRC
            .split_once("fn live_card(")
            .expect("the live card")
            .1
            .split_once("fn live_card_footer(")
            .expect("the card footer")
            .0;
        let (closed_head, opened) = card
            .split_once("if expanded {\n        if !lines.is_empty() {")
            .expect("the fold's own branch");
        assert!(
            !closed_head.contains("live_card_body("),
            "a closed card draws the head alone, never a ledger under it"
        );
        assert!(
            opened.contains("live_card_body(lines, drag, press)"),
            "the opened card draws the whole ledger"
        );
        assert!(
            !card.contains("earlier call"),
            "nothing counts rows the head never draws"
        );
    }

    /// The owner's "the session I sent the request to was empty afterwards",
    /// pinned as state: a turn that streams nothing still keeps the answer
    /// the agent returned, and a turn that streamed keeps its stream until
    /// the DB load takes over.
    #[test]
    fn the_live_turn_keeps_the_answer_until_the_db_has_it() {
        let mut live = LiveTurn::default();
        assert!(live.is_empty(), "nothing in flight draws nothing");
        assert_eq!(live.answer(), None);

        live.begin("fix it".into());
        assert_eq!(live.user.as_deref(), Some("fix it"));
        assert!(
            live.answer().is_none(),
            "a question with no answer yet shows no answer"
        );

        // A turn that never streamed a chunk: the response is the answer.
        live.settled = Some("done: the fix is in".into());
        assert_eq!(live.answer(), Some("done: the fix is in"));

        // A turn that streamed: the stream wins while it is the newest text.
        live.stream.push_str("streamed");
        assert_eq!(live.answer(), Some("streamed"));

        // Once the DB has the rows the live copy goes, and with it the
        // answer that would otherwise draw twice.
        live.clear();
        assert!(live.is_empty());
        assert_eq!(live.answer(), None);
    }

    /// A notice is a line ABOUT a turn, not a turn (#2895). Model switches,
    /// slash replies and failed renames all land in `notices`, and the live
    /// card read that as work in flight: a spinner and "OpenCrabs is
    /// thinking" over a session that had sent nothing.
    #[test]
    fn a_notice_alone_draws_no_card() {
        let mut live = LiveTurn::default();
        live.notices.push("model: switched".into());
        assert!(!live.is_empty(), "the amber notice line is still drawn");
        assert!(
            !live.has_turn_content(),
            "but a notice is not a turn, so the card stays away"
        );

        // Anything the card is actually for still counts.
        live.begin("hello".into());
        assert!(live.has_turn_content(), "a question is a turn");
        live.clear();
        assert!(!live.has_turn_content() && live.is_empty());

        live.stopped = true;
        assert!(live.has_turn_content(), "a stopped turn keeps its card");
        live.stopped = false;
        live.settled = Some("done".into());
        assert!(live.has_turn_content(), "so does a settled one");
    }

    /// A started tool is neither success nor failure: the live row says so,
    /// and the settled ledger row keeps the tick the TUI draws.
    #[test]
    fn a_running_call_is_not_drawn_as_a_failure() {
        let live = LiveTurn {
            tools: vec![ToolCall::running("bash".into(), "bash: cargo test".into())],
            ..Default::default()
        };
        assert!(!live.is_empty(), "a running tool keeps the turn visible");
        assert!(!live.tools[0].done && !live.tools[0].success);

        let ledger = "<!-- tools-v2: [{\"d\":\"bash: cargo test\",\"s\":true}] -->";
        let rows = [row("user", "run it", 1), row("assistant", ledger, 2)];
        let calls = flat(&rows, 2)
            .into_iter()
            .find_map(|b| match b {
                Block::Tools { calls } => Some(calls),
                _ => None,
            })
            .expect("the ledger expands into a tool block");
        assert!(
            calls[0].done && calls[0].success,
            "a persisted call is settled"
        );
    }

    #[test]
    fn markdown_structure_survives_parsing() {
        let blocks = crate::markdown::blocks_flow(
            "## Heading\n\n- one\n- two\n\nuse `speed` here\n\n```\ncode line\n```",
            crate::markdown::MdFlow::Prose,
        );
        let lines: Vec<_> = blocks
            .into_iter()
            .filter_map(|b| match b {
                crate::markdown::MdBlock::Line(l) => Some(l),
                crate::markdown::MdBlock::Table(_) | crate::markdown::MdBlock::Diagram { .. } => {
                    None
                }
            })
            .collect();
        assert!(
            lines
                .iter()
                .any(|l| l.heading && l.text.contains("Heading")),
            "headings must be flagged for the renderer"
        );
        assert!(
            lines.iter().any(|l| l.mono && l.text.contains("code line")),
            "fenced code must be mono"
        );
        assert!(
            lines.iter().any(|l| !l.highlights.is_empty()),
            "inline emphasis must carry highlight runs"
        );
    }

    /// The regression this module was rebuilt for: a table used to arrive as
    /// one line per cell, so the window drew a column of words where the TUI
    /// drew a grid. It must parse as a table block with real columns.
    #[test]
    fn table_parses_as_a_grid_not_as_loose_lines() {
        let blocks = crate::markdown::blocks_flow(
            "| model | cost | note |\n|---|---|---|\n| a | $1 | fast |\n| b | $2 | slow |\n",
            crate::markdown::MdFlow::Prose,
        );
        let table = blocks
            .iter()
            .find_map(|b| match b {
                crate::markdown::MdBlock::Table(t) => Some(t),
                crate::markdown::MdBlock::Line(_) | crate::markdown::MdBlock::Diagram { .. } => {
                    None
                }
            })
            .expect("a markdown table must parse as a table block, not as lines");
        assert_eq!(table.columns(), 3, "three columns, never three lines");
        assert_eq!(table.header.len(), 3);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.header[1].text, "cost");
        assert_eq!(table.rows[1][2].text, "slow");
    }

    /// #2541: the header band follows the table's default radius, and every
    /// cell shares enough horizontal inset to keep text off the edges.
    #[test]
    fn table_header_matches_card_radius_and_cells_breathe() {
        let src = include_str!("transcript.rs");
        let table = src
            .split("fn md_table(")
            .nth(1)
            .and_then(|rest| rest.split("/// Vertical rhythm ladder").next())
            .expect("markdown table renderer");
        assert!(table.contains(".rounded_tl(px(CARD_RADIUS))"));
        assert!(table.contains(".rounded_tr(px(CARD_RADIUS))"));
        assert!(!table.contains("concentric_radius(0.0)"));
        assert_eq!(RHYTHM_CELL_PAD_X, 16.0);
    }

    /// #2325: reasoning is output, so its time belongs in the denominator the
    /// same way the channel bridge counts its tokens in the numerator.
    /// Excluding it would report a reasoning-heavy turn at its final answer's
    /// speed alone, which is the mirror image of the tool-wait bug.
    #[test]
    fn reasoning_time_counts_toward_the_streaming_window() {
        let base = std::time::Instant::now();
        let at = |secs: u64| base + std::time::Duration::from_secs(secs);

        let mut live = LiveTurn::default();
        live.begin("think about it".into());

        // 0s..3s: reasoning streams.
        for secs in 0..=3 {
            live.note_reasoning_at("hmm ", at(secs));
        }
        // 3s..5s: the answer follows without a pause.
        for secs in 4..=5 {
            live.note_chunk_at("answer ", at(secs));
        }

        let active = live.streaming_active_secs();
        assert!(
            (active - 5.0).abs() < 1e-6,
            "reasoning and answer share one window of five seconds, got {active}"
        );
        assert!(live.tokens > 0, "reasoning tokens count toward the turn");
    }

    /// #2325: the live rate divides by ACTIVE streaming time only. Four
    /// seconds of stream, a forty second tool run, four more seconds of
    /// stream is eight seconds of streaming, not forty eight, so a fast turn
    /// stops reporting itself as a crawl the moment a tool runs.
    #[test]
    fn a_tool_wait_is_not_billed_to_the_streaming_rate() {
        let base = std::time::Instant::now();
        let at = |secs: u64| base + std::time::Duration::from_secs(secs);

        let mut live = LiveTurn::default();
        live.begin("fix it".into());

        // 0s..4s: the first response streams, one chunk per second.
        for secs in 0..=4 {
            live.note_chunk_at("word ", at(secs));
        }
        let after_first = live.streaming_active_secs();
        assert!(
            (after_first - 4.0).abs() < 1e-6,
            "the first window is four seconds, got {after_first}"
        );

        // 40s tool run, then the second response streams 44s..48s.
        for secs in 44..=48 {
            live.note_chunk_at("word ", at(secs));
        }
        let active = live.streaming_active_secs();
        assert!(
            (active - 8.0).abs() < 1e-6,
            "two four second windows are eight seconds of streaming, not wall clock: got {active}"
        );

        // The finalized rate is the turn's tokens over those eight seconds.
        let tokens = live.tokens as f64;
        live.finalize(None);
        let rate = live.tokens_per_sec();
        let expected = (tokens / 8.0) as f32;
        assert!(
            (rate - expected).abs() < 0.01,
            "rate must be {tokens} tokens over 8s, got {rate}"
        );
        assert!(
            rate > (tokens / 48.0) as f32 * 2.0,
            "wall clock would have split the rate roughly six ways"
        );
    }

    /// A settled turn keeps showing its rate: the footer must not blank the
    /// number the instant the response finishes.
    #[test]
    fn a_finalized_rate_survives_the_idle_turn() {
        let base = std::time::Instant::now();
        let mut live = LiveTurn::default();
        live.begin("fix it".into());
        live.note_chunk_at("word ", base);
        live.note_chunk_at("word ", base + std::time::Duration::from_secs(2));

        live.finalize(Some(58.0));
        assert_eq!(live.tokens_per_sec(), 58.0, "the service rate wins");
        assert_eq!(
            live.streaming_active_secs(),
            0.0,
            "the accumulator resets with the turn"
        );

        live.clear();
        assert_eq!(
            live.tokens_per_sec(),
            58.0,
            "an idle footer keeps the last rate instead of blanking"
        );
        assert_eq!(live.streaming_active_secs(), 0.0);
    }

    /// #2703: the window must survive how the UI happens to poll.
    ///
    /// `agent_bridge::drain` hands the whole batch over at once and the fold
    /// walks it in one loop, so every chunk in a burst was stamped with a fold
    /// time microseconds after the one before it. Measured on the owner's
    /// screen that read 4640 tok/s where the log's own numbers imply ~180.
    ///
    /// The bound is not invented: the service refuses to report a rate above
    /// `ui_core::rate::MAX_PLAUSIBLE_TOK_S` (2000), so a surface that prints
    /// more than that is printing a number no other surface would.
    #[test]
    fn tps_a_folded_batch_does_not_print_a_rate_the_service_would_refuse() {
        const SERVICE_CEILING: f32 = 2000.0;

        // The receipt this reproduces (#2703): one turn logged 18382 tokens
        // beside 592s of wall clock, and the surface printed 4640 tok/s. The
        // token count was honest; the WINDOW was the lie. `agent_bridge::drain`
        // hands the UI a batch and the fold stamps every chunk with
        // `Instant::now()` as it walks that batch, so the whole burst lands
        // inside a few dozen milliseconds of clock no matter how long the
        // provider actually spent streaming it.
        //
        // The clock is injected here so the collapse is exact instead of
        // depending on how fast this machine happens to fold 12 strings.
        let base = std::time::Instant::now();
        let mut live = LiveTurn::default();
        live.begin("explain the design".into());
        for i in 0..400u64 {
            let text = "the quick brown fox jumps ";
            live.note_chunk_at(text, base + std::time::Duration::from_micros(i * 250));
        }

        let tokens = live.tokens;
        let active = live.streaming_active_secs();
        let rate = live.tokens_per_sec();
        assert!(
            tokens > 0,
            "the fold counted no tokens, so the rate is moot"
        );
        assert!(
            active < 1.0,
            "this test must model a collapsed window, got {active:.3}s"
        );
        assert!(
            rate <= SERVICE_CEILING,
            "{tokens} tokens over {active:.4}s of folded clock reads {rate:.0} tok/s, \
             over the service's own {SERVICE_CEILING:.0} ceiling: the window collapsed \
             because the clock is read at fold time, not at arrival"
        );
    }

    /// #2703: a burst that collapses the window keeps the rate already on
    /// screen instead of adopting an unbounded estimate.
    ///
    /// The first half of the bug is the too-short window; the second half is
    /// that nothing bounded what the too-short window produced. Both halves
    /// are pinned here: the burst is refused, and the footer keeps the number
    /// it was already showing rather than blanking to zero.
    #[test]
    fn tps_a_collapsed_window_keeps_the_last_credible_rate() {
        let base = std::time::Instant::now();
        let mut live = LiveTurn::default();

        // A turn that streamed: one chunk every 100ms for four seconds.
        live.begin("first turn".into());
        for i in 0..40u64 {
            live.note_chunk_at(
                "the quick brown fox jumps ",
                base + std::time::Duration::from_millis(i * 100),
            );
        }
        live.finalize(None);
        let credible = live.tokens_per_sec();
        assert!(
            credible > 0.0 && credible <= 2000.0,
            "a turn that streamed must measure a believable rate, got {credible}"
        );

        // The next turn arrives as one burst, so the window collapses.
        live.begin("second turn".into());
        for i in 0..400u64 {
            live.note_chunk_at(
                "the quick brown fox jumps ",
                base + std::time::Duration::from_secs(30)
                    + std::time::Duration::from_micros(i * 250),
            );
        }
        assert_eq!(
            live.tokens_per_sec(),
            credible,
            "a collapsed window must keep the rate already on screen"
        );
    }

    /// #2703: two bursts three seconds apart still measure a believable rate.
    ///
    /// This is the shape the tracker exists for. A provider that answers in
    /// bursts leaves gaps the idle rule must exclude, and the time inside each
    /// burst is still streaming time. With arrival stamps the two windows
    /// accumulate; with fold-time stamps the same batch lands in microseconds
    /// and the window reads zero.
    #[test]
    fn tps_two_bursts_three_seconds_apart_measure_a_believable_rate() {
        let base = std::time::Instant::now();
        let mut live = LiveTurn::default();
        live.begin("summarise the design".into());

        // Burst one: five chunks 100ms apart, so 0.4s of streaming.
        for i in 0..5u64 {
            live.note_chunk_at(
                "the quick brown fox jumps ",
                base + std::time::Duration::from_millis(i * 100),
            );
        }
        // Burst two, three seconds later: the gap exceeds the 1.0s idle rule,
        // so it closes the first window and opens a second one.
        for i in 0..5u64 {
            live.note_chunk_at(
                "the quick brown fox jumps ",
                base + std::time::Duration::from_millis(3400 + i * 100),
            );
        }

        let active = live.streaming_active_secs();
        assert!(
            (active - 0.8).abs() < 0.01,
            "both bursts must count: 0.4s + 0.4s of streaming, got {active:.3}s"
        );

        let rate = live.tokens_per_sec();
        assert!(
            rate > 0.0 && rate <= 2000.0,
            "ten chunks over 0.8s is a believable rate, got {rate:.0} tok/s"
        );
    }

    /// #2703: the window reports exactly what the shared tracker measures.
    ///
    /// The terminal and the window run one tracker now (`ui_core::rate`), so
    /// the same event sequence must produce the same number and the same
    /// window. Before the move the window kept its own copy, and that copy is
    /// what drifted: it read the clock when it drained a batch instead of when
    /// the chunks arrived.
    #[test]
    fn tps_the_window_reports_exactly_what_the_shared_tracker_measures() {
        let base = std::time::Instant::now();
        let mut live = LiveTurn::default();
        live.begin("same events both sides".into());
        let mut shared = opencrabs::ui_core::rate::StreamingTpsTracker::default();

        for i in 0..60u64 {
            let at = base + std::time::Duration::from_millis(i * 100);
            live.note_chunk_at("the quick brown fox jumps ", at);
            shared.advance(at);
        }

        assert_eq!(
            live.streaming_active_secs(),
            shared.active_secs(),
            "the window must measure the same streaming time the tracker does"
        );
        let shared_rate =
            opencrabs::ui_core::rate::credible_rate(live.tokens, shared.active_secs())
                .expect("six seconds of streaming must measure");
        assert_eq!(
            live.tokens_per_sec(),
            shared_rate as f32,
            "the window must report the shared tracker's number, not its own"
        );
    }

    /// A turn that produced no tokens must not overwrite the last good rate
    /// with a fake zero, and a rate of zero from the provider is not a
    /// measurement either.
    #[test]
    fn a_tokenless_turn_keeps_the_previous_rate() {
        let mut live = LiveTurn::default();
        live.begin("fix it".into());
        live.finalize(Some(0.0));
        assert_eq!(live.tokens_per_sec(), 0.0, "nothing measured yet");

        live.begin("again".into());
        live.finalize(Some(41.5));
        live.begin("and again".into());
        live.finalize(None);
        assert_eq!(
            live.tokens_per_sec(),
            41.5,
            "an empty turn must not erase the last real rate"
        );
    }

    /// #2326: while a call runs, the live line names that call instead of
    /// claiming the crab is still thinking, and it counts the call it is
    /// running.
    #[test]
    fn a_running_tool_leads_the_live_line() {
        let mut live = LiveTurn::default();
        live.begin("run it".into());
        live.tools
            .push(ToolCall::running("bash".into(), "bash: cargo test".into()));

        let text = live_status_text(&live);
        assert!(text.contains("bash: cargo test"), "got {text}");
        assert!(text.contains("1 tool call"), "got {text}");
        assert!(!text.contains("thinking"), "got {text}");
    }

    /// #2326: with nothing running, the line holds the last call that ran
    /// and the total count, so a long turn still says what it last did.
    #[test]
    fn the_last_finished_call_holds_the_line_when_nothing_runs() {
        let mut live = LiveTurn::default();
        live.begin("read them".into());
        for n in 0..9 {
            live.tools.push(ToolCall {
                name: "read_file".into(),
                task_id: None,
                description: format!("Read file{n}.rs"),
                success: true,
                done: true,
            });
        }

        let text = live_status_text(&live);
        assert!(text.contains("Read file8.rs"), "got {text}");
        assert!(text.contains("9 tool calls"), "got {text}");
        assert!(
            !text.contains("Read file0.rs"),
            "the newest call leads: {text}"
        );
        assert!(!text.contains("thinking"), "got {text}");
    }

    /// #2326: the running call outranks every finished one, even when the
    /// finished one is newer in the vector.
    #[test]
    fn a_running_call_outranks_the_last_finished_one() {
        let mut live = LiveTurn::default();
        live.begin("run it".into());
        live.tools
            .push(ToolCall::running("bash".into(), "bash: cargo test".into()));
        live.tools.push(ToolCall {
            name: "read_file".into(),
            task_id: None,
            description: "Read Cargo.toml".into(),
            success: true,
            done: true,
        });
        live.tools.push(ToolCall {
            name: "bash".into(),
            task_id: None,
            description: "bash: cargo clippy".into(),
            success: true,
            done: true,
        });

        let text = live_status_text(&live);
        assert!(text.contains("bash: cargo test"), "got {text}");
        assert!(text.contains("3 tool calls"), "got {text}");
    }

    /// #2326: a turn that has produced nothing yet keeps the crab's own name
    /// on the line, so a cold provider still looks alive.
    #[test]
    fn an_idle_live_turn_still_says_it_is_thinking() {
        let mut live = LiveTurn::default();
        live.begin("hello".into());
        assert_eq!(live_status_text(&live), "OpenCrabs is thinking...");
    }

    /// #2326: once answer text arrives the line stops saying "thinking" even
    /// though no tool has started: the stream itself is the activity.
    #[test]
    fn a_streaming_turn_without_tools_stops_saying_thinking() {
        let mut live = LiveTurn::default();
        live.begin("hello".into());
        live.note_chunk_at("hello there, streaming now ", std::time::Instant::now());

        let text = live_status_text(&live);
        assert!(!text.contains("thinking"), "got {text}");
        assert!(text.contains("tok this turn"), "got {text}");
    }

    /// A detached row keeps the id its finish will name, and says so in the
    /// description: a row that outlives the turn must not read like a call
    /// that is blocking it.
    #[test]
    fn a_detached_row_carries_its_task_id_and_label() {
        let call = ToolCall::detached("task-7".into(), "cargo test".into());
        assert_eq!(call.task_id.as_deref(), Some("task-7"));
        assert!(!call.done, "a detached command starts unresolved");
        assert!(
            call.description.contains("cargo test") && call.description.contains("detached"),
            "description names the label and the detachment: {}",
            call.description
        );
    }

    /// The finish settles the row it opened, with the elapsed time the event
    /// reported.
    #[test]
    fn settle_detached_marks_the_matching_row_done() {
        let mut rows = vec![ToolCall::detached("task-7".into(), "cargo test".into())];
        assert!(settle_detached(&mut rows, "task-7", true, 12.34));
        assert!(rows[0].done && rows[0].success);
        assert!(
            rows[0].description.contains("12.3s"),
            "the elapsed time lands in the row: {}",
            rows[0].description
        );
    }

    /// A finish for a task this turn never drew settles nothing and says so,
    /// instead of closing some other row.
    #[test]
    fn settle_detached_ignores_an_unknown_task_id() {
        let mut rows = vec![ToolCall::detached("task-7".into(), "cargo test".into())];
        assert!(!settle_detached(&mut rows, "task-9", true, 3.0));
        assert!(!rows[0].done, "an unrelated finish leaves the row running");
    }

    /// Provider calls carry no task id, so a detached finish can never settle
    /// one: which command finished is answered by identity, not by position.
    #[test]
    fn settle_detached_never_touches_a_provider_row() {
        let mut rows = vec![ToolCall::running("bash".into(), "bash: ls".into())];
        assert!(!settle_detached(&mut rows, "", true, 1.0));
        assert!(!rows[0].done);
        assert!(rows[0].task_id.is_none());
    }

    /// Where a needle sits in this file's own source. Pins read the renderer
    /// they describe instead of trusting a comment about it.
    fn src_at(src: &str, needle: &str) -> usize {
        src.find(needle)
            .unwrap_or_else(|| panic!("missing {needle:?} in the source"))
    }

    /// #2442: the card draws its header first and its body second. The three
    /// loose children it replaced had the status line BELOW the rows, which is
    /// the shape the owner read as a wall of tools.
    ///
    /// #3042: the numbers are on the header's own line now, so nothing but the
    /// fold arrow is drawn under the body.
    #[test]
    fn the_live_card_draws_the_header_before_the_body() {
        let mut live = LiveTurn::default();
        live.begin("look at it".into());
        live.push_tool(ToolCall {
            name: "bash".into(),
            task_id: None,
            description: "bash: git status".into(),
            success: true,
            done: true,
        });
        live.push_narration("Branch is clean");
        live.push_tool(ToolCall::running(
            "read_file".into(),
            "read_file: src/gui/main.rs".into(),
        ));

        let lines = live_card_lines(&live);
        assert_eq!(lines.len(), 3, "one line per entry, none for the echo");
        assert!(
            matches!(lines[0], (_, LiveCardLine::Tool { .. })),
            "the first call leads the body"
        );
        assert!(
            matches!(lines[1], (_, LiveCardLine::Narration(ref t)) if t == "Branch is clean"),
            "narration keeps the place it happened in"
        );
        assert!(
            matches!(lines[2], (_, LiveCardLine::Tool { .. })),
            "the call after the narration follows it"
        );
        let footer =
            live_card_footer(&live, (Some(12_000), 200_000)).expect("a footer once a tool ran");
        assert_eq!(
            footer,
            "\u{1f6e0}\u{fe0f} 2 tool calls \u{b7} \u{1f9e0} ctx: 12K/200K 6%"
        );

        // And the drawing order itself: header, then body, and the arrow under
        // the body only once the card is open.
        const SRC: &str = include_str!("transcript.rs");
        let card = SRC
            .split_once("fn live_card(")
            .expect("the live card")
            .1
            .split_once("fn live_card_footer(")
            .expect("the card footer")
            .0;
        assert!(
            src_at(card, "card = card.child(head);") < src_at(card, "live_card_body("),
            "the header is built before the body"
        );
        // The footer is a plain string by the time the head draws it, and it is
        // drawn INTO the head (#3046), so it never gets a bar of its own under
        // the body.
        let (head_first, under_body) = card
            .split_once("card = card.child(head);")
            .expect("the head joins the card");
        assert!(
            head_first.contains("segments.push(footer)"),
            "the numbers join the head's single line"
        );
        assert!(
            !under_body.contains("segments.push(footer)"),
            "no bar is drawn under the body: the block ends at the arrow"
        );
    }

    /// #2816 with #3039: the paragraph the turn spoke leads the card, and it
    /// leads INSIDE the status line, ahead of the call it explains. A card that
    /// named the call first read bottom up, and a card that painted the
    /// paragraph as its own block above the head read as prose outside the
    /// card, detached from the chevron and the call it explains. The sentence
    /// is the first segment of the one line, in the accent that line is drawn
    /// in, and the call is the segment after it.
    #[test]
    fn the_collapsed_card_leads_with_the_turns_paragraph() {
        const SRC: &str = include_str!("transcript.rs");
        let card = SRC
            .split_once("fn live_card(")
            .expect("the live card")
            .1
            .split_once("fn live_card_footer(")
            .expect("the card footer")
            .0;
        let segments = card
            .split_once("let mut segments: Vec<String> = Vec::new();")
            .expect("the segment list")
            .1
            .split_once("let status_line = segments.join(")
            .expect("the joined line")
            .0;
        assert!(
            !card.contains("for (entry, paragraph) in prose"),
            "the paragraph is not painted in a block of its own above the head"
        );
        assert!(
            segments.contains("narration.as_ref()"),
            "the paragraph is the first thing the line draws"
        );
        assert!(
            segments.contains("segments.push(paragraph.clone())"),
            "the paragraph rides the status line, ahead of the call"
        );
        assert!(
            card.contains("small_style(SMALL_TEXT_SIZE, accent)"),
            "the paragraph takes the line's accent instead of a muted grey"
        );
        assert!(
            card.contains("collapsed_narration(live)"),
            "the card previews the pane's own paragraph, not a second rule"
        );
        assert!(
            card.contains("LiveCardLine::Narration(text)"),
            "every paragraph the turn spoke is streamed, not only the last one"
        );
    }

    /// #2442: the card combines while the turn is still in flight. Waiting for
    /// `settled` is what made the running block look nothing like the one that
    /// replaced it a second later.
    #[test]
    fn the_live_card_combines_in_flight_without_waiting_for_settle() {
        let mut live = LiveTurn::default();
        live.begin("run it".into());
        live.push_tool(ToolCall::running("bash".into(), "bash: cargo test".into()));
        assert!(live.settled.is_none(), "nothing settled yet");

        let lines = live_card_lines(&live);
        assert_eq!(lines.len(), 1, "the running row is already in the body");

        live.settled = Some("done".into());
        assert_eq!(
            live_card_lines(&live).len(),
            1,
            "settling adds no second copy of the same row"
        );
    }

    /// #2925: each action captures the exact visible entry and its source
    /// session, never the whole working-out block or another session's draft.
    /// The reader's own rows come first, in the order they were said: the
    /// question that opened the turn, then every message the agent took.
    #[test]
    fn live_action_rows_capture_each_visible_entry() {
        let session = uuid::Uuid::new_v4();
        let mut live = LiveTurn::default();
        live.begin("run it".into());
        live.injected.push("and then this".into());
        live.push_narration("First exact entry");
        live.push_tool(ToolCall::running("bash".into(), "bash: cargo test".into()));
        live.push_narration("Second exact entry");

        let rows = live_action_rows(&live, session);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].0, LiveRow::User(LiveSlot::Question));
        assert_eq!(rows[0].1.role, "user");
        assert_eq!(rows[0].1.content, "run it");
        assert_eq!(rows[1].0, LiveRow::User(LiveSlot::Injected(0)));
        assert_eq!(rows[1].1.role, "user");
        assert_eq!(rows[1].1.content, "and then this");
        assert_eq!(rows[2].0, LiveRow::Card(0));
        assert_eq!(rows[3].0, LiveRow::Card(1));
        assert_eq!(rows[4].0, LiveRow::Card(2));
        assert!(rows.iter().all(|(_, row)| row.session_id == session));
        assert!(rows[2..].iter().all(|(_, row)| row.role == "assistant"));
        assert_eq!(rows[2].1.content, "First exact entry");
        assert!(rows[3].1.content.ends_with("bash: cargo test"));
        assert!(!rows[3].1.content.contains("First exact entry"));
        assert_eq!(rows[4].1.content, "Second exact entry");
    }

    /// #2925: a live row the store already holds resolves to the row it stands
    /// for, so a rewrite cuts that copy instead of leaving a second one above
    /// it. Nothing stored yet means there is nothing to cut.
    #[test]
    fn live_slot_sequence_finds_the_stored_copy() {
        let session = uuid::Uuid::new_v4();
        let mut live = LiveTurn::default();
        live.begin("run it".into());
        live.injected.push("and then this".into());

        let mut rows: Vec<Message> = Vec::new();
        assert_eq!(
            live_slot_sequence(&live, &rows, LiveSlot::Question),
            None,
            "nothing stored yet"
        );
        rows.push(Message::new(session, "user".into(), "run it".into(), 7));
        assert_eq!(
            live_slot_sequence(&live, &rows, LiveSlot::Question),
            Some(7),
            "the question the store took is the row to cut"
        );
        assert_eq!(
            live_slot_sequence(&live, &rows, LiveSlot::Injected(0)),
            None,
            "a message the store has not taken yet has no sequence"
        );
    }

    /// #2442: the rows wear Telegram's marks, not the terminal's tick and cross,
    /// so the block reads like the card the other surfaces draw.
    #[test]
    fn tool_rows_use_the_telegram_icons() {
        let running = ToolCall::running("bash".into(), "bash: ls".into());
        let done = ToolCall {
            name: "bash".into(),
            task_id: None,
            description: "bash: ls".into(),
            success: true,
            done: true,
        };
        let failed = ToolCall {
            name: "bash".into(),
            task_id: None,
            description: "bash: ls".into(),
            success: false,
            done: true,
        };
        assert_eq!(
            tool_mark(&running).0,
            "\u{2699}\u{fe0f}",
            "gear while running"
        );
        assert_eq!(tool_mark(&done).0, "\u{2705}", "check when it worked");
        assert_eq!(tool_mark(&failed).0, "\u{274c}", "cross when it failed");
        assert!(
            !tool_mark(&done).0.contains('\u{2713}'),
            "the terminal's tick must not leak into the card"
        );
    }

    /// #2632: the settled card prints the live card's footer, in the live
    /// card's own words, so finishing changes the verb and nothing else. The
    /// header stays a name, never a cost (#2442).
    #[test]
    fn the_settled_card_keeps_the_live_cards_footer() {
        let mut live = LiveTurn::default();
        live.begin("go".into());
        live.push_tool(ToolCall::running("bash".into(), "bash: ls".into()));
        let footer = live_card_footer(&live, (Some(72_000), 200_000)).expect("footer");
        assert!(footer.contains("ctx: 72K/200K 36%"), "got {footer}");
        let (lead, _) = live_status_line(&live);
        assert!(
            !lead.contains("ctx:"),
            "the header must stay ctx free: {lead}"
        );

        // Settled: same segment, plus the count it made and the clock it took,
        // and a head that states the verdict instead of the step tally.
        let turn = Turn {
            header: Some("\u{2705} 1 step \u{b7} 1 tool call".into()),
            summary: TurnSummary {
                tool_calls: 1,
                duration_secs: 24,
                ..Default::default()
            },
            metrics: Some(TurnMetrics {
                ctx_used: 72_000,
                ctx_max: 200_000,
                tps: Some(58.0),
                tool_calls: 1,
            }),
            anchor: "a".into(),
            blocks: Vec::new(),
            final_idx: None,
            origin: None,
        };
        const FOOTER: &str = concat!(
            "\u{1f6e0}\u{fe0f} 1 tool call \u{b7} \u{1f9e0} ctx: 72K/200K 36% \u{b7} ",
            "\u{26a1}\u{fe0f} 58 tok/s \u{b7} \u{23f1} 0:24",
        );
        let footer = turn_footer_text(&turn);
        assert_eq!(footer.as_deref(), Some(FOOTER), "the footer stays one line");
        assert_eq!(
            settled_verdict(&turn),
            ("\u{2705}", "Finished"),
            "a clean turn says Finished, not its step count"
        );
        assert!(
            !turn.header.as_deref().unwrap_or_default().contains("ctx:"),
            "the header never carries ctx"
        );
    }

    /// #2632: a turn this process never measured claims no ctx, no rate and no
    /// clock rather than borrowing the session's current numbers (#2324 D3).
    #[test]
    fn a_turn_with_no_record_claims_no_numbers() {
        let measured = Turn {
            header: Some("\u{2705} 2 steps".into()),
            summary: TurnSummary {
                tool_calls: 2,
                duration_secs: 0,
                ..Default::default()
            },
            metrics: None,
            anchor: "b".into(),
            blocks: Vec::new(),
            final_idx: None,
            origin: None,
        };
        assert_eq!(
            turn_footer_text(&measured).as_deref(),
            Some("\u{1f6e0}\u{fe0f} 2 tool calls"),
            "the count it knows, nothing it does not"
        );
        let unmeasured = Turn {
            header: Some("x".into()),
            summary: TurnSummary::default(),
            metrics: None,
            anchor: "c".into(),
            blocks: Vec::new(),
            final_idx: None,
            origin: None,
        };
        assert!(
            turn_footer_text(&unmeasured).is_none(),
            "no record, no number"
        );
        // The tally alone is not the verdict (#2707): a failed call with no
        // answer after it is the shape of a turn that ended on the failure.
        let dead_end = Turn {
            header: Some("\u{274c} 1 step \u{b7} 1 tool call".into()),
            summary: TurnSummary {
                tool_calls: 1,
                failed: 1,
                ..Default::default()
            },
            metrics: None,
            anchor: "d".into(),
            blocks: vec![Block::Tools {
                calls: vec![ToolCall {
                    name: "bash".into(),
                    task_id: None,
                    description: "bash: exit 1".into(),
                    success: false,
                    done: true,
                }],
            }],
            final_idx: None,
            origin: None,
        };
        assert_eq!(
            settled_verdict(&dead_end),
            ("\u{274c}", "Failed"),
            "one failed call and no answer after it, the head says Failed"
        );
        assert_eq!(clock_glyph(9), "\u{23f1} 0:09", "the clock pads seconds");
        assert_eq!(clock_glyph(3_725), "\u{23f1} 1:02:05", "and rolls hours");
    }

    /// #2707: the verdict asks whether the turn ENDED on a failure, not how
    /// many calls failed along the way. A refusal the model worked around
    /// leaves assistant text after its failed call, and that turn finished its
    /// job. Only the LAST failure counts: text between two failures excuses the
    /// first and not the second.
    #[test]
    fn answered_after_last_failure() {
        fn failed_call() -> ToolCall {
            ToolCall {
                name: "bash".into(),
                task_id: None,
                description: "bash: exit 1".into(),
                success: false,
                done: true,
            }
        }
        fn answer(text: &str) -> Block {
            Block::Msg {
                role: "assistant".into(),
                content: text.into(),
                time: String::new(),
                placeholder: false,
                message_id: None,
                forward: None,
            }
        }
        fn turn(blocks: Vec<Block>, failed: usize) -> Turn {
            Turn {
                header: Some("x".into()),
                summary: TurnSummary {
                    tool_calls: failed,
                    failed,
                    ..Default::default()
                },
                metrics: None,
                anchor: "f".into(),
                blocks,
                final_idx: None,
                origin: None,
            }
        }

        let recovered = turn(
            vec![
                Block::Tools {
                    calls: vec![failed_call()],
                },
                answer("done"),
            ],
            1,
        );
        assert!(
            answered_after_the_last_failure(&recovered),
            "text after the failure is the answer the turn was working toward"
        );
        assert_eq!(
            settled_verdict(&recovered),
            ("\u{2705}", "Finished"),
            "a self-corrected refusal is not a failed turn"
        );

        let dead_end = turn(
            vec![
                answer("trying"),
                Block::Tools {
                    calls: vec![failed_call()],
                },
            ],
            1,
        );
        assert!(
            !answered_after_the_last_failure(&dead_end),
            "a failure after the last text is a dead end"
        );
        assert_eq!(
            settled_verdict(&dead_end),
            ("\u{274c}", "Failed"),
            "a turn that ends on a failure says Failed"
        );

        let two_failures = turn(
            vec![
                Block::Tools {
                    calls: vec![failed_call()],
                },
                answer("let me try another way"),
                Block::Tools {
                    calls: vec![failed_call()],
                },
            ],
            2,
        );
        assert_eq!(
            settled_verdict(&two_failures),
            ("\u{274c}", "Failed"),
            "the LAST failure is the one the verdict reads"
        );

        let clean = turn(vec![answer("all good")], 0);
        assert!(
            !answered_after_the_last_failure(&clean),
            "a turn with no failed call has nothing to answer"
        );
        assert_eq!(settled_verdict(&clean), ("\u{2705}", "Finished"));

        let errored = Turn {
            summary: TurnSummary {
                has_error: true,
                ..Default::default()
            },
            ..turn(vec![answer("the answer arrived anyway")], 0)
        };
        assert_eq!(
            settled_verdict(&errored),
            ("\u{274c}", "Failed"),
            "a harness error row still means Failed, whatever came after it"
        );
    }

    /// #2811: the reload reads the stop back from its own row, so a turn the
    /// user stopped still settles as Stopped after a restart, a switch or a
    /// reload. Without this the card came back as `✅ Finished` ten seconds
    /// after the user had stopped it.
    #[test]
    fn a_stopped_row_settles_the_turn_as_stopped() {
        let rows = vec![
            row("user", "do the thing", 1),
            row("assistant", "partway through", 2),
            row(TURN_STOPPED_ROLE, "Stopped.", 3),
        ];
        let (_, built) = turns(&rows, 3);
        assert_eq!(built.len(), 1, "one turn: the question and its stop");
        let turn = &built[0];
        assert!(
            turn.summary.stopped,
            "the row carries the stop into the summary"
        );
        assert!(!turn.summary.has_error, "a stop is not an error");
        assert_eq!(settled_verdict(turn), ("\u{23f9}", "Stopped"));
        // The answer the turn had streamed is still the turn's answer, so the
        // reloaded card shows the text the user was reading when they stopped
        // it, not a question and a verdict with a hole between them (#2851).
        let final_idx = turn
            .final_idx
            .expect("the streamed answer is the turn's final block");
        match &turn.blocks[final_idx] {
            Block::Msg { content, .. } => assert_eq!(content, "partway through"),
            _ => panic!("the final answer is a message block"),
        }
    }

    /// The stop is asked first (#2811): a turn the user stopped after an error
    /// row is still a stop, because the user ended it and the card must say so
    /// rather than blame the turn.
    #[test]
    fn a_stop_outranks_an_error_row_in_the_verdict() {
        let rows = vec![
            row("user", "do the thing", 1),
            row("error", "the provider dropped the stream", 2),
            row(TURN_STOPPED_ROLE, "Stopped.", 3),
        ];
        let (_, built) = turns(&rows, 3);
        let turn = &built[0];
        assert!(turn.summary.has_error && turn.summary.stopped);
        assert_eq!(
            settled_verdict(turn),
            ("\u{23f9}", "Stopped"),
            "the user ended this turn, so the cross would blame the wrong thing"
        );
    }

    /// #2442: the live card is the only block now, so the pane never grows a
    /// separate tools ledger with its own count beside it.
    #[test]
    fn the_live_pane_draws_one_card_not_a_ledger_plus_a_status_line() {
        const SRC: &str = include_str!("transcript.rs");
        let (_, after) = SRC
            .split_once(["fn live_", "view("].concat().as_str())
            .expect("live_view exists");
        let (live_src, _) = after
            .split_once(["/// The transcript pane"].concat().as_str())
            .or_else(|| after.split_once("\n}\n"))
            .expect("live_view ends");
        assert!(
            !live_src.contains(["Block::", "Tools"].concat().as_str()),
            "the live pane must not draw the tools ledger any more"
        );
        assert!(
            !live_src.contains(["status_", "line(live)"].concat().as_str()),
            "nor a status line below the rows"
        );
    }

    /// The live turn is the only copy of the answer the user can see while the
    /// transcript is short of a settled turn, so its rows have to take part in
    /// a drag exactly like the settled rows do. They were the one renderer left
    /// out, which is how a stranded live panel became a pane with nothing
    /// selectable in it.
    #[test]
    fn the_live_pane_copies_like_the_settled_rows() {
        const SRC: &str = include_str!("transcript.rs");
        let (_, after) = SRC
            .split_once(["fn live_", "view("].concat().as_str())
            .expect("live_view exists");
        let (live_src, _) = after
            .split_once(["/// The transcript pane"].concat().as_str())
            .expect("live_view ends");
        assert!(
            live_src.contains(["interaction: Live", "Interaction<'_>,"].concat().as_str()),
            "the live pane takes the pane's own drag state"
        );
        // The parameters that would not fit on the signature ride in that
        // bundle, so the drag state has to be one of them (#2925).
        assert!(
            live_src.contains(["let Live", "Interaction {"].concat().as_str())
                && live_src.contains("\n        drag,\n"),
            "the live pane unpacks the drag state it was handed"
        );
        assert!(
            SRC.contains(["drag: Option<&'a Rc<", "CopyDrag>>,"].concat().as_str()),
            "the bundle carries the pane's drag state through to the rows"
        );
        assert_eq!(
            live_src
                .matches(["live_row_", "body("].concat().as_str())
                .count(),
            2,
            "the question and the queued rows both route through the body"
        );
        assert_eq!(
            live_src
                .matches(["live_block(drag, &block"].concat().as_str())
                .count(),
            1,
            "the answer takes the same drag state the question does"
        );
        let (_, helper) = SRC
            .split_once(["fn live_", "block("].concat().as_str())
            .expect("live_block exists");
        let (helper_body, _) = helper.split_once("\n}\n").expect("live_block ends");
        assert!(
            helper_body.contains(["selectable_", "row("].concat().as_str()),
            "a live row is the same selectable row the transcript draws"
        );
    }

    /// #2678: the rows that are not messages have to copy too. A tool call, the
    /// completed plan card and the live card's ledger each draw their text
    /// through the same selectable segment, and each one's copy text is the
    /// string it paints, so a drag over one name copies that name alone.
    #[test]
    fn every_text_row_copies_not_just_the_messages() {
        const SRC: &str = include_str!("transcript.rs");
        let (_, tools) = SRC
            .split_once(["fn tools_", "block("].concat().as_str())
            .expect("tools_block exists");
        let (tools_body, _) = tools.split_once("\n}\n").expect("tools_block ends");
        assert!(
            tools_body.contains(["selectable_", "styled_text("].concat().as_str()),
            "a tool call's description is a selectable segment"
        );
        assert!(
            tools_body.contains(["tool_", "line(call)"].concat().as_str()),
            "the row draws exactly the text it copies"
        );
        let (_, card) = SRC
            .split_once(["fn live_card_", "body("].concat().as_str())
            .expect("live_card_body exists");
        let (card_src, _) = card.split_once("\n}\n").expect("live_card_body ends");
        assert!(
            card_src.contains(["texts.push(Rc::from(row_", "text))"].concat().as_str()),
            "the live card's ledger registers its own copy row"
        );
        assert!(
            card_src.contains(
                ["live_card_line(line, Some(&", "selection))"]
                    .concat()
                    .as_str()
            ),
            "every ledger line is drawn as a segment of that row"
        );
        let (_, block) = SRC
            .split_once(["fn block_", "text("].concat().as_str())
            .expect("block_text exists");
        let (block_src, _) = block.split_once("\n}\n").expect("block_text ends");
        assert!(
            block_src.contains(["map(tool_", "line)"].concat().as_str()),
            "the copy text of a tool block is the lines the pane draws"
        );
    }

    #[test]
    fn drag_copy_release_clears_only_a_selection_it_copied() {
        let drag = CopyDrag::default();
        drag.texts.borrow_mut().push("drag to copy".into());

        // An unmoved click: anchor and end sit on the same point, so there is
        // no range to copy and the release stays silent (#2587).
        drag.anchor.set(Some(TextPoint::new(0, 4)));
        drag.end.set(Some(TextPoint::new(0, 4)));
        assert!(!drag.has_selection(), "a click selects no range");
        assert_eq!(drag.clipboard_item(), None, "so it has nothing to copy");

        // A drag over real characters copies, and the release clears the
        // highlight the moment that text lands.
        drag.end.set(Some(TextPoint::new(0, 8)));
        assert!(drag.has_selection());
        assert!(drag.clipboard_item().is_some());
        drag.clear_selection();
        assert!(!drag.has_selection(), "the copied range stops painting");
        assert_eq!(drag.range(), None, "so no row stays highlighted");
        assert_eq!(
            drag.clipboard_item(),
            None,
            "and there is nothing left to copy twice"
        );
    }

    #[test]
    fn drag_copy_announces_through_one_listener_and_ends_outside_too() {
        const SRC: &str = include_str!("transcript.rs");
        // One release path, wherever the gesture ended: it copies, then tells
        // the composer, so a landed copy is acknowledged exactly once.
        let (_, release) = SRC
            .split_once(
                [
                    "pub fn release(&self, window: &mut Window",
                    ", app: &mut App) {",
                ]
                .concat()
                .as_str(),
            )
            .expect("CopyDrag owns the release path");
        let (body, _) = release
            .split_once("\n    }\n")
            .expect("the release path ends");
        let copied = body
            .find(["finish", "_copy(app)"].concat().as_str())
            .expect("the release copies");
        let announced = body
            .find(["announce", "_copied(app)"].concat().as_str())
            .expect("the release announces");
        assert!(
            copied < announced,
            "a copy has to land before the composer confirms it"
        );
        assert_eq!(
            SRC.matches(
                ["let copied = self.", "finish_copy(app);"]
                    .concat()
                    .as_str()
            )
            .count(),
            1,
            "the clipboard is written from one place, not once per caller"
        );
        assert!(
            SRC.contains(["on_mouse_up_", "out(MouseButton::Left"].concat().as_str()),
            "a release past the pane's edge still ends the drag"
        );
        assert!(
            !SRC.contains(["d.", "write_to_clipboard(app);"].concat().as_str()),
            "no caller writes the clipboard without clearing the selection"
        );
    }
    fn forwarded_row(content: &str, sequence: i32, batch: uuid::Uuid, label: &str) -> Message {
        let mut m = row("user", content, sequence);
        m.id = uuid::Uuid::new_v4();
        m.session_id = uuid::Uuid::new_v4();
        m.forward = Some(Box::new(opencrabs::db::models::ForwardProvenance {
            from_session: uuid::Uuid::new_v4(),
            from_message: uuid::Uuid::new_v4(),
            label: label.to_string(),
            batch,
        }));
        m
    }

    #[test]
    fn one_forward_batch_is_one_turn_with_one_header() {
        let batch = uuid::Uuid::new_v4();
        let rows = vec![
            forwarded_row("picked one", 0, batch, "Release planning"),
            forwarded_row("picked two", 1, batch, "Release planning"),
            forwarded_row("picked three", 2, batch, "Release planning"),
        ];
        let (_, turns) = turns(&rows, 3);
        assert_eq!(turns.len(), 1, "a batch must not open one turn per row");
        let marks: Vec<&ForwardMark> = turns[0]
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Msg { forward, .. } => forward.as_ref(),
                _ => None,
            })
            .collect();
        assert_eq!(marks.len(), 3);
        assert_eq!(
            marks.iter().filter(|m| m.first).count(),
            1,
            "exactly one row of the batch carries the header"
        );
        assert!(marks[0].first, "the header sits on the batch's first row");
    }

    #[test]
    fn two_separate_forwards_are_two_batches() {
        let first = uuid::Uuid::new_v4();
        let second = uuid::Uuid::new_v4();
        let rows = vec![
            forwarded_row("a", 0, first, "Session A"),
            forwarded_row("b", 1, first, "Session A"),
            forwarded_row("c", 2, second, "Session B"),
        ];
        let (_, turns) = turns(&rows, 3);
        assert_eq!(turns.len(), 2);
        let headers: Vec<String> = turns
            .iter()
            .flat_map(|t| t.blocks.iter())
            .filter_map(|b| match b {
                Block::Msg {
                    forward: Some(mark),
                    ..
                } if mark.first => Some(forward_header(&mark.label)),
                _ => None,
            })
            .collect();
        assert_eq!(
            headers,
            vec!["Forwarded from Session A", "Forwarded from Session B"]
        );
    }

    #[test]
    fn a_forwarded_row_is_stored_as_a_user_row_so_the_turn_never_reads_it_as_its_own() {
        let batch = uuid::Uuid::new_v4();
        let rows = vec![forwarded_row(
            "answer copied from elsewhere",
            0,
            batch,
            "Other",
        )];
        let (_, turns) = turns(&rows, 1);
        let block = &turns[0].blocks[0];
        assert!(
            matches!(block, Block::Msg { role, .. } if role == "user"),
            "a forwarded copy is user content, not assistant output"
        );
    }

    /// A settled card's numbers come back from the row the agent stamped
    /// (#2985). They used to live only in this process's memory, so a reload
    /// rebuilt every finished card with a bare clock and no ctx and no rate:
    /// measured, drawn, and then dropped the moment the window reopened.
    #[test]
    fn a_settled_turn_rebuilds_its_numbers_from_its_row() {
        let mut answer = row("assistant", "Done, the parser is fixed.", 1);
        answer.input_tokens = Some(73_000);
        answer.ctx_window = Some(200_000);
        answer.tokens_per_sec = Some(42.5);
        answer.tool_calls = Some(14);
        answer.duration_secs = Some(198);
        let rows = vec![row("user", "fix the parser", 0), answer];

        let (_, found) = turns(&rows, 2);
        assert_eq!(found.len(), 1);
        let metrics = found[0]
            .metrics
            .expect("a stamped row rebuilds the reading it measured");
        assert_eq!(metrics.ctx_used, 73_000);
        assert_eq!(metrics.ctx_max, 200_000);
        assert_eq!(metrics.tps, Some(42.5));
        // The ledger was never written, so the row is the only witness to the
        // 14 calls the reader watched.
        assert_eq!(metrics.tool_calls, 14);
        assert_eq!(found[0].summary.tool_calls, 14);
        assert_eq!(found[0].summary.duration_secs, 198);

        // A row written before the columns existed has no reading of its own,
        // and an empty card must not borrow the previous turn's budget.
        let bare = [row("user", "hi", 0), row("assistant", "hello", 1)];
        let (_, unread) = turns(&bare, 2);
        assert!(unread[0].metrics.is_none());
    }

    /// A message the agent took mid-turn opens no card of its own (#2986). The
    /// live turn never ended, so the reader watched one busy period; splitting
    /// here drew a second card and moved the calls that followed onto a turn
    /// that owned none of them.
    #[test]
    fn a_continuation_row_does_not_split_the_turn() {
        let mut queued = row("user", "also check the lexer", 2);
        queued.id = uuid::Uuid::new_v4();
        queued.continuation = true;
        let rows = vec![
            row("user", "fix the parser", 0),
            row("assistant", "Working on it.", 1),
            queued,
            row("assistant", "Both done.", 3),
        ];

        let (_, found) = turns(&rows, 4);
        assert_eq!(
            found.len(),
            1,
            "a queued message must not open a second card"
        );
        let asked = found[0]
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::Msg { role, .. } if role == "user"))
            .count();
        assert_eq!(asked, 2, "both of the reader's messages stay in the turn");

        // The mark is what keeps them together: the same rows without it are
        // the two turns this defect used to draw.
        let mut unmarked = rows.clone();
        unmarked[2].continuation = false;
        let (_, split) = turns(&unmarked, 4);
        assert_eq!(split.len(), 2);
    }

    #[test]
    fn the_forward_header_names_the_source_and_falls_back_when_unnamed() {
        assert_eq!(
            forward_header("Release planning"),
            "Forwarded from Release planning"
        );
        assert_eq!(forward_header("   "), "Forwarded message");
    }

    #[test]
    fn drag_copy_row_release_ends_the_drag_where_it_started() {
        const SRC: &str = include_str!("transcript.rs");
        // Match the name alone, not the opening paren: the row builder is
        // generic over its child, so `fn selectable_row(` never appears as a
        // definition and the first match would be this very string literal.
        let (_, after) = SRC
            .split_once("fn selectable_row")
            .expect("the drag rows exist");
        let (row, _) = after.split_once("\n}\n").expect("the row builder ends");
        assert!(
            row.contains(["on_mouse_up(MouseButton::", "Left"].concat().as_str()),
            "the row that starts a drag has to end it too: gpui runs a bubble \
             mouse-up handler only on a hitbox that is hovered, and the pane \
             behind the row is not guaranteed to be that hitbox"
        );
        assert!(
            row.contains(["release.", "release(window, app)"].concat().as_str()),
            "the row release goes through the one copy path"
        );
    }

    /// The duplicate the reader sees mid-turn: a reload installs the rows for
    /// the turn the card is still drawing, so the screen holds two copies of
    /// the question, the header and the answer. Identity is the question plus
    /// its second, never the row's position.
    #[test]
    fn the_running_turn_is_recognised_in_the_rows_it_reloads() {
        let mut live = LiveTurn::default();
        live.begin("audit the repo config".into());
        let stamped = live_time(live.sent_at);
        let turn_with = |question: &str, time: String| Turn {
            header: None,
            summary: TurnSummary::default(),
            metrics: None,
            anchor: format!("{question}@{time}"),
            blocks: vec![Block::Msg {
                role: "user".into(),
                content: question.into(),
                time,
                placeholder: false,
                message_id: None,
                forward: None,
            }],
            final_idx: None,
            origin: None,
        };
        let turn = turn_with("audit the repo config", stamped.clone());
        assert!(
            newest_live_turn_matches(&turn, &live),
            "the newest row is the question the card is drawing"
        );

        // The write can land a second after the send stamped the card.
        let later = live
            .sent_at
            .and_then(|at| at.checked_add_signed(chrono::TimeDelta::seconds(1)))
            .map(|at| live_time(Some(at)))
            .unwrap_or_default();
        assert!(
            newest_live_turn_matches(&turn_with("audit the repo config", later), &live),
            "a row stamped a second later is still the same exchange"
        );

        // A different question is a different turn, however close in time.
        assert!(
            !newest_live_turn_matches(&turn_with("something else", stamped), &live),
            "a different question must not hide its answer"
        );

        // A row read back once identifies the exchange for good. A write that
        // landed minutes late still belongs to this card, and matching by
        // seconds alone would put the persisted turn and the card on screen
        // together, which is the duplicate this fixes.
        let mut known = LiveTurn::default();
        known.begin("audit the repo config".into());
        known.landed = true;
        let drifted = known
            .sent_at
            .and_then(|at| at.checked_add_signed(chrono::TimeDelta::minutes(3)))
            .map(|at| live_time(Some(at)))
            .unwrap_or_default();
        assert!(
            newest_live_turn_matches(&turn_with("audit the repo config", drifted.clone()), &known),
            "a question already read back is this exchange however late it was stamped"
        );
        assert!(
            !newest_live_turn_matches(&turn_with("something else", drifted), &known),
            "the text still decides, so a late stamp cannot hide another turn"
        );
    }

    /// A turn resumed after a restart is drawn from a row the previous process
    /// already wrote, so the card has to claim that row from its first frame.
    /// The row keeps the original send time while the card stamps the resume
    /// time, which can be minutes later, and matching on seconds alone painted
    /// the question twice: once from the row, once from the echo (#2740).
    #[test]
    fn a_resumed_turn_hides_the_question_it_already_owns() {
        let mut live = LiveTurn::default();
        live.resume("audit the repo config".into());
        let resumed_at = live.sent_at.expect("a resumed turn is stamped");
        let original = resumed_at
            .checked_sub_signed(chrono::TimeDelta::minutes(2))
            .map(|at| live_time(Some(at)))
            .unwrap_or_default();
        let turn = Turn {
            header: None,
            summary: TurnSummary::default(),
            metrics: None,
            anchor: format!("audit the repo config@{original}"),
            blocks: vec![Block::Msg {
                role: "user".into(),
                content: "audit the repo config".into(),
                time: original,
                placeholder: false,
                message_id: None,
                forward: None,
            }],
            final_idx: None,
            origin: None,
        };
        let newest_is_live = newest_live_turn_matches(&turn, &live);
        assert!(
            newest_is_live,
            "the resumed card draws the row the crashed process already wrote"
        );
        assert!(
            persisted_turn_is_hidden(0, 0, newest_is_live),
            "the row stays out while the resumed card draws the same question"
        );
    }

    /// Resuming is not a fresh send: the row exists, so the card says so once
    /// and stops asking whether the newest persisted turn is its own.
    #[test]
    fn resume_marks_the_turn_landed_and_keeps_the_question() {
        let mut live = LiveTurn::default();
        assert!(!live.landed, "nothing is in flight yet");
        live.resume("audit the repo config".into());
        assert_eq!(live.user.as_deref(), Some("audit the repo config"));
        assert!(live.landed, "the ledger already holds the resumed question");
        assert!(
            live.sent_at.is_some(),
            "the card still shows when the turn resumed"
        );
        // A fresh send must keep asking: its row does not exist yet.
        live.begin("audit the repo config".into());
        assert!(!live.landed, "begin is a new send, not a resume");
    }

    /// A finished answer keeps its place in the conversation while the next
    /// request runs. The card owns one exchange at a time, so only the turn it
    /// is drawing may be hidden; the previous turn prints from its rows even
    /// though the new turn holds the busy flag for its whole duration (#2709).
    #[test]
    fn the_previous_answer_is_drawn_while_the_next_turn_runs() {
        // Four turns on screen, the fourth being the one the card draws.
        let last = 3;
        assert!(
            !persisted_turn_is_hidden(2, last, true),
            "the answer just finished must not vanish when a new request starts"
        );
        assert!(
            !persisted_turn_is_hidden(0, last, true),
            "older turns are never hidden by the live card"
        );
        assert!(
            persisted_turn_is_hidden(last, last, true),
            "the exchange the card is drawing stays out of the rows"
        );
        assert!(
            !persisted_turn_is_hidden(last, last, false),
            "with no card on screen the newest turn prints from its rows"
        );
    }

    /// Narration is the card's own summary, never a chat row of its own: the
    /// closed card previews the first paragraph of the intermediate that is
    /// happening now and replaces it when the next one arrives, and the body
    /// prints every paragraph in order with its full body once the card is
    /// opened. `collapsed_narration` names the newest one, which is the gate
    /// the card asks before it draws any prose at all.
    #[test]
    fn narration_previews_inside_the_collapsed_card() {
        let mut live = LiveTurn::default();
        live.begin("go".into());
        live.push_tool(ToolCall::running("bash".into(), "bash: ls".into()));
        live.push_narration("I'll audit the repo config first.");
        live.push_narration("Then I'll check the runner setup.");
        let said: Vec<&str> = live.narration().collect();
        assert_eq!(
            said,
            vec![
                "I'll audit the repo config first.",
                "Then I'll check the runner setup."
            ],
            "narration keeps the order it was spoken in"
        );
        assert_eq!(
            collapsed_narration(&live).as_deref(),
            Some("Then I'll check the runner setup."),
            "the gate names the newest paragraph the turn spoke"
        );
        assert_eq!(
            live.answer(),
            None,
            "narration is not the answer: the bubble below the card stays empty"
        );

        let mut quiet = LiveTurn::default();
        quiet.begin("go".into());
        quiet.push_tool(ToolCall::running("bash".into(), "bash: ls".into()));
        assert_eq!(
            collapsed_narration(&quiet),
            None,
            "a card that has said nothing previews nothing"
        );
    }

    /// The provider reports one paragraph twice and the two copies arrive in
    /// either order. When the streamed copy lands second, the whole paragraph
    /// used to stay in the answer buffer, so the bubble below the card printed
    /// the prose the card was already previewing at its top: one paragraph
    /// drawn twice, above and below the same card (#3023).
    #[test]
    fn a_narration_streamed_after_it_was_reported_never_becomes_the_answer() {
        let mut live = LiveTurn::default();
        live.begin("go".into());
        live.push_narration("Reading the runner config.");
        assert_eq!(
            live.answer(),
            None,
            "an intermediate paragraph is not the answer"
        );

        // The same paragraph, chunk by chunk, the way the provider replays it.
        // The buffer only equals the narration once its last chunk has landed,
        // and that is the moment it is drained.
        let now = std::time::Instant::now();
        for chunk in ["Reading the", " runner", " config."] {
            live.note_chunk_at(chunk, now);
        }
        assert_eq!(
            live.answer(),
            None,
            "a replay of the narration never reaches the answer bubble"
        );

        // An answer that follows is untouched: it appends to the drained
        // buffer and draws in full.
        live.note_chunk_at(" Done.", now);
        assert_eq!(
            live.answer(),
            Some(" Done."),
            "the answer after the paragraph survives the drain"
        );
    }

    /// The preview clips on a character boundary, so a long paragraph in a
    /// non-ASCII language never splits a glyph.
    #[test]
    fn a_collapsed_preview_clips_on_a_character_boundary() {
        let mut live = LiveTurn::default();
        live.begin("go".into());
        live.push_narration(&"é".repeat(COLLAPSED_NARRATION_CHARS + 40));
        let preview = collapsed_narration(&live).expect("a preview");
        assert_eq!(
            preview.chars().count(),
            COLLAPSED_NARRATION_CHARS + 1,
            "the budget plus the ellipsis"
        );
        assert!(preview.ends_with('\u{2026}'), "a clipped preview says so");
    }

    /// The preview renders under `.line_clamp(3)`. gpui shapes each
    /// newline-separated line against the budget the earlier lines left, and
    /// subtracts with overflow once a line wraps past the clamp, aborting the
    /// window (#2731). The preview must stay a single source line so that
    /// subtraction can never run.
    #[test]
    fn a_collapsed_preview_is_a_single_source_line() {
        let mut live = LiveTurn::default();
        live.begin("go".into());
        let first = "word ".repeat(40);
        live.push_narration(&format!("{first}\nand a second paragraph"));
        let preview = collapsed_narration(&live).expect("a preview");
        assert!(
            !preview.contains('\n') && !preview.contains('\r'),
            "a clamped preview carries no line break gpui could underflow on"
        );
        assert!(
            !preview.contains("  "),
            "whitespace runs collapse to a single space"
        );
    }

    /// The preview is the paragraph the narration opened with, not every
    /// paragraph run together (#3008). A turn narrates between its calls, and a
    /// preview that flattened all of them spent its budget on a wall of prose:
    /// the card led with three paragraphs smeared onto one line and the first
    /// sentence was the only part of it a reader could place.
    #[test]
    fn a_collapsed_preview_is_the_first_paragraph_only() {
        let mut live = LiveTurn::default();
        live.begin("go".into());
        live.push_narration(
            "Reading the pane now.\nAnd a second line of it.\n\nThe tail paragraph \
             the preview must never reach.",
        );
        let preview = collapsed_narration(&live).expect("a preview");
        assert_eq!(
            preview, "Reading the pane now. And a second line of it.",
            "the paragraph's own lines join, and the next paragraph stays out"
        );

        // A narration that opens with blank lines still previews its first
        // sentence rather than nothing at all.
        let mut padded = LiveTurn::default();
        padded.begin("go".into());
        padded.push_narration("\n\n  Leading blanks first.\n\nSecond paragraph.");
        assert_eq!(
            collapsed_narration(&padded).as_deref(),
            Some("Leading blanks first.")
        );
    }

    /// One drawn text segment of an inline-crab line: the offset the row's copy
    /// string gives it. This is the transcript's own `begin_segment` rule,
    /// written out so the arithmetic below can be replayed without a window.
    fn segment_start(offset: &mut usize, segments: &mut usize, accounted: usize) -> usize {
        let start = if *segments == 0 { 0 } else { *offset + 1 };
        *offset = start + accounted;
        *segments += 1;
        start
    }

    /// A flex row breaks between children, never inside one, so a long run of
    /// words is cut at its spaces (#2771). Each chunk ends after its space, and
    /// the chunk lengths are what the selection accounting consumes.
    #[test]
    fn an_inline_line_wraps_at_its_spaces() {
        let chunks = inline_chunks("one two three", 0..13, 13);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].0, 0..4);
        assert_eq!(chunks[1].0, 4..8);
        assert_eq!(chunks[2].0, 8..13);
        // The drawn bytes of the run are exactly the chunks, in order.
        assert_eq!(
            chunks.iter().map(|(range, _)| range.len()).sum::<usize>(),
            13
        );
        // A single word is one chunk that claims the whole run.
        assert_eq!(inline_chunks("hi ", 0..3, 3), vec![(0..3, 3)]);
    }

    /// The reason `inline_chunks` carries lengths at all: replay what
    /// `inline_crabs` declares to `SelectionContext` and every text chunk must
    /// start at the offset the whole, unsplit line puts it at. A picture takes
    /// no segment, and its bytes ride on the run ahead of it. Drift here moves
    /// drag-select and copy by one character per split.
    #[test]
    fn split_chunks_keep_the_offsets_of_the_whole_line() {
        for line in [
            "hi :cry: there",
            "one two :ok: three four five",
            ":cry: a long line of words still wraps",
            "a :ok: b",
            ":cry:",
            "plain words only",
        ] {
            let Some(pieces) = topic_icons::inline_pieces(line) else {
                continue;
            };
            let mut offset = 0;
            let mut segments = 0;
            for piece in pieces {
                if piece.crab.is_some() {
                    continue;
                }
                if piece.range.is_empty() {
                    segment_start(&mut offset, &mut segments, piece.accounted);
                    continue;
                }
                let chunks = inline_chunks(line, piece.range.clone(), piece.accounted);
                assert!(!chunks.is_empty(), "{line}: a run draws nothing");
                for (range, accounted) in chunks {
                    let start = segment_start(&mut offset, &mut segments, accounted);
                    assert_eq!(
                        start, range.start,
                        "{line}: a chunk starts at {start}, not {}",
                        range.start
                    );
                }
            }
            assert_eq!(offset, line.len(), "{line}: the row ends short");
        }
    }

    /// A bold span crossing a crab stays bold on both sides of it: each chunk
    /// keeps the part of the span it covers, moved onto its own bytes (#2771).
    #[test]
    fn a_highlight_follows_the_chunk_it_lands_in() {
        let bold = HighlightStyle::default();
        let highlights = vec![(0..9, bold)];
        assert!(local_highlights(&highlights, &(9..12)).is_empty());
        assert_eq!(local_highlights(&highlights, &(4..9)), vec![(0..5, bold)]);
        assert_eq!(local_highlights(&highlights, &(2..6)), vec![(0..4, bold)]);
    }

    /// Cutting a run at its spaces must keep every chunk on a char boundary: a
    /// chunk range becomes a slice of the line at paint time, and accented text
    /// or an emoji sitting next to a crab would panic there instead of failing
    /// here (#2771, #2298).
    #[test]
    fn multi_byte_runs_cut_on_char_boundaries() {
        for line in [
            "ação pedaço 🦀 fim",
            "日本語 と :cry: と 漢字",
            "olá :cry: mundo",
        ] {
            for chunks in [
                inline_chunks(line, 0..line.len(), line.len()),
                topic_icons::inline_pieces(line)
                    .map(|pieces| {
                        pieces
                            .iter()
                            .filter(|piece| piece.crab.is_none() && !piece.range.is_empty())
                            .flat_map(|piece| {
                                inline_chunks(line, piece.range.clone(), piece.accounted)
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            ] {
                for (range, _) in chunks {
                    assert!(
                        line.is_char_boundary(range.start),
                        "{line}: a chunk starts mid-character at {}",
                        range.start
                    );
                    assert!(
                        line.is_char_boundary(range.end),
                        "{line}: a chunk ends mid-character at {}",
                        range.end
                    );
                    line.get(range.clone())
                        .unwrap_or_else(|| panic!("{line}: chunk range is not a slice"));
                }
            }
        }
    }

    #[test]
    fn excerpt_lines_cut_multibyte_bodies_on_a_char_boundary() {
        let lines = [
            "ação pedaço",
            "日本語 🦀",
            "olá :cry: mundo",
            "ação fim",
            "漢字",
        ];
        let content = lines.join("\n");
        for max in 1..lines.len() {
            let (cut, hidden) = excerpt_lines(&content, max);
            let expected = lines[..max].join("\n");
            assert_eq!(
                &*cut,
                expected.as_str(),
                "max={max}: the cut must keep exactly the first {max} lines"
            );
            assert_eq!(hidden, lines.len() - max, "max={max}: hidden line count");
            assert!(
                content.starts_with(&*cut),
                "max={max}: the cut is not a prefix of the body"
            );
            assert!(
                content.is_char_boundary(cut.len()),
                "max={max}: the cut splits a character at byte {}",
                cut.len()
            );
        }
    }

    #[test]
    fn excerpt_lines_keep_a_multibyte_body_that_fits_the_window() {
        let (cut, hidden) = excerpt_lines("ação 🦀 日本語", 20);
        assert_eq!(&*cut, "ação 🦀 日本語");
        assert_eq!(hidden, 0, "a body with no newline hides nothing");

        let trailing = "ação\n日本語 🦀\n";
        let (cut, hidden) = excerpt_lines(trailing, 2);
        assert_eq!(&*cut, trailing, "nothing follows the last newline");
        assert_eq!(hidden, 0);

        let body = "🦀ação\n日本";
        let (cut, hidden) = excerpt_lines(body, 1);
        assert_eq!(&*cut, "🦀ação");
        assert_eq!(hidden, 1);
        assert!(
            body.is_char_boundary(cut.len()),
            "the cut splits the emoji at byte {}",
            cut.len()
        );
    }

    #[test]
    fn without_trailing_blanks_drops_the_empty_tail_and_keeps_the_text() {
        // The shape that made a row end on emptiness (#2981): a body whose last
        // line of text is followed by a long run of blank lines. Nothing in the
        // run is drawn, but the row still laid it out, so a scroll at the
        // bottom showed the tail instead of the message.
        let tail = format!("the last line of the answer{}", "\n".repeat(300));
        assert_eq!(
            without_trailing_blanks(&tail),
            "the last line of the answer",
            "the blank run goes"
        );

        // The whitespace at the very end goes too: a body can end on blank
        // lines that carry only spaces, and trimming terminators alone leaves
        // them in place, so the row still ends on emptiness.
        assert_eq!(
            without_trailing_blanks("answer with trailing spaces   \n"),
            "answer with trailing spaces"
        );
        assert_eq!(
            without_trailing_blanks("answer\n   \n\t\n   "),
            "answer",
            "a blank run spelled with spaces and tabs goes as well"
        );

        // Windows line endings lose both bytes of the terminator.
        assert_eq!(without_trailing_blanks("answer\r\n\r\n"), "answer");

        // Nothing to drop is not a reason to change anything.
        assert_eq!(without_trailing_blanks("answer"), "answer");
        assert_eq!(without_trailing_blanks(""), "");

        // A body made only of blank lines has no last line to keep, so the
        // whole run goes instead of leaving the emptiness behind.
        assert_eq!(without_trailing_blanks("\n\n\n"), "");
        assert_eq!(without_trailing_blanks("   \n \t\n"), "");
    }

    /// The ledger a newer provider writes inline must never reach the card
    /// (#3217). The persisted rows shed it in `next_ledger`, but the live card
    /// paints the streaming buffer and the narration entries directly, so a
    /// `<!-- tools-v2: [...] -->` block with the tool's own output inside
    /// landed in the bubble, JSON escapes and all, until the reload swapped in
    /// the stored row. The envelope is the tool's working-out, so nothing of
    /// it, and nothing of the text it wrapped, is drawn.
    #[test]
    fn a_ledger_in_the_stream_never_reaches_the_card() {
        // A real payload: rustc-style output carrying a `-->` arrow, exactly
        // the shape that made a naive non-greedy match leak the tail.
        // Written with escaped quotes rather than a raw literal: the payload
        // carries `\"` internally and a raw string would need a `"#`
        // terminator inside it.
        const LEDGER: &str = "<!-- tools-v2: [{\"d\":\"bash: grep -n \\\"fn row_blocks\\\"\",\
                              \"s\":\"true\",\"o\":\"STDOUT:\\n1372:fn row_blocks\\n \
                              --> src/gui/transcript.rs:10\"}] -->";

        let mut live = LiveTurn::default();
        live.begin("audit it".into());
        // The marker arrives split across chunks, the way the provider streams
        // it, so a per-chunk pass would leave half of it behind on each side.
        let (head, tail) = LEDGER.split_at(45);
        live.note_chunk_at(head, std::time::Instant::now());
        live.note_chunk_at(tail, std::time::Instant::now());

        let body = live.answer().unwrap_or_default().to_string();
        assert!(
            !body.contains("tools-v2") && !body.contains("<!--"),
            "the answer buffer must not carry the envelope, got {body:?}"
        );
        assert!(
            body.is_empty(),
            "a turn whose text was only a ledger has nothing to say, got {body:?}"
        );

        // The same envelope in narration and in reasoning is the same leak.
        live.push_narration(&format!("before {LEDGER} after"));
        live.push_reasoning_at(LEDGER, std::time::Instant::now());

        for (_, line) in live_card_lines(&live) {
            let text = match line {
                LiveCardLine::Narration(t)
                | LiveCardLine::Reasoning(t)
                | LiveCardLine::Pending(t) => t,
                LiveCardLine::Tool { text, .. } => text,
            };
            assert!(
                !text.contains("tools-v2") && !text.contains("<!--"),
                "a ledger reached the card's body: {text:?}"
            );
        }
        let narration: Vec<&str> = live.narration().collect();
        assert_eq!(narration.len(), 1, "one paragraph, not one per half");
        assert!(
            narration[0].starts_with("before") && narration[0].ends_with("after"),
            "the prose around the envelope survives, got {:?}",
            narration[0]
        );
    }

    /// The discarded-iteration sections are stripped the same way (#3217):
    /// the service writes them to the row under paired markers and the reload
    /// keeps them for a human, but a card painting one live showed working-out
    /// the turn had already thrown away.
    #[test]
    fn a_phantom_blocked_section_never_reaches_the_card() {
        let mut live = LiveTurn::default();
        live.begin("go".into());
        live.note_chunk_at(
            "real answer\n<!-- phantom_blocked=1 -->\ndiscarded narration\n<!-- /phantom_blocked=1 -->",
            std::time::Instant::now(),
        );
        let body = live.answer().unwrap_or_default().to_string();
        assert!(!body.contains("phantom_blocked"), "got {body:?}");
        assert!(!body.contains("discarded narration"), "got {body:?}");
        assert_eq!(body.trim(), "real answer");
    }

    /// A hidden prompt paints no question (#3269). The window's first-run
    /// welcome is a `[SYSTEM:` seed, the same shape the ledger reader already
    /// skips; without the same rule on the live card the whole scaffold shows
    /// up as the reader's own message until the answer replaces it.
    #[test]
    fn a_hidden_system_seed_paints_no_question() {
        let mut live = LiveTurn::default();
        live.begin("[SYSTEM: Setup just finished. Greet them in your own voice.]".to_string());
        assert!(
            live.user.is_none(),
            "the scaffold must never paint as a question"
        );
        assert!(live.started.is_some(), "the turn still started");

        live.begin("what is a crab".to_string());
        assert_eq!(live.user.as_deref(), Some("what is a crab"));
    }
}
