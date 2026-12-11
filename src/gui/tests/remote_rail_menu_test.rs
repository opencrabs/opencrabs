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

/// The verbs the host performs for a pairing that holds `a2a:manage`. Pin and
/// Assign project joined them in #3409: the host's `session/pin` and
/// `projects/update` take them.
fn host_write(kind: &MenuKind) -> bool {
    matches!(
        kind,
        MenuKind::Pin
            | MenuKind::AssignProject
            | MenuKind::Rename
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

/// The verbs that act on this window's layout rather than on the host's
/// ledger (#3402).
fn window_side(kind: &MenuKind) -> bool {
    matches!(kind, MenuKind::SplitSide | MenuKind::SplitStack)
}

/// Pin and Assign project run on the host (#3409). They were greyed with
/// "pins live on this machine" and "projects live on this machine" because
/// the host served no method that set either; `session/pin` and
/// `projects/update` now do, behind `a2a:manage`, so they are offered with it
/// and refused with the manage reason without it, like every other host write.
#[test]
fn pin_and_assign_project_run_on_the_host_with_manage() {
    for (favorited, topics, is_topic) in STATES {
        for manage in [true, false] {
            let remote = remote_rail_menu_entries(favorited, topics, is_topic, manage);
            let expected = (!manage).then_some(REMOTE_NEEDS_MANAGE);
            let pin = remote
                .iter()
                .find(|e| matches!(e.entry.kind, MenuKind::Pin))
                .expect("every row offers Pin or Unpin");
            assert_eq!(
                pin.refusal, expected,
                "{} on a paired crab, manage {manage}",
                pin.entry.label
            );
            let project = remote
                .iter()
                .find(|e| matches!(e.entry.kind, MenuKind::AssignProject));
            // A topic shares its parent's project, so only a parent row
            // carries the verb, on either crab.
            assert_eq!(project.is_some(), !is_topic);
            if let Some(project) = project {
                assert_eq!(
                    project.refusal, expected,
                    "Assign project on a paired crab, manage {manage}"
                );
            }
        }
    }
}

/// No verb of a paired crab's menu is refused for living on this machine any
/// more (#3409): every refusal left is the scope the pairing lacks.
#[test]
fn every_remote_refusal_is_the_missing_manage_scope() {
    for (favorited, topics, is_topic) in STATES {
        for manage in [true, false] {
            for e in remote_rail_menu_entries(favorited, topics, is_topic, manage) {
                if let Some(reason) = e.refusal {
                    assert_eq!(reason, REMOTE_NEEDS_MANAGE, "{}", e.entry.label);
                }
            }
        }
    }
}

#[test]
fn a_remote_row_splits_whatever_the_scope() {
    // A split pane can hold a paired crab's conversation (#3402): the split is
    // this window's layout, not a write on the host, so no scope gates it.
    for (favorited, topics, is_topic) in STATES {
        for manage in [true, false] {
            let remote = remote_rail_menu_entries(favorited, topics, is_topic, manage);
            let splits: Vec<_> = remote
                .iter()
                .filter(|e| window_side(&e.entry.kind))
                .collect();
            assert_eq!(splits.len(), 2, "Split | and Split _ are both on the card");
            for e in splits {
                assert_eq!(
                    e.refusal, None,
                    "{} opens a remote pane, manage {manage}",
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
    let menu = rail.get(start..).expect("find lands on a char boundary");
    let end = menu
        .get(1..)
        .and_then(|rest| rest.find("\n    pub(crate) fn "))
        .map_or(menu.len(), |i| i + 1);
    menu.get(..end).expect("a marker starts on a char boundary")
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

/// A paired crab's row offers Pin or Unpin by the host's pin, not a literal
/// "unpinned", and the one favorite writer pins on the crab on screen
/// (#3409). It used to write this machine's sidecar whatever crab the row
/// belonged to, which is how a remote row's pin icon pinned a local id that
/// does not exist here.
#[test]
fn a_remote_row_pins_on_the_host_through_the_one_favorite_writer() {
    let rail = include_str!("../dashboard_rail.rs");
    let menu = rail_fn(rail, "pub(crate) fn rail_menu_popover_for(");
    assert!(
        !menu.contains("remote_rail_menu_entries(false"),
        "the remote menu reads the host's pin: {menu}"
    );
    // Read with its whitespace collapsed: rustfmt breaks the call over lines.
    let collapsed: String = menu.split_whitespace().collect();
    assert!(
        collapsed.contains("remote_rail_menu_entries(self.sessions.is_favorite(id),"),
        "the remote menu's Pin / Unpin is the host's pin, read into the rail's set: {menu}"
    );
    let sessions = include_str!("../dashboard_sessions.rs");
    let toggle = rail_fn(sessions, "pub(crate) fn toggle_favorite(");
    assert!(
        toggle.contains("let crab = self.crab();")
            && toggle.contains("sessions::set_favorite(crab, id, !pinned)"),
        "the pin is written on the crab on screen: {toggle}"
    );
    let refresh = rail_fn(sessions, "pub(crate) fn refresh_favorites(");
    assert!(
        refresh.contains("self.refresh_remote_rail(cx);"),
        "a paired crab's pins are read back with its rows: {refresh}"
    );
    let helper = include_str!("../sessions.rs");
    let set = helper
        .split("pub async fn set_favorite(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("sessions::set_favorite exists");
    assert!(
        set.contains("crab: CrabSource") && set.contains("crab.set_favorite(id, pinned)"),
        "the window's pin is the crab switch's, on either crab: {set}"
    );
}

/// Assign project... on a paired crab opens the project picker on the host's
/// organizer (#3409): the picker runs every read and write through
/// `projects::run` on the crab on screen, the door `/projects` already takes
/// to the host (#3400), so the list is the host's projects and the pick is the
/// host's `projects/update`.
#[test]
fn assign_project_on_a_remote_row_runs_the_hosts_organizer() {
    let projects = include_str!("../dashboard_projects.rs");
    let request = rail_fn(projects, "pub(crate) fn request_projects(");
    assert!(
        request.contains("let crab = self.crab.clone();")
            && request.contains("crate::projects::run(crab, action)"),
        "the organizer runs on the crab on screen: {request}"
    );
    let assign = rail_fn(projects, "pub(crate) fn open_session_project_assignment(");
    assert!(
        assign.contains("ProjectsMode::AssignSession(session_id)"),
        "the rail's Assign project... opens the same picker on either crab: {assign}"
    );
}

/// The one menu sends a remote row's split to a pane of the crab's own split
/// and a local row's to the local tree (#3402): a local split leaf can only
/// hold this machine's sessions.
#[test]
fn the_one_menu_splits_a_remote_row_into_a_remote_pane() {
    let rail = include_str!("../dashboard_rail.rs");
    let menu = rail_fn(rail, "pub(crate) fn rail_menu_popover_for(");
    for layout in ["Layout::Side", "Layout::Stack"] {
        assert!(
            menu.contains(&format!("this.split_remote_row(id, {layout}, cx)")),
            "a remote row splits into a remote pane along {layout}: {menu}"
        );
        assert!(
            menu.contains(&format!("this.split_row(id, {layout}, cx)")),
            "a local row still splits the local tree along {layout}: {menu}"
        );
    }
}
