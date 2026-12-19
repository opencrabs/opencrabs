//! Tab on the Usage grid walks the painted card order, not the shared index
//! ring (#3503). The shared decide keeps every other key and the TUI's order.

use crate::screen_keys::{USAGE_FOCUS_RING, usage_ring_step};

#[test]
fn tab_walks_the_painted_rows_left_to_right() {
    let mut card = 0;
    let mut visited = vec![card];
    for _ in 0..5 {
        card = usage_ring_step(card, true);
        visited.push(card);
    }
    assert_eq!(visited, vec![0, 5, 1, 2, 3, 4]);
    assert_eq!(
        usage_ring_step(card, true),
        0,
        "Tab wraps back to the chart"
    );
}

#[test]
fn shift_tab_walks_the_same_ring_backwards() {
    let mut card = 0;
    let mut visited = vec![card];
    for _ in 0..5 {
        card = usage_ring_step(card, false);
        visited.push(card);
    }
    assert_eq!(visited, vec![0, 4, 3, 2, 1, 5]);
    assert_eq!(
        usage_ring_step(card, false),
        0,
        "BackTab wraps back to the chart"
    );
}

#[test]
fn the_ring_holds_each_shared_card_index_once() {
    let mut sorted = USAGE_FOCUS_RING.to_vec();
    sorted.sort_unstable();
    assert_eq!(sorted, vec![0, 1, 2, 3, 4, 5]);
    assert_eq!(
        usage_ring_step(9, true),
        5,
        "an index outside the ring starts at its head"
    );
}

#[test]
fn the_desktop_override_runs_ahead_of_the_shared_decide() {
    let keys = include_str!("../dashboard_keys.rs");
    let guard = keys
        .find("if !self.dash.cache_detail_open {\n            let key = translate_key(ev);")
        .expect("the Tab override guards the closed breakdown");
    let ring = keys
        .find("usage_ring_step(self.dash.focused_card")
        .expect("the override steps the painted ring");
    let decide = keys
        .find("match input::decide(&mut self.dash, translate_key(ev))")
        .expect("the shared decide still owns every other key");
    assert!(guard < ring && ring < decide);
    let table = include_str!("../screen_keys.rs");
    assert!(table.contains("[0, 5, 1, 2, 3, 4]"));
}
