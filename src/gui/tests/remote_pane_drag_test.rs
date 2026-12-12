//! A paired crab's split panes are picked up and dropped like local ones
//! (#3416, #3417).
//!
//! A local pane is lifted by its header grip (`PaneDrag`, #2683) and lands on
//! the half of the pane under the pointer. A remote leaf is handed to
//! `pane_element` already drawn (`PanesCtx.leaves`), so it skipped `leaf_box`
//! and with it the grip and the drop target: nothing on a remote pane could be
//! grabbed, and the drop handler only ever moved `self.panes`, the local tree.
//! The remote panes now carry the same grip and the same drop target, and the
//! drop names the tree it moves, the way a divider drag does (#3407). The paint
//! is pinned as text, because the window has no headless harness.

use crate::remote_split::RemoteSplit;
use opencrabs::ui_core::pane_tree::{DropHalf, PaneTree};
use opencrabs::ui_core::split::Layout;
use uuid::Uuid;

const PANE_VIEW: &str = include_str!("../pane_view.rs");
const PANE_CHROME: &str = include_str!("../pane_chrome.rs");
const PANES: &str = include_str!("../dashboard_panes.rs");
const REMOTE_SPLIT: &str = include_str!("../dashboard_remote_split.rs");
const INSTANCES: &str = include_str!("../dashboard_instances.rs");
const PANEL: &str = include_str!("../remote_panel.rs");

/// The text of the item that starts at `signature`, up to the next item.
fn fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let start = source
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is not in the source"));
    let rest = source.get(start..).expect("find lands on a char boundary");
    let end = [
        "\n    fn ",
        "\n    pub(crate) fn ",
        "\n    pub fn ",
        "\nfn ",
        "\npub(crate) fn ",
        "\npub fn ",
    ]
    .iter()
    .filter_map(|marker| rest.get(1..)?.find(marker))
    .min()
    .map(|i| i + 1)
    .unwrap_or(rest.len());
    rest.get(..end).expect("a marker starts on a char boundary")
}

/// Source with every run of whitespace folded to one space, so a `rustfmt`
/// reflow reads the same as the line it wrapped.
fn flat(src: &str) -> String {
    src.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_drop_moves_the_tree_it_names() {
    // The drop used to be `this.panes.as_mut()...move_leaf(..)` inside the
    // local leaf's listener, so a remote pane had no tree to land in. One
    // door now, addressed by tree, like `begin_divider_drag`.
    let drop = flat(fn_body(PANES, "pub(crate) fn drop_pane("));
    assert!(
        drop.contains("target: SplitTree,"),
        "the drop names the tree it moves: {drop}"
    );
    assert!(
        drop.contains("self.split_tree_mut(target)")
            && drop.contains("tree.move_leaf(from, onto, half)"),
        "the move lands on the named tree: {drop}"
    );
    assert!(
        drop.contains("self.persist_split(target);"),
        "and is written to that tree's file: {drop}"
    );
    assert!(
        !PANE_VIEW.contains(".move_leaf("),
        "no pane listener moves a tree of its own any more"
    );
}

#[test]
fn local_and_remote_panes_share_one_drop_target() {
    let target = flat(fn_body(PANE_VIEW, "pub(crate) fn pane_drop_target("));
    assert!(
        target.contains(".on_drag_move::<PaneDrag>(") && target.contains(".on_drop::<PaneDrag>("),
        "the drop target is the local one, band and release: {target}"
    );
    assert!(
        target.contains("this.drop_pane(tree, from, session, cx)"),
        "its release goes through the tree-addressed door: {target}"
    );
    let leaf = flat(fn_body(PANE_VIEW, "pub(crate) fn leaf_box("));
    assert!(
        leaf.contains("pane_drop_target(") && leaf.contains("SplitTree::Local"),
        "a local pane is that drop target on the local tree: {leaf}"
    );
    let remote = flat(fn_body(REMOTE_SPLIT, "fn remote_pane_leaf("));
    assert!(
        remote.contains("pane_drop_target(") && remote.contains("SplitTree::Remote"),
        "a remote pane is the same drop target on the remote tree: {remote}"
    );
    assert!(
        remote.contains("drop_indicator(half)"),
        "a remote pane shows the landing band a local one shows: {remote}"
    );
}

#[test]
fn a_remote_pane_is_lifted_by_the_local_grip() {
    // The grip is one function: the local header and the remote banner both
    // wear it, so the two cannot drift in how a pane is picked up.
    let grip = flat(fn_body(PANE_CHROME, "pub(crate) fn pane_grip("));
    assert!(
        grip.contains(".on_drag(") && grip.contains("PaneDrag { session }"),
        "the grip starts a pane drag: {grip}"
    );
    let header = flat(fn_body(PANE_CHROME, "pub(crate) fn pane_header("));
    assert!(
        header.contains("pane_grip(d, session,"),
        "the local header wears the grip: {header}"
    );
    assert!(
        PANEL.contains("pub(crate) grip: Option<uuid::Uuid>,"),
        "the remote frame says which pane its banner lifts"
    );
    let view = flat(fn_body(PANEL, "pub(crate) fn view("));
    assert!(
        view.contains("pane_grip(d, session,"),
        "the remote banner wears the same grip: {view}"
    );
    let leaf = flat(fn_body(INSTANCES, "pub(crate) fn remote_leaf_element("));
    assert!(
        leaf.contains("grip: pane,"),
        "only a pane of a split is lifted; the single view has nothing to move: {leaf}"
    );
}

#[test]
fn a_moved_remote_pane_keeps_every_parked_state() {
    // A drop rearranges the tree and nothing else: the same sessions stay,
    // so the live pane and every parked one still have a leaf to draw in.
    let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut split = RemoteSplit::new("crab".to_string(), a);
    assert!(split.split_live(Layout::Side, b, "a".to_string()).is_ok());
    assert!(split.split_live(Layout::Side, c, "b".to_string()).is_ok());
    let below = DropHalf {
        layout: Layout::Stack,
        after: true,
    };
    assert!(
        split.tree.move_leaf(a, c, below),
        "a remote pane drops onto another"
    );
    let mut leaves = split.tree.leaves();
    leaves.sort();
    let mut expected = vec![a, b, c];
    expected.sort();
    assert_eq!(leaves, expected, "the move keeps every pane");
    assert_eq!(split.live, c, "the live pane is unchanged");
    assert!(
        split.parked.contains_key(&a) && split.parked.contains_key(&b),
        "every parked pane still has its state"
    );
    let saved = split.saved().expect("still a split");
    assert_eq!(
        saved.panes, split.tree,
        "the arrangement is what the file keeps"
    );
    assert!(matches!(split.tree, PaneTree::Split { .. }));
}
