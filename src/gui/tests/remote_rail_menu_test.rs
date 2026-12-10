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

#[test]
fn the_remote_menu_is_built_from_the_shared_entries_and_draws_refusals_disabled() {
    let rail = include_str!("../dashboard_rail.rs");
    let start = rail
        .find("pub(crate) fn remote_rail_menu(")
        .expect("the remote's own menu sits beside the local one");
    let menu = &rail[start..];
    let end = menu[1..]
        .find("\n    pub(crate) fn ")
        .map_or(menu.len(), |i| i + 1);
    let menu = &menu[..end];
    assert!(
        menu.contains("remote_rail_menu_entries("),
        "the remote menu is the local action set: {menu}"
    );
    assert!(
        menu.contains("menu_item_disabled") || menu.contains("menu_item_refused"),
        "an action this pairing cannot run is drawn disabled, not dropped: {menu}"
    );
    assert!(
        menu.contains("open_remote_session") && menu.contains("write_to_clipboard"),
        "opening the conversation and taking its id stay on the card: {menu}"
    );
}
