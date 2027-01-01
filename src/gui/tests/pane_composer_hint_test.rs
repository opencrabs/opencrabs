//! The busy hint belongs to the pane's own conversation (#3581).
//!
//! One window hint broadcast to every split leaf made an idle pane wear
//! another session's "Still working" line, rotating the whole busy copy,
//! while a leaf with work in flight could wear the idle placeholder. Owner
//! repro 2027-01-01: the focused pane had nothing in flight and still cycled
//! "OpenCrabs is on it, hold tight" and "Still working. Your follow up is
//! welcome." every four seconds.

use crate::composer_view::{BUSY_COMPOSER_COPY, busy_composer_copy, composer_hint_for_tick};

#[test]
fn an_idle_pane_never_wears_the_busy_rotation() {
    for tick in [0u64, 80, 160, 240, 10_000] {
        assert!(
            busy_composer_copy(false, 0, tick).is_none(),
            "an idle pane has no busy copy at tick {tick}"
        );
        let idle = composer_hint_for_tick(false, 0, true, tick);
        assert!(
            !BUSY_COMPOSER_COPY.iter().any(|copy| idle == *copy),
            "the idle line is never one of the busy lines: {idle}"
        );
    }
}

#[test]
fn a_busy_pane_rotates_only_its_own_copy() {
    assert_eq!(
        composer_hint_for_tick(true, 0, false, 0),
        BUSY_COMPOSER_COPY[0]
    );
    assert_eq!(
        composer_hint_for_tick(true, 0, false, 80),
        BUSY_COMPOSER_COPY[1]
    );
    assert_eq!(
        composer_hint_for_tick(true, 0, false, 160),
        BUSY_COMPOSER_COPY[2]
    );
    // A queued follow up replaces the rotation with the queue line, so the
    // pane never claims work it is not doing.
    assert!(composer_hint_for_tick(true, 2, false, 0).contains("queued 2"));
}

#[test]
fn each_pane_hint_reads_its_own_session() {
    let sessions = include_str!("../dashboard_sessions.rs");
    let helper = sessions
        .split("fn pane_composer_hint(")
        .nth(1)
        .expect("the per-pane hint helper exists");
    assert!(
        helper.contains("pane.busy"),
        "the pane's own turn feeds the hint"
    );
    assert!(
        helper.contains("queue_snapshot(pane.session)"),
        "the pane's own queue feeds the hint, not the window's strip"
    );
    // The window keeps its own hint for its own field.
    let window = sessions
        .split("fn composer_hint(")
        .nth(1)
        .expect("the window hint still exists");
    assert!(window.contains("self.turn.busy"));

    let sync = sessions
        .split("fn sync_composer_hint(")
        .nth(1)
        .expect("the sync still exists");
    let sync = sync.split("\n    }").next().expect("the sync body");
    assert!(
        !sync.contains("&panes"),
        "the window hint is no longer broadcast to every pane"
    );
    assert!(
        sync.contains("pane_composer_hint("),
        "each pane gets its own hint"
    );
    assert!(
        sync.contains("set_placeholder("),
        "painted on the pane's own field"
    );

    let leaf = include_str!("../chat_leaf.rs");
    assert!(
        !leaf.contains("for editor in panes"),
        "the composer sync paints the window field only"
    );
}
