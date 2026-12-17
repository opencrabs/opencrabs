//! The window's Mission Control snapshot.
//!
//! The terminal reads four services on open and re-reads them when the
//! analytics window changes (`tui::app::mission_control`). The window reads
//! the same four and renders the same structs, so the two front ends can never
//! tell different stories about the same instance (#2426).
//!
//! Two rules from the window's other DB reads carry over: the connection is
//! made on a plain std thread with its own current-thread Tokio reactor, and
//! `Config` is never loaded from a gpui worker. gpui's threads are dispatch
//! queue threads with small stacks and no reactor, and sqlx panics there.

use opencrabs::brain::mission_control::McInboxKind;
/// The analytics window is part of the snapshot's own interface (the panels
/// label their numbers with it, and the keys move it), so the window
/// re-exports it rather than making every caller reach into the crate.
pub use opencrabs::brain::mission_control::TimeWindow;
/// The snapshot is the library's (#3394): the host serves the same struct
/// over `mission/snapshot`, so the window paints one type whichever crab
/// answered.
pub use opencrabs::brain::mission_control::snapshot::Snapshot;
use opencrabs::brain::tools::ToolRegistry;
use opencrabs::tui::app::mission_control::log_viewer::{self, LogViewerState};
use opencrabs::ui_core::crab_source::CrabSource;
use std::sync::Arc;

/// How many activity rows a card shows before its window follows the
/// selection. The snapshot itself keeps the shared 100-entry fetch limit.
pub const ACTIVITY_ROWS: usize = 12;

/// Which card the keyboard is on, in the responsive grid's row-major
/// reading order. Optional analytics cards are focusable only when painted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Panel {
    #[default]
    Inbox,
    Activity,
    Schedule,
    Totals,
    Models,
    Flakiest,
    Phantoms,
    Rsi,
    Brain,
    TopTools,
}

impl Panel {
    pub fn title(self) -> &'static str {
        match self {
            Self::Inbox => "Inbox",
            Self::Activity => "Activity",
            Self::Schedule => "Schedule",
            Self::Totals => "Totals",
            Self::Models => "Model reliability",
            Self::Flakiest => "Flakiest",
            Self::Phantoms => "Phantoms",
            Self::Rsi => "RSI applied",
            Self::Brain => "Brain files",
            Self::TopTools => "Top tools",
        }
    }

    /// Keep this presence list and `mc_analytics_cards` in the same order.
    pub fn visible(snapshot: Option<&Snapshot>) -> Vec<Self> {
        let mut panels = vec![Self::Inbox, Self::Activity, Self::Schedule, Self::Totals];
        let Some(snapshot) = snapshot else {
            return panels;
        };
        let analytics = &snapshot.analytics;
        if !analytics.model_tools.is_empty() {
            panels.push(Self::Models);
        }
        if !analytics.flakiest_tools.is_empty() {
            panels.push(Self::Flakiest);
        }
        if analytics.phantom.total > 0 {
            panels.push(Self::Phantoms);
        }
        if !analytics.rsi_top_dimensions.is_empty() {
            panels.push(Self::Rsi);
        }
        if !analytics.brain_files.is_empty() {
            panels.push(Self::Brain);
        }
        if !analytics.top_tools.is_empty() {
            panels.push(Self::TopTools);
        }
        panels
    }

    pub fn next(self, snapshot: Option<&Snapshot>) -> Self {
        let panels = Self::visible(snapshot);
        let index = panels
            .iter()
            .position(|panel| *panel == self)
            .map_or(0, |index| (index + 1) % panels.len());
        panels[index]
    }

    pub fn prev(self, snapshot: Option<&Snapshot>) -> Self {
        let panels = Self::visible(snapshot);
        let index = panels
            .iter()
            .position(|panel| *panel == self)
            .map_or(panels.len() - 1, |index| {
                (index + panels.len() - 1) % panels.len()
            });
        panels[index]
    }

    /// Each analytics card opens as one readable page.
    pub fn rows(self, snapshot: Option<&Snapshot>) -> usize {
        match self {
            Self::Inbox => snapshot.map_or(0, |s| s.inbox.len()),
            Self::Activity => snapshot.map_or(0, |s| s.activity.len()),
            Self::Schedule => snapshot.map_or(0, |s| s.schedule.len()),
            _ => usize::from(snapshot.is_some()),
        }
    }
}

/// A card opens into its panel, and a list row opens into its record.
/// Escape unwinds those two depths separately (#3467).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Depth {
    #[default]
    Grid,
    Panel,
    Record,
}

/// The focused card, its selected row and the depth open above the grid.
#[derive(Debug, Clone, Default)]
pub struct Nav {
    pub panel: Panel,
    pub selected: usize,
    pub detail: bool,
    pub depth: Depth,
}

impl Nav {
    /// Tab or `l`: the next painted card in visual reading order.
    pub fn focus_next(&mut self, snapshot: Option<&Snapshot>) {
        self.panel = self.panel.next(snapshot);
        self.selected = 0;
        self.detail = false;
        self.depth = Depth::Grid;
        self.clamp(snapshot);
    }

    /// Shift-Tab or `h`: the previous painted card.
    pub fn focus_prev(&mut self, snapshot: Option<&Snapshot>) {
        self.panel = self.panel.prev(snapshot);
        self.selected = 0;
        self.detail = false;
        self.depth = Depth::Grid;
        self.clamp(snapshot);
    }

    /// Enter opens the focused card, then its selected record.
    pub fn open_detail(&mut self, snapshot: Option<&Snapshot>) {
        if self.depth == Depth::Grid {
            self.depth = Depth::Panel;
            return;
        }
        if self.panel.rows(snapshot) > 0 {
            self.detail = true;
            self.depth = Depth::Record;
        }
    }

    /// Escape: record to panel, panel to grid. The caller leaves for Chat
    /// only when this returns false on the grid.
    pub fn back(&mut self) -> bool {
        match self.depth {
            Depth::Grid => false,
            Depth::Panel => {
                self.depth = Depth::Grid;
                true
            }
            Depth::Record => {
                self.detail = false;
                self.depth = Depth::Panel;
                true
            }
        }
    }

    /// `j` / down, `k` / up: move one row inside the focused panel.
    pub fn move_selection(&mut self, snapshot: Option<&Snapshot>, delta: i64) {
        let rows = self.panel.rows(snapshot);
        if rows == 0 {
            self.selected = 0;
            self.detail = false;
            self.depth = Depth::Panel;
            return;
        }
        let last = rows - 1;
        let moved = self.selected.min(last) as i64 + delta;
        self.selected = moved.clamp(0, last as i64) as usize;
    }

    /// `g` / Home: the first row.
    pub fn home(&mut self) {
        self.selected = 0;
    }

    /// `G` / End: the last row the panel has.
    pub fn end(&mut self, snapshot: Option<&Snapshot>) {
        self.selected = self.panel.rows(snapshot).saturating_sub(1);
    }

    /// Keep focus on a painted card and the selection inside it.
    pub fn clamp(&mut self, snapshot: Option<&Snapshot>) {
        let panels = Panel::visible(snapshot);
        if !panels.contains(&self.panel) {
            self.panel = panels[0];
            self.selected = 0;
            self.detail = false;
            self.depth = Depth::Grid;
            return;
        }
        let rows = self.panel.rows(snapshot);
        if rows == 0 {
            self.selected = 0;
            self.detail = false;
            self.depth = Depth::Panel;
            return;
        }
        self.selected = self.selected.min(rows - 1);
    }
}

/// A bounded, single-paragraph preview for a card. Newlines and repeated
/// whitespace are layout signals in the full record, not in its summary.
/// The full text remains untouched in the detail view (#3468, #3469).
pub fn preview_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The slice of rows to draw for a panel that can show fewer than it holds:
/// `start` and `len` describe a window that keeps the selected row on screen,
/// so `j` never walks past the bottom of the panel.
pub fn visible_window(total: usize, selected: Option<usize>, cap: usize) -> (usize, usize) {
    if total == 0 || cap == 0 {
        return (0, 0);
    }
    let Some(selected) = selected else {
        return (0, total.min(cap));
    };
    let selected = selected.min(total - 1);
    let start = selected.saturating_sub(cap - 1);
    (start, cap.min(total - start))
}

/// The narrowest column a card is drawn in, in rem, before the grid drops a
/// column: enough for a title, a label and its value.
pub const CARD_BASIS_REM: f32 = 20.0;

/// The gap between two cards, in rem. `rems`, so the window's zoom scales the
/// grid with everything else.
pub const CARD_GAP_REM: f32 = 0.75;

/// Four columns keep titles and metrics readable. More would recreate the
/// dense terminal wall this screen is replacing (#3470).
pub const MAX_COLUMNS: usize = 4;

/// A readable dashboard row. It does not stretch into a sparse full-height
/// tile on a large monitor; the grid scrolls when more rows exist.
pub const CARD_ROW_REM: f32 = 17.0;

/// How many cards fit one row at this pane width (#2459).
///
/// The pane width arrives in pixels and the card floor in rem, so the answer
/// follows the window's zoom: a zoomed-in window keeps the same card size and
/// shows fewer of them, which is what a card size in rem means. Never zero, so
/// a collapsed or not-yet-measured window still draws one column instead of a
/// grid with no cells.
pub fn grid_columns(pane_width: f32, rem: f32) -> usize {
    let rem = if rem.is_finite() && rem > 0.0 {
        rem
    } else {
        16.0
    };
    if !pane_width.is_finite() || pane_width <= 0.0 {
        return 1;
    }
    let basis = CARD_BASIS_REM * rem;
    let gap = CARD_GAP_REM * rem;
    let fits = ((pane_width + gap) / (basis + gap)).floor();
    if !fits.is_finite() || fits < 1.0 {
        1
    } else {
        (fits as usize).min(MAX_COLUMNS)
    }
}

/// Place every card in a row-major grid of `cols` columns (#2459).
///
/// Each row lists one slot per column: `Some(index)` for a card and `None` for
/// the empty slots that keep the last row's cards the same width as the rows
/// above. Every card index appears exactly once, which is the property the
/// screen depends on: a card that is dropped here is a panel nobody can see,
/// and that is how the analytics and schedule panels went missing.
pub fn grid_rows(cards: usize, cols: usize) -> Vec<Vec<Option<usize>>> {
    let cols = cols.clamp(1, MAX_COLUMNS);
    let mut rows = Vec::with_capacity(cards.div_ceil(cols));
    let mut next = 0usize;
    while next < cards {
        let mut row = Vec::with_capacity(cols);
        for _ in 0..cols {
            if next < cards {
                row.push(Some(next));
                next += 1;
            } else {
                row.push(None);
            }
        }
        rows.push(row);
    }
    rows
}

/// What a keystroke means for the analytics window (#2426).
///
/// The split matters: a capital that names the window already on screen must
/// still be swallowed, or it falls through to the inbox's bare letters and
/// `Shift+A` would apply a proposal instead of re-filtering. Only a capital
/// naming a different window costs a read.
pub enum WindowKey {
    /// Not one of the filter's capitals: the caller keeps going.
    Pass,
    /// A capital naming the window already shown: consume it, do not read.
    Same,
    /// A capital naming another window: switch and re-read.
    Switch(TimeWindow),
}

/// Decide what one capital does to the analytics window, given the window on
/// screen. `D`/`W`/`M`/`A` are the terminal's keys.
pub fn window_key(current: TimeWindow, key: &str) -> WindowKey {
    let asked = match key {
        "d" => TimeWindow::Day,
        "w" => TimeWindow::Week,
        "m" => TimeWindow::Month,
        "a" => TimeWindow::All,
        _ => return WindowKey::Pass,
    };
    if asked == current {
        WindowKey::Same
    } else {
        WindowKey::Switch(asked)
    }
}

/// Apply one keystroke to the log viewer, in the terminal's own mapping
/// (#1528). The state, its scrolling, its filters and its file paging are the
/// terminal's type, so there is no second parser and nothing to disagree.
///
/// Returns true when the viewer should close. Esc clears a filter first and
/// closes second, so a search that matched nothing costs one key rather than
/// the whole screen. `shift` is passed in because a window hands us `G` as
/// `g` with the modifier set.
pub fn log_key(viewer: &mut LogViewerState, key: &str, shift: bool) -> bool {
    // While the search box is open printable keys are search text rather than
    // commands, or typing "debug" would trip the `d` level filter on the way.
    if viewer.search_active {
        match key {
            "escape" => viewer.clear_search(),
            "enter" => viewer.search_active = false,
            "backspace" => viewer.pop_search(),
            _ => {
                if let Some(c) = single_char(key) {
                    viewer.push_search(c);
                }
            }
        }
        return false;
    }
    match key {
        "escape" => {
            if viewer.search.is_empty() {
                return true;
            }
            viewer.clear_search();
        }
        "/" => viewer.search_active = true,
        "up" | "k" => viewer.scroll_up(1),
        "down" | "j" => viewer.scroll_down(1),
        "pageup" => viewer.page_up(),
        "pagedown" => viewer.page_down(),
        "home" => viewer.scroll = 0,
        "end" => viewer.scroll_to_end(),
        "[" => viewer.step_file(-1),
        "]" => viewer.step_file(1),
        _ => {
            let Some(c) = single_char(key) else {
                return false;
            };
            if c == 'g' {
                if shift {
                    viewer.scroll_to_end();
                } else {
                    viewer.scroll = 0;
                }
            } else if let Some(level) = log_viewer::level_for_key(c) {
                // Digits and initials both, the terminal's own table.
                viewer.set_level(level);
            }
        }
    }
    false
}

/// The printable character a keystroke names, if it names exactly one.
fn single_char(key: &str) -> Option<char> {
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if !c.is_control() => Some(c),
        _ => None,
    }
}

/// What a key on the inbox asks for. The library's (#3401): the host's
/// `mission/decide` takes the same value.
pub use opencrabs::brain::mission_control::decide::Decision;

/// What the screen says after a decision: the tool's own message, and
/// whether it worked, so the strip can be green or red.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub ok: bool,
}

/// Apply or reject one proposal in the inbox of the crab on screen (#3401).
///
/// [`CrabSource::run`] gives the decision its own 4 MB thread, because the
/// writes (tools.toml, commands.toml, SKILL.md, the archive) must not run on
/// the gpui worker. The local arm decides in this machine's files with the
/// running agent's `registry`; the remote arm asks the host, which decides
/// in its own with the same code. A refusal (a pairing without `a2a:manage`,
/// a host on an older build) comes back as the sentence the notice prints.
pub async fn decide(
    crab: CrabSource,
    registry: Option<Arc<ToolRegistry>>,
    id: String,
    kind: McInboxKind,
    decision: Decision,
) -> Result<String, String> {
    crab.run("gui-mission-decide", move |crab| async move {
        crab.decide_proposal(registry, &id, kind, decision).await
    })
    .await
    .map_err(|e| {
        use opencrabs::remote::instance_client::{Failure, failure_of};
        match failure_of(&e) {
            Some(Failure::Unauthorized | Failure::MethodNotFound) => {
                opencrabs::ui_core::crab_source::refusal_line("proposal decisions", &e)
            }
            _ => format!("{e:#}"),
        }
    })
}

/// Read the snapshot for `window` from the crab on screen (#3394).
///
/// [`CrabSource::run`] gives the read its own 4 MB thread and reactor, the
/// rule every database path in the window follows, because the caller waits
/// on it from a gpui task. The local arm opens this machine's ledger; the
/// remote arm asks the host, which runs the same loader on its own. A
/// refusal (a pairing without `a2a:manage`, a host on an older build) comes
/// back as the sentence the screen prints.
pub async fn load(crab: CrabSource, window: TimeWindow) -> Result<Snapshot, String> {
    crab.run("gui-mission-control", move |crab| async move {
        crab.mission_control(window).await
    })
    .await
    .map_err(|e| opencrabs::ui_core::crab_source::refusal_line("mission control", &e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencrabs::brain::mission_control::decide::decide_with;
    use opencrabs::brain::mission_control::snapshot::read_from_pool;
    use opencrabs::brain::mission_control::types::{
        McActivity, McAnalytics, McBrainFile, McInboxItem, McModelToolStat, McPhantomStats,
        McScheduleItem, McToolStat,
    };
    use opencrabs::brain::rsi_proposals::ProposalsStore;
    use opencrabs::config::profile::with_home_override;
    use opencrabs::db::Database;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
    }

    #[test]
    fn mission_snapshot_reads_every_service_from_an_empty_home() {
        // The home override is the whole point of the test: an empty inbox, an
        // empty activity log and an empty schedule are what this instance would
        // show a new user, and a reader that fell back to the live home would
        // paint this machine's real proposals into that picture.
        let dir = tempfile::tempdir().expect("tempdir");
        let snapshot = with_home_override(dir.path().to_path_buf(), || {
            runtime().block_on(async {
                let db = Database::connect_in_memory().await.expect("in-memory db");
                read_from_pool(db.pool().clone(), TimeWindow::All).await
            })
        });
        assert!(snapshot.inbox.is_empty(), "a fresh home has no proposals");
        assert!(snapshot.activity.is_empty(), "a fresh home has no journal");
        assert!(
            snapshot.schedule.is_empty(),
            "a fresh home has no cron jobs"
        );
        assert_eq!(snapshot.analytics.tool_total_calls, 0);
        assert_eq!(snapshot.window, TimeWindow::All);
    }

    #[test]
    fn mission_panels_answer_from_the_structs_they_were_given() {
        // The renderer trusts these three readings, so they are pinned here
        // against real structs rather than against a mock: a paused job counts
        // as paused, an enabled one does not, and the tool line is the pair the
        // analytics panel prints.
        let mut snapshot = Snapshot::default();
        snapshot.analytics.tool_total_calls = 41;
        snapshot.analytics.tool_total_fails = 3;
        snapshot.inbox = vec![McInboxItem {
            id: "prop_tool_1".into(),
            label: "deploy_staging".into(),
            summary: "a tool".into(),
            kind: opencrabs::brain::mission_control::McInboxKind::ProposedTool,
            source: "rsi-autonomous".into(),
            created_at: chrono::Utc::now(),
            detail: None,
        }];
        let job = |enabled: bool, id: &str| McScheduleItem {
            id: id.into(),
            label: id.into(),
            schedule: "0 9 * * *".into(),
            kind: opencrabs::brain::mission_control::McScheduleKind::Cron,
            awaiting_user: false,
            prompt: String::new(),
            deliver_to: None,
            last_run_at: None,
            next_run_at: None,
            created_at: chrono::Utc::now(),
            enabled,
            profile_name: None,
            last_run_status: None,
            last_run_cost: None,
            last_run_duration_secs: None,
        };
        snapshot.schedule = vec![job(true, "morning-recap"), job(false, "cargo-clean")];
        assert_eq!(snapshot.inbox.len(), 1);
        // The schedule panel marks a paused job; the fixture holds exactly one.
        assert_eq!(snapshot.schedule.iter().filter(|j| !j.enabled).count(), 1);
        // The analytics panel prints these two counts, so they are pinned
        // here rather than against a mock.
        assert_eq!(snapshot.analytics.tool_total_calls, 41);
        assert_eq!(snapshot.analytics.tool_total_fails, 3);
    }

    /// An inbox holding `items` proposals, for the keyboard tests.
    fn inbox_snapshot(items: usize) -> Snapshot {
        Snapshot {
            inbox: (0..items)
                .map(|i| McInboxItem {
                    id: format!("prop_tool_{i}"),
                    label: format!("tool_{i}"),
                    summary: "why it was proposed".into(),
                    kind: opencrabs::brain::mission_control::McInboxKind::ProposedTool,
                    source: "rsi-autonomous".into(),
                    created_at: chrono::Utc::now(),
                    detail: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn full_snapshot() -> Snapshot {
        let mut snapshot = inbox_snapshot(3);
        let activity = McActivity {
            timestamp: Some(chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()),
            level: opencrabs::brain::mission_control::McActivityLevel::Success,
            source: "improvement".into(),
            detail: "A real activity entry".into(),
        };
        snapshot.activity = vec![activity.clone(), activity.clone(), activity];
        let job = McScheduleItem {
            id: "job-1".into(),
            label: "Morning recap".into(),
            schedule: "0 9 * * * (UTC)".into(),
            kind: opencrabs::brain::mission_control::McScheduleKind::Cron,
            awaiting_user: false,
            prompt: "Summarise the morning".into(),
            deliver_to: Some("here".into()),
            last_run_at: chrono::DateTime::from_timestamp(1_700_000_100, 0),
            next_run_at: chrono::DateTime::from_timestamp(1_700_000_200, 0),
            created_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            enabled: true,
            profile_name: Some("default".into()),
            last_run_status: Some("success".into()),
            last_run_cost: Some(0.25),
            last_run_duration_secs: Some(42),
        };
        snapshot.schedule = vec![job.clone(), job.clone(), job];
        // Every optional analytics section needs a row: an empty section is
        // not painted, and therefore is not part of the keyboard's grid.
        snapshot.analytics = McAnalytics {
            model_tools: vec![McModelToolStat {
                model: "test-model".into(),
                total: 10,
                failures: 1,
                fail_rate: 10.0,
            }],
            flakiest_tools: vec![McToolStat {
                name: "flaky_tool".into(),
                total: 10,
                failures: 2,
                fail_rate: 20.0,
            }],
            phantom: McPhantomStats {
                total: 1,
                ..Default::default()
            },
            rsi_top_dimensions: vec![("tools".into(), 1)],
            brain_files: vec![McBrainFile {
                name: "MEMORY.md".into(),
                kb: 1.0,
            }],
            top_tools: vec![McToolStat {
                name: "read_file".into(),
                total: 10,
                failures: 0,
                fail_rate: 0.0,
            }],
            ..Default::default()
        };
        snapshot
    }

    #[test]
    fn mission_log_keys_scroll_filter_and_close_like_the_terminal() {
        use opencrabs::logging::reader::{LogEntry, LogLevel};

        let entry = |level: LogLevel, message: &str| LogEntry {
            timestamp: "2026-11-02T10:00:00Z".into(),
            level,
            target: "opencrabs::test".into(),
            message: message.into(),
            continuation: Vec::new(),
        };
        let mut state = LogViewerState {
            entries: vec![entry(LogLevel::Info, "one"), entry(LogLevel::Error, "two")],
            // One row fits, so two entries leave exactly one row of scroll.
            viewport_rows: 1,
            ..Default::default()
        };

        // j walks down and stops at the last row rather than past it.
        assert!(!log_key(&mut state, "j", false));
        assert_eq!(state.scroll, 1);
        log_key(&mut state, "j", false);
        assert_eq!(state.scroll, 1, "two entries in a one-row view stop at one");
        log_key(&mut state, "k", false);
        assert_eq!(state.scroll, 0);
        log_key(&mut state, "g", true);
        assert_eq!(state.scroll, 1, "G lands on the newest line");
        log_key(&mut state, "g", false);
        assert_eq!(state.scroll, 0, "g returns to the oldest");

        // The level table is the terminal's: a digit and an initial both work.
        log_key(&mut state, "3", false);
        assert_eq!(state.min_level, LogLevel::Info);
        log_key(&mut state, "e", false);
        assert_eq!(state.min_level, LogLevel::Error);

        // Esc closes on an empty filter, but a filter costs one key first.
        assert!(log_key(&mut state, "escape", false));
        state.search = "payload".into();
        assert!(!log_key(&mut state, "escape", false));
        assert!(state.search.is_empty());
        assert!(log_key(&mut state, "escape", false));

        // Inside the search box every printable key is text, Esc empties it,
        // and Enter leaves it without losing what was typed.
        log_key(&mut state, "/", false);
        assert!(state.search_active);
        log_key(&mut state, "t", false);
        log_key(&mut state, "e", false);
        log_key(&mut state, "s", false);
        log_key(&mut state, "t", false);
        assert_eq!(state.search, "test");
        assert_eq!(
            state.min_level,
            LogLevel::Error,
            "typing must not trip the level filter"
        );
        log_key(&mut state, "enter", false);
        assert!(!state.search_active);
        assert_eq!(state.search, "test");
        log_key(&mut state, "/", false);
        log_key(&mut state, "escape", false);
        assert!(!state.search_active);
        assert!(state.search.is_empty());
    }

    #[test]
    fn mission_preview_flattens_multiline_content_without_losing_words() {
        assert_eq!(
            preview_text("Add the tool.\n\n  ```sh\n  rg   --files\n  ```"),
            "Add the tool. ```sh rg --files ```"
        );
        assert_eq!(preview_text(" \n\t "), "");
    }

    #[test]
    fn mission_visible_window_keeps_the_selection_on_screen() {
        // A short list is drawn whole, selection or not.
        assert_eq!(visible_window(3, None, 6), (0, 3));
        assert_eq!(visible_window(3, Some(2), 6), (0, 3));
        // A long one slides so the selection is the last row of the window...
        assert_eq!(visible_window(20, Some(0), 6), (0, 6));
        assert_eq!(visible_window(20, Some(6), 6), (1, 6));
        // ...and the end of the list lands flush with the bottom.
        assert_eq!(visible_window(20, Some(19), 6), (14, 6));
        // A selection left past the end by a shorter read still lands inside.
        assert_eq!(visible_window(20, Some(99), 6), (14, 6));
        assert_eq!(visible_window(0, Some(3), 6), (0, 0));
    }

    #[test]
    fn mission_grid_columns_follow_the_pane_width() {
        // Never zero: a collapsed or not-yet-measured window still draws one
        // column instead of a grid with no cells.
        assert_eq!(grid_columns(0.0, 16.0), 1);
        assert_eq!(grid_columns(f32::NAN, 16.0), 1);
        assert_eq!(grid_columns(300.0, 16.0), 1);
        // 20rem cards with a 0.75rem gap: n cards need 332n - 12 pixels
        // at the default rem, so these are the exact column thresholds.
        assert_eq!(grid_columns(652.0, 16.0), 2);
        assert_eq!(grid_columns(984.0, 16.0), 3);
        assert_eq!(grid_columns(1316.0, 16.0), 4);
        // A very wide window stops at the cap rather than drawing slivers.
        assert_eq!(grid_columns(5000.0, 16.0), MAX_COLUMNS);
        // Zoom is part of the answer: at double rem the same width holds half
        // the cards, because a card is measured in rem.
        assert_eq!(grid_columns(1316.0, 32.0), 2);
        // A nonsense rem falls back to the default instead of dividing by zero.
        assert_eq!(grid_columns(652.0, 0.0), 2);
    }

    #[test]
    fn mission_grid_places_every_card_exactly_once() {
        // Ten cards over three columns: four rows, the last one padded so its
        // card keeps the width of the rows above.
        let rows = grid_rows(10, 3);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], vec![Some(0), Some(1), Some(2)]);
        assert_eq!(rows[3], vec![Some(9), None, None]);

        // The property the screen leans on: a card dropped here is a panel
        // nobody can see, which is how the analytics and schedule cards went
        // missing. Every index lands exactly once at every width.
        for cards in 0..=20usize {
            for cols in 1..=MAX_COLUMNS {
                let placed: Vec<usize> = grid_rows(cards, cols)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .collect();
                assert_eq!(
                    placed,
                    (0..cards).collect::<Vec<_>>(),
                    "cards={cards} cols={cols}"
                );
            }
        }

        // No cards, no rows; a zero column count is read as one.
        assert!(grid_rows(0, 3).is_empty());
        assert_eq!(grid_rows(2, 0), vec![vec![Some(0)], vec![Some(1)]]);
    }

    #[test]
    fn mission_window_keys_reload_only_when_the_window_changes() {
        // The terminal's capitals, and nothing else, name an analytics window.
        assert!(matches!(
            window_key(TimeWindow::All, "d"),
            WindowKey::Switch(TimeWindow::Day)
        ));
        assert!(matches!(
            window_key(TimeWindow::All, "w"),
            WindowKey::Switch(TimeWindow::Week)
        ));
        assert!(matches!(
            window_key(TimeWindow::All, "m"),
            WindowKey::Switch(TimeWindow::Month)
        ));
        assert!(matches!(
            window_key(TimeWindow::Day, "a"),
            WindowKey::Switch(TimeWindow::All)
        ));
        // Asking again for the window already shown costs no read, but the key
        // is still the filter's: `Same` is swallowed, never passed on to the
        // inbox, where `a` and `Shift+A` are both in play (#2426).
        assert!(matches!(window_key(TimeWindow::Day, "d"), WindowKey::Same));
        assert!(matches!(window_key(TimeWindow::All, "a"), WindowKey::Same));
        // Anything else leaves the window and the key alone.
        assert!(matches!(window_key(TimeWindow::All, "x"), WindowKey::Pass));
        assert!(matches!(window_key(TimeWindow::All, ""), WindowKey::Pass));
        assert!(matches!(window_key(TimeWindow::All, "r"), WindowKey::Pass));
    }

    #[test]
    fn mission_nav_walks_every_painted_card_in_visual_order() {
        let snapshot = full_snapshot();
        let order = Panel::visible(Some(&snapshot));
        assert_eq!(order.len(), 10, "the fixture paints every card");
        let mut nav = Nav::default();
        for expected in order.iter().cycle().skip(1).take(order.len()) {
            nav.focus_next(Some(&snapshot));
            assert_eq!(nav.panel, *expected);
            assert_eq!(nav.selected, 0);
        }
        for expected in order.iter().rev() {
            nav.focus_prev(Some(&snapshot));
            assert_eq!(nav.panel, *expected);
            assert_eq!(nav.selected, 0);
        }
        assert_eq!(nav.panel, Panel::Inbox);

        let empty = Snapshot::default();
        assert_eq!(
            Panel::visible(Some(&empty)),
            vec![
                Panel::Inbox,
                Panel::Activity,
                Panel::Schedule,
                Panel::Totals
            ]
        );
        nav.panel = Panel::Models;
        nav.clamp(Some(&empty));
        assert_eq!(nav.panel, Panel::Inbox, "a vanished card cannot hold focus");
    }

    #[test]
    fn mission_nav_keeps_the_selection_inside_the_snapshot() {
        let snapshot = inbox_snapshot(3);
        let mut nav = Nav::default();
        nav.end(Some(&snapshot));
        assert_eq!(nav.selected, 2);
        // One more row down is still the last row, and one up leaves it.
        nav.move_selection(Some(&snapshot), 1);
        assert_eq!(nav.selected, 2);
        nav.move_selection(Some(&snapshot), -1);
        assert_eq!(nav.selected, 1);
        nav.home();
        assert_eq!(nav.selected, 0);
        nav.move_selection(Some(&snapshot), -1);
        assert_eq!(nav.selected, 0);

        // A shorter read (a proposal got applied elsewhere) clamps the row.
        let shorter = inbox_snapshot(1);
        nav.end(Some(&shorter));
        assert_eq!(nav.selected, 0);

        // An empty read takes the row with it and closes the detail.
        nav.selected = 4;
        nav.detail = true;
        nav.clamp(Some(&Snapshot::default()));
        assert_eq!(nav.selected, 0);
        assert!(!nav.detail);
    }

    #[test]
    fn mission_nav_focus_change_resets_the_selection() {
        let snapshot = full_snapshot();
        let mut nav = Nav {
            panel: Panel::Activity,
            ..Nav::default()
        };
        nav.end(Some(&snapshot));
        assert_eq!(nav.selected, 2);
        nav.detail = true;
        nav.focus_next(Some(&snapshot));
        assert_eq!(nav.panel, Panel::Schedule);
        assert_eq!(nav.selected, 0);
        assert!(!nav.detail);

        nav.panel = Panel::Inbox;
        nav.end(Some(&snapshot));
        assert_eq!(nav.selected, 2);
        nav.detail = true;
        nav.focus_prev(Some(&snapshot));
        assert_eq!(nav.panel, Panel::TopTools);
        assert_eq!(nav.selected, 0);
        assert!(!nav.detail);
    }

    #[test]
    fn mission_nav_escape_unwinds_record_then_panel_then_grid() {
        let snapshot = full_snapshot();
        let mut nav = Nav::default();
        nav.open_detail(Some(&snapshot));
        assert_eq!(nav.depth, Depth::Panel);
        assert!(!nav.detail);

        nav.end(Some(&snapshot));
        nav.open_detail(Some(&snapshot));
        assert_eq!(nav.depth, Depth::Record);
        assert!(nav.detail);
        assert_eq!(nav.selected, 2);

        assert!(nav.back());
        assert_eq!(nav.depth, Depth::Panel);
        assert!(!nav.detail);
        assert_eq!(nav.selected, 2, "closing a record keeps the selected row");

        assert!(nav.back());
        assert_eq!(nav.depth, Depth::Grid);
        assert_eq!(nav.panel, Panel::Inbox);
        assert!(!nav.back(), "only the grid lets the screen return to Chat");
    }

    #[test]
    fn mission_nav_opens_a_detail_only_where_there_is_a_record() {
        let empty = Snapshot::default();
        let mut nav = Nav::default();
        nav.open_detail(Some(&empty));
        assert!(!nav.detail, "an empty inbox has nothing to open");
        nav.open_detail(None);
        assert!(!nav.detail, "no read yet means nothing to open");

        let snapshot = full_snapshot();
        for panel in Panel::visible(Some(&snapshot)) {
            let mut nav = Nav {
                panel,
                ..Nav::default()
            };
            nav.open_detail(Some(&snapshot));
            assert_eq!(nav.depth, Depth::Panel);
            nav.open_detail(Some(&snapshot));
            assert!(nav.detail, "{panel:?} should open its detail");
            assert_eq!(nav.depth, Depth::Record);
        }
    }
    /// A proposal the window's inbox can decide on: a trivial shell tool, so
    /// the install path writes real bytes into `tools.toml` and registers a
    /// real entry in the registry the bridge hands to the agent.
    fn shell_tool_def(name: &str) -> opencrabs::brain::tools::dynamic::DynamicToolDef {
        opencrabs::brain::tools::dynamic::DynamicToolDef {
            name: name.to_string(),
            description: "say hello".to_string(),
            executor: opencrabs::brain::tools::dynamic::ExecutorType::Shell,
            enabled: true,
            requires_approval: false,
            method: None,
            url: None,
            headers: std::collections::HashMap::new(),
            timeout_secs: 5,
            command: Some("echo hello".to_string()),
            params: Vec::new(),
        }
    }

    #[test]
    fn mission_decision_applies_and_rejects_through_the_terminals_tool() {
        // The window must decide through `RsiProposalsTool`, not its own
        // writes: this test proves an applied proposal really lands in
        // tools.toml and leaves the inbox, and that a rejected one is
        // archived without touching the file. Every path is the scratch home,
        // so the live instance is never written.
        let dir = tempfile::tempdir().expect("tempdir");
        let home = dir.path().to_path_buf();
        with_home_override(home.clone(), || {
            let store = ProposalsStore::with_dir(home.join("rsi"));
            let tools_path = home.join("tools.toml");
            let registry = Arc::new(ToolRegistry::new());

            let keep = store
                .add_tool_proposal("rsi-cycle", "repetitive work", shell_tool_def("hello_tool"))
                .expect("file a tool proposal");
            let drop_it = store
                .add_tool_proposal("rsi-cycle", "same work again", shell_tool_def("bye_tool"))
                .expect("file a second tool proposal");
            assert_eq!(store.list_tool_proposals().len(), 2);

            let applied = decide_with(
                registry.clone(),
                &keep,
                &McInboxKind::ProposedTool,
                Decision::Apply,
                tools_path.clone(),
                home.clone(),
            );
            assert!(applied.is_ok(), "apply failed: {applied:?}");
            assert!(
                store.list_tool_proposals().iter().all(|p| p.id != keep),
                "an applied proposal leaves the inbox"
            );
            let written = std::fs::read_to_string(&tools_path).expect("tools.toml");
            assert!(
                written.contains("hello_tool"),
                "apply writes the tool where the loader reads it"
            );

            let rejected = decide_with(
                registry,
                &drop_it,
                &McInboxKind::ProposedTool,
                Decision::Reject,
                tools_path.clone(),
                home.clone(),
            );
            assert!(rejected.is_ok(), "reject failed: {rejected:?}");
            assert!(
                store.list_tool_proposals().is_empty(),
                "a rejected proposal leaves the inbox too"
            );
            let after = std::fs::read_to_string(&tools_path).expect("tools.toml");
            assert!(
                !after.contains("bye_tool"),
                "reject archives without installing anything"
            );
        });
    }
}
