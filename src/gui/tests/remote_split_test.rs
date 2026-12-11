//! A paired crab's conversation opens in a split pane (#3402).
//!
//! A split leaf used to hold only a session id read from this machine's
//! ledger, so the rail menu of a remote row drew Split | and Split _ greyed
//! with "split panes hold this machine's sessions". The remote split is a tree
//! of the crab's own session ids: one leaf is the panel's live slot (the
//! transcript, the field, the stream and the follow the single remote view
//! already runs), and every other leaf parks that same state until it takes
//! the caret. The bookkeeping is plain data and is tested as such; the paint
//! is pinned as text, because the window has no headless harness.

use crate::remote_split::{
    Closed, RemoteSplit, SavedRemoteLayouts, SavedRemoteSplit, load, restorable, save,
};
use opencrabs::ui_core::pane_tree::PaneTree;
use opencrabs::ui_core::split::Layout;
use uuid::Uuid;

const CRAB: &str = "crab-host-1";

fn ids() -> (Uuid, Uuid, Uuid) {
    (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4())
}

/// `a` on screen, `b` split beside it and live, `a` parked.
fn pair(a: Uuid, b: Uuid) -> RemoteSplit<String> {
    let mut split = RemoteSplit::new(CRAB.to_string(), a);
    assert!(
        split.split_live(Layout::Side, b, "a".to_string()).is_ok(),
        "a fresh row splits the pane on screen"
    );
    split
}

#[test]
fn splitting_parks_the_pane_on_screen_and_opens_the_row_live() {
    let (a, b, _) = ids();
    let split = pair(a, b);
    assert_eq!(split.host_id, CRAB, "the leaves are this crab's sessions");
    assert_eq!(split.live, b, "the row asked for takes the live slot");
    assert_eq!(split.tree.leaves(), vec![a, b], "the newcomer sits after");
    assert_eq!(split.parked.get(&a).map(String::as_str), Some("a"));
    assert!(
        !split.parked.contains_key(&b),
        "the live leaf is never parked"
    );
    assert!(split.is_split());
}

#[test]
fn a_row_already_in_a_pane_is_not_split_twice() {
    let (a, b, _) = ids();
    let mut split = pair(a, b);
    let before = split.tree.clone();
    assert_eq!(
        split.split_live(Layout::Stack, a, "b".to_string()),
        Err("b".to_string()),
        "a parked row refuses and hands its state back"
    );
    assert_eq!(
        split.split_live(Layout::Stack, b, "b".to_string()),
        Err("b".to_string()),
        "the live row refuses too"
    );
    assert_eq!(split.tree, before, "a refused split leaves the tree alone");
    assert_eq!(split.live, b);
}

#[test]
fn focusing_a_parked_pane_swaps_it_with_the_live_one() {
    let (a, b, _) = ids();
    let mut split = pair(a, b);
    assert_eq!(
        split.focus(a, Some("b".to_string())),
        Ok("a".to_string()),
        "the parked state comes out to be drawn live"
    );
    assert_eq!(split.live, a);
    assert_eq!(split.parked.get(&b).map(String::as_str), Some("b"));
    assert_eq!(split.tree.leaves(), vec![a, b], "focus never moves a pane");
    assert_eq!(
        split.focus(a, Some("again".to_string())),
        Err(Some("again".to_string())),
        "the live pane is already focused: its state is handed back"
    );
}

#[test]
fn a_live_slot_with_nothing_open_closes_its_pane_when_another_takes_focus() {
    // A New on the host empties the live slot until the session lands. The
    // pane it held has nothing to park, so it leaves instead of drawing empty.
    let (a, b, c) = ids();
    let mut split = pair(a, b);
    assert!(split.split_live(Layout::Side, c, "b".to_string()).is_ok());
    assert_eq!(split.focus(a, None), Ok("a".to_string()));
    assert_eq!(split.tree.leaves(), vec![a, b]);
    assert_eq!(split.live, a);
}

#[test]
fn closing_the_live_pane_hands_the_slot_to_its_neighbour() {
    let (a, b, c) = ids();
    let mut split = pair(a, b);
    assert!(split.split_live(Layout::Stack, c, "b".to_string()).is_ok());
    match split.close(c) {
        Closed::Live { next, state } => {
            assert_eq!(split.live, next, "the survivor is live now");
            assert_eq!(state, if next == a { "a" } else { "b" });
            assert!(!split.parked.contains_key(&next));
        }
        _ => panic!("closing the live pane promotes a neighbour"),
    }
    assert!(split.is_split(), "two panes are still a split");
    match split.close(split.live) {
        Closed::Live { .. } => {}
        _ => panic!("the last neighbour takes the slot"),
    }
    assert!(!split.is_split(), "one pane is the plain remote view again");
    assert!(split.parked.is_empty(), "nothing is left parked");
}

#[test]
fn closing_a_parked_pane_hands_its_state_back() {
    let (a, b, c) = ids();
    let mut split = pair(a, b);
    assert!(matches!(split.close(a), Closed::Parked(s) if s == "a"));
    assert_eq!(split.tree.leaves(), vec![b]);
    assert_eq!(split.live, b, "the live pane is untouched");
    assert!(matches!(split.close(c), Closed::Absent));
}

#[test]
fn a_rail_pick_moves_the_live_pane_and_keeps_the_shape() {
    let (a, b, c) = ids();
    let mut split = pair(a, b);
    assert!(
        split.rename_live(c),
        "a row no pane holds replaces the live one"
    );
    assert_eq!(split.tree.leaves(), vec![a, c]);
    assert_eq!(split.live, c);
    assert!(
        !split.rename_live(a),
        "a parked row is focused, not duplicated"
    );
    assert_eq!(split.tree.duplicates(), Vec::<Uuid>::new());
}

#[test]
fn the_remote_split_round_trips_through_its_file() {
    let dir = tempfile::tempdir().expect("temp home");
    let file = dir.path().join("gui_remote_layout.json");
    let (a, b, c) = ids();
    let mut split = pair(a, b);
    assert!(split.split_live(Layout::Stack, c, "b".to_string()).is_ok());
    let mut layouts = SavedRemoteLayouts::default();
    layouts.put(CRAB, split.saved());
    save(&file, &layouts);

    let back = load(&file);
    assert_eq!(back, layouts, "the file reads back whole");
    let saved = restorable(&back, CRAB, true).expect("a paired crab's split comes back");
    assert_eq!(saved.focus, Some(c), "the caret pane is recorded");
    let restored = RemoteSplit::restore(CRAB.to_string(), saved, |id| id.to_string());
    assert_eq!(restored.tree, split.tree, "same panes, same shares");
    assert_eq!(restored.live, c, "the caret pane takes the live slot");
    let mut parked: Vec<Uuid> = restored.parked.keys().copied().collect();
    parked.sort();
    let mut others = vec![a, b];
    others.sort();
    assert_eq!(parked, others, "every other pane parks");
}

#[test]
fn a_forgotten_crab_or_a_bad_file_opens_the_plain_remote_view() {
    let dir = tempfile::tempdir().expect("temp home");
    let file = dir.path().join("gui_remote_layout.json");
    let (a, b, _) = ids();
    let mut layouts = SavedRemoteLayouts::default();
    layouts.put(CRAB, pair(a, b).saved());
    save(&file, &layouts);
    let back = load(&file);
    assert!(
        restorable(&back, CRAB, false).is_none(),
        "a crab that is no longer paired has no panes to put back"
    );
    assert!(restorable(&back, "another-crab", true).is_none());

    // One pane is not a split, and a caret on a pane the tree lost falls back
    // to the first pane instead of a live slot no pane draws.
    let mut one = SavedRemoteLayouts::default();
    one.put(
        CRAB,
        Some(SavedRemoteSplit {
            panes: PaneTree::leaf(a),
            focus: Some(a),
        }),
    );
    assert!(restorable(&one, CRAB, true).is_none());
    let mut tree = PaneTree::leaf(a);
    assert!(tree.split(a, Layout::Side, b));
    let mut stray = SavedRemoteLayouts::default();
    stray.put(
        CRAB,
        Some(SavedRemoteSplit {
            panes: tree,
            focus: Some(Uuid::new_v4()),
        }),
    );
    let saved = restorable(&stray, CRAB, true).expect("two panes survive");
    assert_eq!(
        saved.focus,
        Some(a),
        "the caret falls back to the first pane"
    );

    std::fs::write(&file, "{ not json").expect("write a corrupt file");
    assert_eq!(load(&file), SavedRemoteLayouts::default());
    assert!(!file.exists(), "a file that cannot be read is removed");
    std::fs::write(&file, r#"{"version":99,"crabs":{}}"#).expect("write");
    assert_eq!(load(&file), SavedRemoteLayouts::default());
    assert!(!file.exists(), "a file from another version is removed");
}

#[test]
fn ending_every_remote_split_removes_the_file() {
    let dir = tempfile::tempdir().expect("temp home");
    let file = dir.path().join("gui_remote_layout.json");
    let (a, b, _) = ids();
    let mut layouts = SavedRemoteLayouts::default();
    layouts.put(CRAB, pair(a, b).saved());
    save(&file, &layouts);
    assert!(file.exists());
    layouts.put(CRAB, None);
    save(&file, &layouts);
    assert!(!file.exists(), "nothing to put back is no file at all");
}

/// The body of the item that starts at `signature`, up to the next item.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is in the source"));
    let rest = source.get(start..).expect("find lands on a char boundary");
    let end = ["\n    fn ", "\n    pub(crate) fn ", "\n    pub fn "]
        .iter()
        .filter_map(|marker| rest.get(1..)?.find(marker))
        .min()
        .map_or(rest.len(), |i| i + 1);
    rest.get(..end).expect("a marker starts on a char boundary")
}

#[test]
fn a_remote_pane_paints_through_the_panel_the_single_crab_view_draws() {
    // One painter (#3402): the live pane and every parked pane go through the
    // same leaf builder, which is the remote panel, which is the transcript
    // the local leaves draw with. The split walk only lays them out.
    let split = include_str!("../dashboard_remote_split.rs");
    let walk = fn_body(split, "fn remote_pane_leaf(");
    assert!(
        walk.contains("self.remote_leaf_element(leaf,"),
        "every pane is drawn by the leaf builder: {walk}"
    );
    for painter in ["transcript::view(", "remote_panel::view("] {
        assert!(
            !split.contains(painter),
            "the split walk must not paint a conversation itself ({painter})"
        );
    }
    let instances = include_str!("../dashboard_instances.rs");
    let single = fn_body(instances, "pub(crate) fn remote_panel_element(");
    assert!(
        single.contains("self.remote_leaf_element(None,"),
        "the single remote view is the live leaf: {single}"
    );
    let leaf = fn_body(instances, "pub(crate) fn remote_leaf_element(");
    assert!(
        leaf.contains("remote_panel::view("),
        "the leaf builder hands the panel its pane: {leaf}"
    );
    // Local and remote leaves end in the same transcript painter.
    let panel = include_str!("../remote_panel.rs");
    let local = include_str!("../pane_view.rs");
    assert!(panel.contains("transcript::view("));
    assert!(local.contains("transcript::view("));
}

#[test]
fn the_window_draws_the_remote_split_when_one_is_open() {
    let render = include_str!("../dashboard_render.rs");
    assert!(
        render.contains("self.remote_split_element(pane_width, window, cx)"),
        "a remote split takes the conversation column"
    );
    assert!(
        render.contains("remote_panel_element(chat_measure_px, centred_chat, window, cx)"),
        "one remote pane is still the single, centred view"
    );
}

#[test]
fn the_remote_reads_land_on_the_pane_they_were_asked_for() {
    // A parked pane keeps its follow: the tail read, the send's answer and the
    // spoken reply find their pane by session, not by whichever pane is live.
    let instances = include_str!("../dashboard_instances.rs");
    for signature in [
        "pub(crate) fn reload_remote_tail(",
        "pub(crate) fn send_remote_text(",
        "fn speak_remote_answer(",
    ] {
        let body = fn_body(instances, signature);
        assert!(
            body.contains("remote_leaf_mut("),
            "{signature} writes into the pane that asked: {body}"
        );
    }
}

#[test]
fn a_crab_swap_puts_the_split_away_and_a_return_brings_it_back() {
    let instances = include_str!("../dashboard_instances.rs");
    let swap = fn_body(instances, "pub(crate) fn crab_switch(");
    assert!(swap.contains("self.remote_split = None"), "{swap}");
    assert!(swap.contains("self.restore_remote_split("), "{swap}");
    let forget = fn_body(instances, "pub(crate) fn instance_remove(");
    assert!(
        forget.contains("self.forget_remote_layout("),
        "a forgotten crab takes its saved panes with it: {forget}"
    );
    let turns = include_str!("../dashboard_turns.rs");
    assert!(
        turns.contains("self.close_remote_leaf(id, cx)"),
        "a deleted remote session closes its pane"
    );
    let sent = include_str!("../app.rs");
    assert!(
        sent.contains("this.remote_field_sent(&editor, text.clone(), cx)"),
        "a send from a parked pane's field focuses that pane first"
    );
}

/// Source with every run of whitespace folded to one space, so a `rustfmt`
/// reflow reads the same as the line it wrapped.
fn flat(src: &str) -> String {
    src.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_remote_split_is_laid_out_by_the_local_pane_walk() {
    // #3407: the remote split had a walk of its own, without the local one's
    // geometry, so its right column sat at content height over a dead band,
    // and without its dividers. The remote split hands its panes to the one
    // walk the local split draws with; it builds the leaves and nothing else.
    let split = include_str!("../dashboard_remote_split.rs");
    let element = flat(fn_body(split, "pub(crate) fn remote_split_element("));
    assert!(
        element.contains("pane_element(&tree, &mut ctx, &mut path)"),
        "the remote tree is drawn by the local walk: {element}"
    );
    assert!(
        element.contains("tree: SplitTree::Remote,")
            && element.contains("areas: &self.remote_split_areas,"),
        "its dividers name the remote tree and measure into its own areas: {element}"
    );
    assert!(
        element.contains("tree.normalize(span);"),
        "its shares are clamped to the pixel floor the way a local split's are: {element}"
    );
    assert!(
        !split.contains("fn remote_tree_node(") && !split.contains(".flex_basis("),
        "no second split geometry is left to drift from the local one"
    );
    let walk = flat(include_str!("../pane_layout.rs"));
    assert!(
        walk.contains("if let Some(element) = ctx.leaves.remove(session) { return element; }"),
        "the walk takes a leaf its caller drew, which is how a remote pane rides it"
    );
}

#[test]
fn a_remote_divider_drags_and_its_ratio_is_written_down() {
    // #3407: the divider is the local one, and the drag it starts names the
    // tree it moves, so a remote split resizes through the same handler and
    // the release writes the remote layout file rather than the local one.
    let walk = flat(include_str!("../pane_layout.rs"));
    assert!(
        walk.contains("this.begin_divider_drag(tree, &drag_path, ix, ev, cx);"),
        "the rule starts a drag on the tree the walk is drawing"
    );
    let panes = flat(include_str!("../dashboard_panes.rs"));
    assert!(
        panes.contains("pub(crate) tree: SplitTree,"),
        "a drag in flight remembers which tree it moves"
    );
    let tree_mut = flat(fn_body(
        include_str!("../dashboard_panes.rs"),
        "pub(crate) fn split_tree_mut(",
    ));
    assert!(
        tree_mut.contains("SplitTree::Remote =>") && tree_mut.contains("split.tree"),
        "the remote drag lands on the remote split's own tree: {tree_mut}"
    );
    let persist = flat(fn_body(
        include_str!("../dashboard_panes.rs"),
        "pub(crate) fn persist_split(",
    ));
    assert!(
        persist.contains("SplitTree::Remote => self.persist_remote_layout()"),
        "a remote ratio is written to the remote layout file: {persist}"
    );
    let begin = flat(fn_body(
        include_str!("../dashboard_panes.rs"),
        "pub(crate) fn begin_divider_drag(",
    ));
    assert!(
        begin.contains("self.split_tree_mut(target)")
            && begin.contains("self.persist_split(target)"),
        "the press and the double click's reset both address the named tree: {begin}"
    );
    let render = flat(include_str!("../dashboard_render.rs"));
    assert!(
        render.contains("this.split_tree_mut(drag.tree)")
            && render.contains("this.split_areas_of(drag.tree)"),
        "the move maps onto the dragged tree and its own measured span"
    );
    assert!(
        render.contains(
            "if let Some(drag) = this.split_drag.take() { this.persist_split(drag.tree); }"
        ),
        "the release writes the tree that was dragged"
    );
}

#[test]
fn a_dragged_remote_ratio_comes_back_from_the_file() {
    let dir = tempfile::tempdir().expect("temp home");
    let file = dir.path().join("gui_remote_layout.json");
    let (a, b, _) = ids();
    let mut split = pair(a, b);
    assert!(
        split.tree.drag_divider(&[], 0, 200.0, 1000.0),
        "the root divider of a remote split moves"
    );
    let shares: Vec<f32> = match &split.tree {
        PaneTree::Split { children, .. } => children.iter().map(PaneTree::share).collect(),
        PaneTree::Leaf { .. } => panic!("a pair is a split"),
    };
    assert!(shares[0] > 0.5, "the left pane grew: {shares:?}");
    let mut layouts = SavedRemoteLayouts::default();
    layouts.put(CRAB, split.saved());
    save(&file, &layouts);
    let saved = restorable(&load(&file), CRAB, true).expect("the split comes back");
    let restored = RemoteSplit::restore(CRAB.to_string(), saved, |id| id.to_string());
    assert_eq!(
        restored.tree, split.tree,
        "the dragged ratio survives a restart"
    );
}
