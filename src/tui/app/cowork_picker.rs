//! The `/cowork` picker: mark the sessions a co-work code may read, then
//! mint it into the chat (#3450).
//!
//! A session with topics nests them (#3452): the row is collapsible, space
//! on the session marks the whole group (session plus every live topic),
//! space on a topic marks that topic alone. The model here is shared: the
//! desktop's co-work modal imports the same `CoworkPick`, so both surfaces
//! mark, fold and mint identically. Only the key and pointer mapping is
//! each surface's own. The invite text is built from the library's share
//! facts, so both surfaces hand out the same link the desktop pair dialog
//! pastes.

use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::db::models::Session;

/// One top-level session row with its live topics, in rail order. A topic
/// is a session row of its own (parent_id set), so it carries an id the
/// minted selection can name exactly like a session id (#3452).
#[derive(Clone, Debug)]
pub struct CoworkRow {
    pub id: uuid::Uuid,
    pub title: String,
    /// The session's live topics in list order, id and title.
    pub topics: Vec<(uuid::Uuid, String)>,
}

impl CoworkRow {
    /// Every id this row can mark, the session first, then its topics.
    fn group_ids(&self) -> Vec<uuid::Uuid> {
        let mut ids = vec![self.id];
        ids.extend(self.topics.iter().map(|(id, _)| *id));
        ids
    }
}

/// How much of a session's group is marked, for the tri-state tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupMark {
    /// The session and every topic are marked.
    Whole,
    /// Some but not all of the group is marked.
    Mixed,
    /// Nothing in the group is marked.
    Zero,
}

/// The open picker's state. The rows snapshot is taken at open and kept,
/// so the list cannot reshuffle under the keyboard; topics ride along and
/// new topics created after the open are not in the snapshot, which is the
/// same contract the desktop modal documents: a minted code sees exactly
/// the ids it was minted with.
///
/// Shared by the terminal picker and the desktop's co-work modal: one
/// model, one semantics, only the key and pointer mapping is each
/// surface's own.
#[derive(Clone, Debug)]
pub struct CoworkPick {
    pub rows: Vec<CoworkRow>,
    /// Sessions whose topics are shown.
    pub expanded: HashSet<uuid::Uuid>,
    /// Marked ids: sessions and topics share one set.
    pub picked: HashSet<uuid::Uuid>,
    /// The cursor as an index into [`CoworkPick::visible`].
    pub cursor: usize,
}

impl CoworkPick {
    /// Build the tree from the app's session list, its topic-parent map and
    /// the live topic names. A topic whose parent is not among the listed
    /// sessions stays a top-level row, the same rule the sessions dialog
    /// renders by.
    pub fn from_sessions(
        sessions: &[Session],
        parents: &std::collections::HashMap<uuid::Uuid, uuid::Uuid>,
        topic_names: &std::collections::HashMap<uuid::Uuid, String>,
    ) -> Self {
        let listed: HashSet<uuid::Uuid> = sessions.iter().map(|s| s.id).collect();
        let title = |s: &Session| {
            // A Telegram topic's live name outranks the stored row name,
            // what the rail prints; `rail_title` itself is not reused only
            // because its blank fallback is "Untitled" and both pickers
            // have always said "untitled session".
            let live = topic_names
                .get(&s.id)
                .map(String::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty());
            live.map(str::to_string).unwrap_or_else(|| {
                s.title
                    .clone()
                    .unwrap_or_else(|| "untitled session".to_string())
            })
        };
        // Topics first, so a parent row exists before its topics hang off it.
        let mut under_parent: std::collections::HashMap<uuid::Uuid, Vec<(uuid::Uuid, String)>> =
            std::collections::HashMap::new();
        for s in sessions {
            if let Some(parent) = parents.get(&s.id) {
                if listed.contains(parent) {
                    under_parent
                        .entry(*parent)
                        .or_default()
                        .push((s.id, title(s)));
                }
            }
        }
        let mut rows: Vec<CoworkRow> = Vec::new();
        for s in sessions {
            let nested = parents
                .get(&s.id)
                .is_some_and(|parent| listed.contains(parent));
            if nested {
                continue;
            }
            let id = s.id;
            rows.push(CoworkRow {
                id,
                title: title(s),
                topics: under_parent.remove(&id).unwrap_or_default(),
            });
        }
        Self {
            rows,
            expanded: HashSet::new(),
            picked: HashSet::new(),
            cursor: 0,
        }
    }

    /// One paintable row: the session index and, for a topic line, the
    /// index inside that session's topics. Topics of a collapsed session
    /// are not painted.
    pub fn visible(&self) -> Vec<(usize, Option<usize>)> {
        let mut out = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            out.push((i, None));
            if self.expanded.contains(&row.id) {
                for t in 0..row.topics.len() {
                    out.push((i, Some(t)));
                }
            }
        }
        out
    }

    /// How many rows the fold currently paints.
    pub fn visible_len(&self) -> usize {
        self.visible().len()
    }

    /// Every markable id on the board, sessions and topics together.
    pub fn total_ids(&self) -> usize {
        self.rows.len() + self.rows.iter().map(|r| r.topics.len()).sum::<usize>()
    }

    /// How much of the row's group is marked.
    pub fn group_mark(&self, row_index: usize) -> GroupMark {
        let Some(row) = self.rows.get(row_index) else {
            return GroupMark::Zero;
        };
        let ids = row.group_ids();
        let marked = ids.iter().filter(|id| self.picked.contains(id)).count();
        match (marked == 0, marked == ids.len()) {
            (true, _) => GroupMark::Zero,
            (_, true) => GroupMark::Whole,
            _ => GroupMark::Mixed,
        }
    }

    /// Move the cursor by `delta`, clamped to the visible rows.
    pub fn move_cursor(&mut self, delta: isize) {
        let len = self.visible_len();
        if len == 0 {
            return;
        }
        let next = self.cursor as isize + delta;
        self.cursor = next.clamp(0, len as isize - 1) as usize;
    }

    /// Mark or unmark the visible row at `index`: a session row flips its
    /// whole group (session plus every topic), a topic row flips itself.
    pub fn toggle_at(&mut self, index: usize) {
        let Some(&(row_index, topic_index)) = self.visible().get(index) else {
            return;
        };
        match topic_index {
            None => {
                let ids = self.rows[row_index].group_ids();
                let whole = ids.iter().all(|id| self.picked.contains(id));
                if whole {
                    for id in ids {
                        self.picked.remove(&id);
                    }
                } else {
                    for id in ids {
                        self.picked.insert(id);
                    }
                }
            }
            Some(t) => {
                let id = self.rows[row_index].topics[t].0;
                if self.picked.contains(&id) {
                    self.picked.remove(&id);
                } else {
                    self.picked.insert(id);
                }
            }
        }
    }

    /// Open or close the fold of the session under the visible row at
    /// `index`; a topic row folds its parent session. `true` when the
    /// fold changed; a topicless session, or an open on an already open
    /// group, changes nothing. After a collapse the cursor lands back on
    /// the session row it folded, so a cursor that sat on a hidden topic
    /// is not left pointing at whatever slid into its place.
    pub fn fold_at(&mut self, index: usize, open: bool) -> bool {
        let Some(&(row_index, _)) = self.visible().get(index) else {
            return false;
        };
        if self.rows[row_index].topics.is_empty() {
            return false;
        }
        let changed = if open {
            self.expanded.insert(self.rows[row_index].id)
        } else {
            self.expanded.remove(&self.rows[row_index].id)
        };
        if changed && !open {
            let landed = self
                .visible()
                .iter()
                .position(|&(r, t)| r == row_index && t.is_none());
            if let Some(pos) = landed {
                self.cursor = pos;
            }
        }
        changed
    }

    /// The picked ids in tree order: the session, then its topics, then the
    /// next session. A collapsed but picked topic still mints.
    pub fn mint_ids(&self) -> Vec<uuid::Uuid> {
        let mut ids = Vec::new();
        for row in &self.rows {
            if self.picked.contains(&row.id) {
                ids.push(row.id);
            }
            for (id, _) in &row.topics {
                if self.picked.contains(id) {
                    ids.push(*id);
                }
            }
        }
        ids
    }

    /// Does the pick cover every markable id? Both surfaces mint
    /// `Selection::All` only then.
    pub fn covers_everything(&self) -> bool {
        self.picked.len() == self.total_ids()
    }

    /// Mark every markable id, or clear the board when everything is
    /// already marked. The ctrl+A chord on both surfaces; the returned
    /// bool is whether the pick now covers everything.
    pub fn select_all(&mut self) -> bool {
        if self.covers_everything() {
            self.picked.clear();
            false
        } else {
            for row in &self.rows {
                self.picked.insert(row.id);
                for (id, _) in &row.topics {
                    self.picked.insert(*id);
                }
            }
            true
        }
    }
}

/// What one key did to the picker.
#[derive(Debug, PartialEq)]
pub(crate) enum CoworkOutcome {
    /// The cursor moved, clamped to the visible rows.
    Move,
    /// A fold opened or closed; the visible rows changed under the cursor.
    Fold,
    /// The toggle key was pressed; the row under the cursor flipped when
    /// the pick has rows.
    Toggle,
    /// The select-all chord (ctrl+A): every markable id is now marked,
    /// or the board was full and is now cleared.
    SelectAll,
    /// Enter on a non-empty pick: the picked ids, in tree order (a picked
    /// topic of a collapsed session still mints).
    Mint(Vec<uuid::Uuid>),
    /// Esc, or Enter with nothing picked. The desktop modal closes on an
    /// empty mint too, so both surfaces agree on what Enter means there.
    Close,
    /// A key the picker does not advertise; the dispatcher ignores it.
    Ignored,
}

/// The picker's whole key decision, pure so the footer's drift test can
/// replay the advertised keys into it and catch a footer that lies
/// (#1775's contract). The semantics live on the model's methods, which
/// the desktop's modal calls too; this maps the terminal's keys onto them.
pub(crate) fn decide(pick: &mut CoworkPick, event: &KeyEvent) -> CoworkOutcome {
    let plain = event.modifiers.is_empty();
    match event.code {
        KeyCode::Up if plain => {
            pick.move_cursor(-1);
            CoworkOutcome::Move
        }
        KeyCode::Down if plain => {
            pick.move_cursor(1);
            CoworkOutcome::Move
        }
        KeyCode::Left if plain => {
            if pick.fold_at(pick.cursor, false) {
                CoworkOutcome::Fold
            } else {
                CoworkOutcome::Ignored
            }
        }
        KeyCode::Right if plain => {
            if pick.fold_at(pick.cursor, true) {
                CoworkOutcome::Fold
            } else {
                CoworkOutcome::Ignored
            }
        }
        KeyCode::Char(' ') if plain => {
            if pick.cursor < pick.visible_len() {
                pick.toggle_at(pick.cursor);
                CoworkOutcome::Toggle
            } else {
                CoworkOutcome::Ignored
            }
        }
        KeyCode::Char('a') if event.modifiers.contains(KeyModifiers::CONTROL) => {
            pick.select_all();
            CoworkOutcome::SelectAll
        }
        KeyCode::Enter if plain => {
            if pick.picked.is_empty() {
                CoworkOutcome::Close
            } else {
                CoworkOutcome::Mint(pick.mint_ids())
            }
        }
        KeyCode::Esc => CoworkOutcome::Close,
        _ => CoworkOutcome::Ignored,
    }
}

/// Where this machine says it lives, and why that may not work: a running
/// quick tunnel's URL wins, otherwise the shared share-target rule decides.
/// The same precedence the desktop card renders, so a link from here and a
/// link from there point at the same door.
fn invite_address() -> (String, Option<String>) {
    match crate::config::Config::load() {
        Ok(config) => {
            let running =
                crate::remote::tunnel::status(&crate::remote::tunnel::default_state_dir())
                    .ok()
                    .flatten();
            if let Some(state) = running {
                return (state.url, None);
            }
            crate::remote::share::share_target(&config.a2a)
        }
        Err(e) => (
            "http://127.0.0.1:18790".to_string(),
            Some(format!("could not read the config: {e}")),
        ),
    }
}

/// The invite text, pure so the tests can pin its shape. `topics` rides
/// next to `sessions` because a pick that names topics mints their ids
/// too, and the invite must say what the code really covers (#3452).
fn invite_body(
    url: &str,
    warning: Option<&str>,
    code: &str,
    sessions: usize,
    topics: usize,
) -> String {
    let link = crate::remote::share::pair_link(url, code, &crate::remote::share::this_host_label());
    let scope_line = if topics == 0 {
        format!(
            "co-work code minted for {sessions} session(s), read-only (the code expires in 5 minutes):"
        )
    } else {
        format!(
            "co-work code minted for {sessions} session(s) and {topics} topic(s), \
             read-only (the code expires in 5 minutes):"
        )
    };
    let mut out = scope_line;
    out.push_str("\n\n");
    out.push_str(code);
    if let Some(w) = warning {
        out.push_str("\n\n");
        out.push_str(w);
    }
    out.push_str("\n\n");
    out.push_str(&link);
    out.push_str(
        "\n\non the other crab: open its pair dialog (sidebar logo → \"pair\", \
         or right-click \"this crab\" → \"pair a crab\") and paste the link.",
    );
    out
}

/// The full chat message an Enter mint lands in the session. `topics` is
/// how many of the minted ids are topic rows, not sessions.
pub(crate) fn mint_message(code: &str, sessions: usize, topics: usize) -> String {
    let (url, warning) = invite_address();
    invite_body(&url, warning.as_deref(), code, sessions, topics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::empty())
    }

    fn row(id: u128, title: &str, topics: &[(u128, &str)]) -> CoworkRow {
        CoworkRow {
            id: uuid::Uuid::from_u128(id),
            title: title.to_string(),
            topics: topics
                .iter()
                .map(|(id, t)| (uuid::Uuid::from_u128(*id), t.to_string()))
                .collect(),
        }
    }

    /// Session 1 with two topics, sessions 2 and 3 without. Nothing
    /// expanded, nothing picked.
    fn pick_with(picked_row: Option<usize>) -> CoworkPick {
        let rows = vec![
            row(1, "row 1", &[(11, "topic 11"), (12, "topic 12")]),
            row(2, "row 2", &[]),
            row(3, "row 3", &[]),
        ];
        let picked = picked_row
            .map(|i| HashSet::from([rows[i].id]))
            .unwrap_or_default();
        CoworkPick {
            rows,
            expanded: HashSet::new(),
            picked,
            cursor: 0,
        }
    }

    #[test]
    fn the_cursor_clamps_at_both_ends() {
        let mut pick = pick_with(None);
        assert_eq!(decide(&mut pick, &key(KeyCode::Up)), CoworkOutcome::Move);
        assert_eq!(pick.cursor, 0);
        pick.cursor = pick.visible().len() - 1;
        assert_eq!(decide(&mut pick, &key(KeyCode::Down)), CoworkOutcome::Move);
        assert_eq!(pick.cursor, pick.visible().len() - 1);
    }

    #[test]
    fn space_flips_the_row_under_the_cursor() {
        let mut pick = pick_with(None);
        // Session 2 has no topics: space marks it and only it.
        pick.cursor = 1;
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert!(pick.picked.contains(&pick.rows[1].id));
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert!(!pick.picked.contains(&pick.rows[1].id));
    }

    #[test]
    fn ctrl_a_selects_everything_then_clears_the_board() {
        let mut pick = pick_with(None);
        // Leave one session collapsed so select-all must reach its
        // hidden topics through the model, not through visible rows.
        pick.expanded.remove(&pick.rows[0].id);
        assert_eq!(
            decide(
                &mut pick,
                &KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)
            ),
            CoworkOutcome::SelectAll
        );
        assert!(pick.covers_everything());
        assert_eq!(pick.mint_ids().len(), pick.total_ids());
        // Again: the full board clears.
        assert_eq!(
            decide(
                &mut pick,
                &KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)
            ),
            CoworkOutcome::SelectAll
        );
        assert!(pick.picked.is_empty());
    }

    #[test]
    fn space_on_a_session_marks_the_whole_group_then_clears_it() {
        let mut pick = pick_with(None);
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert!(pick.picked.contains(&pick.rows[0].id));
        assert!(pick.picked.contains(&pick.rows[0].topics[0].0));
        assert!(pick.picked.contains(&pick.rows[0].topics[1].0));
        assert_eq!(pick.group_mark(0), GroupMark::Whole);
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert!(pick.picked.is_empty());
        assert_eq!(pick.group_mark(0), GroupMark::Zero);
    }

    #[test]
    fn space_on_a_topic_marks_it_alone_and_the_parent_turns_mixed() {
        let mut pick = pick_with(None);
        pick.expanded.insert(pick.rows[0].id);
        pick.cursor = 1; // the first topic under session 1
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert!(pick.picked.contains(&pick.rows[0].topics[0].0));
        assert!(!pick.picked.contains(&pick.rows[0].id));
        assert_eq!(pick.group_mark(0), GroupMark::Mixed);
    }

    #[test]
    fn right_opens_the_fold_and_left_closes_it() {
        let mut pick = pick_with(None);
        // Session 1 has topics: right opens, left closes.
        assert_eq!(pick.visible().len(), 3);
        assert_eq!(decide(&mut pick, &key(KeyCode::Right)), CoworkOutcome::Fold);
        assert_eq!(pick.visible().len(), 5);
        assert_eq!(decide(&mut pick, &key(KeyCode::Left)), CoworkOutcome::Fold);
        assert_eq!(pick.visible().len(), 3);
    }

    #[test]
    fn the_fold_keys_are_ignored_on_topicless_rows_and_topics() {
        let mut pick = pick_with(None);
        pick.cursor = 1; // session 2, no topics
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Right)),
            CoworkOutcome::Ignored
        );
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Left)),
            CoworkOutcome::Ignored
        );
        pick.expanded.insert(pick.rows[0].id);
        pick.cursor = 2; // a topic row
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Right)),
            CoworkOutcome::Ignored
        );
    }

    #[test]
    fn collapsing_under_the_cursor_lands_it_back_on_the_session() {
        let mut pick = pick_with(None);
        pick.expanded.insert(pick.rows[0].id);
        pick.cursor = 2; // the last topic of session 1
        assert_eq!(decide(&mut pick, &key(KeyCode::Left)), CoworkOutcome::Fold);
        assert_eq!(pick.cursor, 0);
    }

    #[test]
    fn enter_with_nothing_picked_closes_like_the_desktop_modal() {
        let mut pick = pick_with(None);
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Enter)),
            CoworkOutcome::Close
        );
    }

    #[test]
    fn enter_mints_the_picked_ids_in_tree_order() {
        let mut pick = pick_with(None);
        pick.picked.insert(pick.rows[0].id);
        pick.picked.insert(pick.rows[2].id);
        match decide(&mut pick, &key(KeyCode::Enter)) {
            CoworkOutcome::Mint(ids) => assert_eq!(
                ids,
                vec![uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(3),]
            ),
            other => panic!("expected Mint, got {other:?}"),
        }
    }

    #[test]
    fn a_marked_session_with_a_trimmed_topic_mints_the_trim() {
        let mut pick = pick_with(None);
        // Whole group marked, then one topic unticked from under it.
        pick.picked.insert(pick.rows[0].id);
        pick.picked.insert(pick.rows[0].topics[0].0);
        pick.picked.insert(pick.rows[0].topics[1].0);
        pick.expanded.insert(pick.rows[0].id);
        pick.cursor = 2; // topic 12
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert_eq!(pick.group_mark(0), GroupMark::Mixed);
        match decide(&mut pick, &key(KeyCode::Enter)) {
            CoworkOutcome::Mint(ids) => assert_eq!(
                ids,
                vec![uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(11)]
            ),
            other => panic!("expected Mint, got {other:?}"),
        }
    }

    #[test]
    fn a_collapsed_but_picked_topic_still_mints() {
        let mut pick = pick_with(None);
        pick.picked.insert(pick.rows[0].topics[1].0);
        // Session 1 stays collapsed: the pick is out of sight, not out of
        // the grant.
        match decide(&mut pick, &key(KeyCode::Enter)) {
            CoworkOutcome::Mint(ids) => assert_eq!(ids, vec![uuid::Uuid::from_u128(12)]),
            other => panic!("expected Mint, got {other:?}"),
        }
    }

    #[test]
    fn esc_closes_even_with_a_pick() {
        let mut pick = pick_with(Some(0));
        assert_eq!(decide(&mut pick, &key(KeyCode::Esc)), CoworkOutcome::Close);
    }

    #[test]
    fn unadvertised_keys_are_ignored_not_actioned() {
        let mut pick = pick_with(None);
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char('x'))),
            CoworkOutcome::Ignored
        );
    }

    #[test]
    fn from_sessions_nests_topics_and_keeps_orphans_top_level() {
        let parent = uuid::Uuid::from_u128(1);
        let topic = uuid::Uuid::from_u128(11);
        let orphan = uuid::Uuid::from_u128(99);
        let mk = |id: uuid::Uuid, title: &str| Session {
            id,
            title: Some(title.to_string()),
            model: None,
            provider_name: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            archived_at: None,
            token_count: 0,
            total_cost: 0.0,
            working_directory: None,
            auto_title_attempted: false,
            project_id: None,
            channel_chat_key: None,
            title_source: crate::db::models::TitleSource::Auto,
        };
        let sessions = vec![
            mk(parent, "parent"),
            mk(topic, "topic"),
            mk(orphan, "orphan"),
        ];
        let parents = std::collections::HashMap::from([(topic, parent)]);
        let pick =
            CoworkPick::from_sessions(&sessions, &parents, &std::collections::HashMap::new());
        assert_eq!(pick.rows.len(), 2);
        assert_eq!(pick.rows[0].id, parent);
        assert_eq!(pick.rows[0].topics.len(), 1);
        assert_eq!(pick.rows[0].topics[0].0, topic);
        assert_eq!(pick.rows[1].id, orphan);
    }

    #[test]
    fn a_live_topic_name_outranks_the_stored_title() {
        let parent = uuid::Uuid::from_u128(1);
        let topic = uuid::Uuid::from_u128(11);
        let mk = |id: uuid::Uuid, title: &str| Session {
            id,
            title: Some(title.to_string()),
            model: None,
            provider_name: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            archived_at: None,
            token_count: 0,
            total_cost: 0.0,
            working_directory: None,
            auto_title_attempted: false,
            project_id: None,
            channel_chat_key: None,
            title_source: crate::db::models::TitleSource::Auto,
        };
        let sessions = vec![mk(parent, "parent"), mk(topic, "topic")];
        let parents = std::collections::HashMap::from([(topic, parent)]);
        let names = std::collections::HashMap::from([(topic, "renamed".to_string())]);
        let pick = CoworkPick::from_sessions(&sessions, &parents, &names);
        assert_eq!(pick.rows[0].topics[0].1, "renamed");
    }

    #[test]
    fn the_invite_carries_the_link_the_warning_and_the_read_only_line() {
        let body = invite_body(
            "http://100.64.0.9:18790",
            Some("loopback bind: another crab cannot reach it"),
            "K7F2MQ9P",
            2,
            0,
        );
        assert!(
            body.contains("co-work code minted for 2 session(s)"),
            "{body}"
        );
        assert!(body.contains("read-only"), "{body}");
        assert!(body.contains("loopback bind"), "{body}");
        assert!(
            body.contains("opencrabs://pair?url=http%3A%2F%2F100.64.0.9%3A18790"),
            "{body}"
        );
        assert!(body.contains("code=K7F2MQ9P"), "{body}");
        assert!(body.contains("pair dialog"), "{body}");
    }

    #[test]
    fn an_invite_with_topics_names_the_topic_count() {
        let body = invite_body("http://a.b:1", None, "CODE", 1, 3);
        assert!(
            body.contains("co-work code minted for 1 session(s) and 3 topic(s)"),
            "{body}"
        );
        assert!(body.contains("read-only"), "{body}");
    }

    #[test]
    fn a_warning_free_invite_has_no_double_gap_before_the_link() {
        let body = invite_body("http://a.b:1", None, "CODE", 1, 0);
        let after_header = body.split("\n\n").count();
        assert_eq!(after_header, 4, "{body}");
    }
}
