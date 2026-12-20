//! Tests for the rail's crab cards: the fold defaults and the still
//! (`crate::dashboard_instances`, #3411).
//!
//! Each crab is a collapsible session card. This machine's card starts open
//! and a paired crab starts folded. Only a choice that differs from that
//! default is written down. The still a paired crab leaves behind keeps the
//! facts and drops every live signal. All three are pure functions, so the
//! rules are asserted without opening the desktop.
//!
//! They sat inline in the module until the layout guard caught them (#3062):
//! the desktop's tests live in this directory, one file per concern.

use crate::dashboard_instances::{
    group_fold, group_fold_store, local_still_of, still_after_swap, still_rows,
};
use crate::rail_activity;
use crate::rail_view;
use crate::sessions;

#[test]
fn the_home_card_defaults_to_unfolded_and_a_paired_crab_to_folded() {
    let folds = std::collections::HashMap::new();
    assert!(!group_fold(&folds, None), "this machine's card is open");
    assert!(
        group_fold(&folds, Some("travel-mac")),
        "a paired crab starts folded, so a fresh rail stays quiet"
    );
}

#[test]
fn only_a_fold_that_differs_from_the_default_is_stored() {
    let mut folds = std::collections::HashMap::new();
    group_fold_store(&mut folds, None, true);
    assert_eq!(folds.get(""), Some(&true), "a folded home card is a choice");
    group_fold_store(&mut folds, None, false);
    assert!(
        !folds.contains_key(""),
        "back to the default, so nothing is written down"
    );
    group_fold_store(&mut folds, Some("travel-mac".to_string()), false);
    assert_eq!(
        folds.get("travel-mac"),
        Some(&false),
        "an unfolded paired crab is the non-default choice"
    );
    group_fold_store(&mut folds, Some("travel-mac".to_string()), true);
    assert!(
        !folds.contains_key("travel-mac"),
        "folded again, and the stored choice goes with it"
    );
    assert!(folds.is_empty(), "no entries just for being paired");
}

/// One row with every live signal on, so the still has something to strip.
fn live_row(id: uuid::Uuid) -> rail_view::RailRow {
    let mut row = rail_view::RailRow {
        card: sessions::RailCard {
            id,
            title: Some("a chat".into()),
        },
        host: None,
        favorite: true,
        flags: rail_view::RailRowFlags {
            selected: true,
            cursored: true,
            indented: false,
            closed: false,
            mark: rail_activity::RowState::default(),
            preview: Some("a model".into()),
            activity: Some("reading".into()),
            plan: Some((1, 3)),
            flash: true,
            running: Some("cargo test".into()),
            cost: 0.42,
            stamp_at: chrono::Utc::now(),
            icon: None,
        },
        chips: Some(rail_view::RailChips {
            expanded: false,
            kids: vec![rail_view::RailTopic {
                id: uuid::Uuid::new_v4(),
                title: "a topic".into(),
                mark: rail_activity::RowState::default(),
                selected: true,
                plan: Some((2, 2)),
            }],
        }),
    };
    row.flags.mark.ring = true;
    row.chips.as_mut().expect("chips").kids[0].mark.ring = true;
    row
}

#[test]
fn the_still_keeps_the_facts_and_drops_every_live_signal() {
    let id = uuid::Uuid::new_v4();
    let row = live_row(id);
    let stamp = row.flags.stamp_at;
    let still = still_rows(&[row]);
    let row = &still[0];
    assert_eq!(row.card.id, id, "the session is still named");
    assert!(row.favorite, "the pin is a fact");
    assert_eq!(row.flags.cost, 0.42, "the spend is a fact");
    assert_eq!(row.flags.stamp_at, stamp, "the stamp is a fact");
    assert_eq!(
        row.flags.preview.as_ref().map(|model| model.as_str()),
        Some("a model"),
        "the model is a fact"
    );
    assert!(!row.flags.selected, "the still selects nothing");
    assert!(!row.flags.cursored, "the still holds no caret");
    assert!(!row.flags.flash, "the still flashes nothing");
    assert!(
        !row.flags.mark.ring && row.flags.mark.badge.is_none(),
        "no work is claimed for a crab the window cannot see"
    );
    assert!(row.flags.activity.is_none(), "no live activity line");
    assert!(row.flags.plan.is_none(), "no live plan progress");
    assert!(row.flags.running.is_none(), "no running roster badge");
    let kids = &row.chips.as_ref().expect("the topics survive").kids;
    assert_eq!(kids[0].title, "a topic", "the topic's name is a fact");
    assert!(!kids[0].selected, "no topic is selected in a still");
    assert!(kids[0].plan.is_none(), "no topic plan progress in a still");
    assert!(
        !kids[0].mark.ring && kids[0].mark.badge.is_none(),
        "no topic claims work in a still"
    );
}

/// A switch away from this crab when the local rail is empty must not store an
/// empty still (#3496): the card then painted `this crab 0` with no rows and
/// hid the "switch back to load its sessions" notice.
#[test]
fn an_empty_local_slice_never_becomes_a_still() {
    let id = uuid::Uuid::new_v4();
    let good = still_rows(&[live_row(id)]);
    assert!(
        still_after_swap(None, &[]).is_none(),
        "an empty first sight leaves no still and lets the card say so"
    );
    let kept = still_after_swap(Some(good.clone()), &[]).expect("the good still is kept");
    assert_eq!(kept.len(), 1, "a folded card does not wipe the list");
    assert_eq!(kept[0].card.id, id, "and it is the previous list");
    let fresh = still_after_swap(Some(good), &[live_row(uuid::Uuid::new_v4())])
        .expect("a non-empty slice replaces the still");
    assert_eq!(fresh.len(), 1);
    assert!(
        !fresh[0].flags.selected,
        "the replacement is still sanitized"
    );
}

/// While a paired crab holds the window, this crab's card lists the local
/// ledger read off `list_rail` (#3496): the human wants to see every session
/// here and go home by clicking one, never by closing the split first. The
/// rows carry no host, which is what routes the pick home, and they are a
/// still: pinned first, topics as chips, no live signal.
#[test]
fn the_home_still_read_off_the_ledger_lists_this_crabs_sessions() {
    use opencrabs::db::models::Session;
    use opencrabs::ui_core::crab_source::RailPage;
    let chat = Session::new(Some("chat".into()), None, None);
    let topic = Session::new(Some("topic".into()), None, None);
    let pinned = Session::new(Some("pinned".into()), None, None);
    let page = RailPage {
        parents: std::collections::HashMap::from([(topic.id, chat.id)]),
        pinned: std::collections::HashSet::from([pinned.id]),
        sessions: vec![chat.clone(), topic.clone(), pinned.clone()],
    };
    let rows = local_still_of(&page);
    assert_eq!(rows.len(), 2, "the topic hangs off its chat as a chip");
    assert_eq!(
        rows[0].card.id, pinned.id,
        "a pinned session leads the card"
    );
    assert_eq!(rows[1].card.id, chat.id);
    assert!(
        rows.iter().all(|row| row.host.is_none()),
        "every row is this crab's, so a click takes the window home"
    );
    assert!(
        rows.iter().all(|row| !row.flags.selected),
        "a still selects nothing"
    );
    assert!(
        still_after_swap(None, &rows).is_some(),
        "the read becomes the card's still, so it never paints `this crab 0`"
    );
}
