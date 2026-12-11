//! A remote crab's rail menu offers the local menu's actions, run on the host
//! (#3376).
//!
//! The menu a paired crab's row opens used to be "open" and "copy id" and
//! nothing else, because every local verb wrote to this window's ledger. The
//! verbs now travel to the host, so the remote menu is the local one: same
//! rows, same labels, same order. What the host cannot do for this pairing
//! stays on the card, disabled, with the reason beside it, so the menu's shape
//! never depends on the credential.

use crate::menu::MenuKind;
use crate::sessions::{
    REMOTE_NEEDS_MANAGE, RemoteMenuEntry, rail_menu_entries, remote_rail_menu_entries,
};

/// Every row state the local menu distinguishes.
const STATES: [(bool, bool, bool); 8] = [
    (false, false, false),
    (false, false, true),
    (false, true, false),
    (false, true, true),
    (true, false, false),
    (true, false, true),
    (true, true, false),
    (true, true, true),
];

fn labels_local(favorited: bool, topics: bool, is_topic: bool) -> Vec<&'static str> {
    rail_menu_entries(favorited, topics, is_topic)
        .into_iter()
        .map(|e| e.label)
        .collect()
}

fn labels_remote(entries: &[RemoteMenuEntry]) -> Vec<&'static str> {
    entries.iter().map(|e| e.entry.label).collect()
}

/// The verbs the host performs for a pairing that holds `a2a:manage`.
fn host_write(kind: &MenuKind) -> bool {
    matches!(
        kind,
        MenuKind::Rename
            | MenuKind::EnableTopics
            | MenuKind::NewTopic
            | MenuKind::DisableTopics
            | MenuKind::GroupTopics
            | MenuKind::Delete
    )
}

#[test]
fn the_remote_menu_lists_the_same_actions_as_the_local_one() {
    for (favorited, topics, is_topic) in STATES {
        for manage in [true, false] {
            let remote = remote_rail_menu_entries(favorited, topics, is_topic, manage);
            assert_eq!(
                labels_remote(&remote),
                labels_local(favorited, topics, is_topic),
                "row state {:?}, manage {manage}",
                (favorited, topics, is_topic)
            );
        }
    }
}

#[test]
fn without_manage_every_host_write_is_disabled_with_the_reason_not_hidden() {
    for (favorited, topics, is_topic) in STATES {
        let remote = remote_rail_menu_entries(favorited, topics, is_topic, false);
        for e in &remote {
            if host_write(&e.entry.kind) {
                assert_eq!(
                    e.refusal,
                    Some(REMOTE_NEEDS_MANAGE),
                    "{} must say why it cannot run",
                    e.entry.label
                );
            }
        }
    }
    assert!(
        REMOTE_NEEDS_MANAGE.contains("a2a:manage"),
        "the reason names the scope the pairing lacks: {REMOTE_NEEDS_MANAGE}"
    );
}

#[test]
fn with_manage_every_host_write_is_offered() {
    for (favorited, topics, is_topic) in STATES {
        let remote = remote_rail_menu_entries(favorited, topics, is_topic, true);
        for e in &remote {
            if host_write(&e.entry.kind) {
                assert_eq!(
                    e.refusal, None,
                    "{} is a write the host runs",
                    e.entry.label
                );
            }
        }
    }
}

#[test]
fn what_only_this_machine_holds_is_disabled_with_a_reason_whatever_the_scope() {
    // Pins, projects and split panes are this window's state, not the host's
    // ledger: no scope makes them reachable, and the row still says so.
    for manage in [true, false] {
        let remote = remote_rail_menu_entries(false, false, false, manage);
        for e in &remote {
            if !host_write(&e.entry.kind) {
                let reason = e.refusal.unwrap_or_default();
                assert!(
                    !reason.is_empty(),
                    "{} cannot run on the host and must say why",
                    e.entry.label
                );
            }
        }
    }
}

/// A topic leaves its group from the rail on either crab (#3376): the local
/// menu offers it, and a paired crab's menu offers the same row, run on the
/// host through `session/move` behind `a2a:manage`.
#[test]
fn a_topic_row_offers_move_to_top_level_on_both_crabs() {
    const MOVE: &str = "Move to top level";
    for (favorited, topics, is_topic) in STATES {
        let local = labels_local(favorited, topics, is_topic);
        assert_eq!(
            local.contains(&MOVE),
            is_topic,
            "only a topic has a group to leave: {local:?}"
        );
    }
    for manage in [true, false] {
        let remote = remote_rail_menu_entries(false, false, true, manage);
        let row = remote
            .iter()
            .find(|e| e.entry.label == MOVE)
            .expect("the paired crab's topic row offers the move");
        let expected = (!manage).then_some(REMOTE_NEEDS_MANAGE);
        assert_eq!(
            row.refusal, expected,
            "the move is a host write: run with a2a:manage, refused without"
        );
    }
}

/// The body of one `pub(crate) fn` in `dashboard_rail.rs`.
fn rail_fn(rail: &'static str, signature: &str) -> &'static str {
    let start = rail
        .find(signature)
        .unwrap_or_else(|| panic!("`{signature}` exists"));
    let menu = rail.get(start..).unwrap_or_default();
    let rest = menu.get(1..).unwrap_or_default();
    let end = rest
        .find("\n    pub(crate) fn ")
        .map_or(menu.len(), |i| i + 1);
    menu.get(..end).unwrap_or(menu)
}

/// One rail menu serves both crabs (#3376). The remote card used to be a
/// second function with its own copy of the verb match, so a verb wired on
/// one card could be missing on the other. There is one popover now, and the
/// only fork in it is which crab the rows come from.
#[test]
fn one_rail_menu_serves_both_crabs() {
    let rail = include_str!("../dashboard_rail.rs");
    assert!(
        !rail.contains("fn remote_rail_menu("),
        "the remote card is not a second menu beside the local one"
    );
    let menu = rail_fn(rail, "pub(crate) fn rail_menu_popover_for(");
    for needle in [
        "remote_rail_menu_entries(",
        "rail_menu_entries(",
        "menu_item_refused",
        "open_remote_session",
        "write_to_clipboard",
        "MenuKind::MoveToTop",
    ] {
        assert!(
            menu.contains(needle),
            "the one menu holds `{needle}`: {menu}"
        );
    }
    assert_eq!(
        rail.matches("MenuKind::Rename =>").count(),
        1,
        "the verbs are matched once, for both crabs"
    );
    assert_eq!(
        rail.matches("menu_popover(").count(),
        1,
        "one card is placed, for both crabs"
    );
}
