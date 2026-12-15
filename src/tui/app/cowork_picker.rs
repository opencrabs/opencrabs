//! The `/cowork` picker: mark the sessions a co-work code may read, then
//! mint it into the chat (#3450).
//!
//! Mirrors the desktop's co-work modal (the mark menu on an instance):
//! same pick semantics, same `a2a:cowork` scope, the same mint call. The
//! invite text is built from the library's share facts, so both surfaces
//! hand out the same link the desktop pair dialog pastes.

use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent};

use crate::db::models::Session;

/// The open picker's state. The rows snapshot is taken at open and kept,
/// so the list cannot reshuffle under the keyboard.
#[derive(Clone, Debug)]
pub(crate) struct CoworkPick {
    pub(crate) rows: Vec<(uuid::Uuid, String)>,
    pub(crate) picked: HashSet<uuid::Uuid>,
    pub(crate) cursor: usize,
}

impl CoworkPick {
    pub(crate) fn from_sessions(sessions: &[Session]) -> Self {
        Self {
            rows: sessions
                .iter()
                .map(|s| {
                    (
                        s.id,
                        s.title
                            .clone()
                            .unwrap_or_else(|| "untitled session".to_string()),
                    )
                })
                .collect(),
            picked: HashSet::new(),
            cursor: 0,
        }
    }
}

/// What one key did to the picker.
#[derive(Debug, PartialEq)]
pub(crate) enum CoworkOutcome {
    /// The cursor moved, clamped to the rows.
    Move,
    /// The toggle key was pressed; the row under the cursor flipped when
    /// the pick has rows.
    Toggle,
    /// Enter on a non-empty pick: the picked ids, in row order.
    Mint(Vec<uuid::Uuid>),
    /// Esc, or Enter with nothing picked. The desktop modal closes on an
    /// empty mint too, so both surfaces agree on what Enter means there.
    Close,
    /// A key the picker does not advertise; the dispatcher ignores it.
    Ignored,
}

/// The picker's whole key decision, pure so the footer's drift test can
/// replay the advertised keys into it and catch a footer that lies
/// (#1775's contract).
pub(crate) fn decide(pick: &mut CoworkPick, event: &KeyEvent) -> CoworkOutcome {
    let plain = event.modifiers.is_empty();
    match event.code {
        KeyCode::Up if plain => {
            pick.cursor = pick.cursor.saturating_sub(1);
            CoworkOutcome::Move
        }
        KeyCode::Down if plain => {
            pick.cursor = (pick.cursor + 1).min(pick.rows.len().saturating_sub(1));
            CoworkOutcome::Move
        }
        KeyCode::Char(' ') if plain => {
            if let Some((id, _)) = pick.rows.get(pick.cursor) {
                let id = *id;
                if pick.picked.contains(&id) {
                    pick.picked.remove(&id);
                } else {
                    pick.picked.insert(id);
                }
            }
            CoworkOutcome::Toggle
        }
        KeyCode::Enter if plain => {
            if pick.picked.is_empty() {
                CoworkOutcome::Close
            } else {
                let ids = pick
                    .rows
                    .iter()
                    .filter(|(id, _)| pick.picked.contains(id))
                    .map(|(id, _)| *id)
                    .collect();
                CoworkOutcome::Mint(ids)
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

/// The invite text, pure so the tests can pin its shape.
fn invite_body(url: &str, warning: Option<&str>, code: &str, sessions: usize) -> String {
    let link = crate::remote::share::pair_link(url, code, &crate::remote::share::this_host_label());
    let mut out = format!(
        "co-work code minted for {sessions} session(s), read-only (the code expires in 5 minutes):"
    );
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

/// The full chat message an Enter mint lands in the session.
pub(crate) fn mint_message(code: &str, sessions: usize) -> String {
    let (url, warning) = invite_address();
    invite_body(&url, warning.as_deref(), code, sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::empty())
    }

    fn pick_with(picked_row: Option<usize>) -> CoworkPick {
        let rows: Vec<(uuid::Uuid, String)> = (1..=3)
            .map(|i| (uuid::Uuid::from_u128(i), format!("row {i}")))
            .collect();
        let picked = picked_row
            .map(|i| HashSet::from([rows[i].0]))
            .unwrap_or_default();
        CoworkPick {
            rows,
            picked,
            cursor: 0,
        }
    }

    #[test]
    fn the_cursor_clamps_at_both_ends() {
        let mut pick = pick_with(None);
        assert_eq!(decide(&mut pick, &key(KeyCode::Up)), CoworkOutcome::Move);
        assert_eq!(pick.cursor, 0);
        pick.cursor = pick.rows.len() - 1;
        assert_eq!(decide(&mut pick, &key(KeyCode::Down)), CoworkOutcome::Move);
        assert_eq!(pick.cursor, pick.rows.len() - 1);
    }

    #[test]
    fn space_flips_the_row_under_the_cursor() {
        let mut pick = pick_with(None);
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert!(pick.picked.contains(&pick.rows[0].0));
        assert_eq!(
            decide(&mut pick, &key(KeyCode::Char(' '))),
            CoworkOutcome::Toggle
        );
        assert!(!pick.picked.contains(&pick.rows[0].0));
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
    fn enter_mints_the_picked_ids_in_row_order() {
        let mut pick = pick_with(Some(2));
        pick.cursor = 0;
        match decide(&mut pick, &key(KeyCode::Enter)) {
            CoworkOutcome::Mint(ids) => assert_eq!(ids, vec![uuid::Uuid::from_u128(3)]),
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
    fn the_invite_carries_the_link_the_warning_and_the_read_only_line() {
        let body = invite_body(
            "http://100.64.0.9:18790",
            Some("loopback bind: another crab cannot reach it"),
            "K7F2MQ9P",
            2,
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
    fn a_warning_free_invite_has_no_double_gap_before_the_link() {
        let body = invite_body("http://a.b:1", None, "CODE", 1);
        let after_header = body.split("\n\n").count();
        assert_eq!(after_header, 4, "{body}");
    }
}
