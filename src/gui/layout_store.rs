//! The window's own layout, kept so a restart puts the panes back (#2675).
//!
//! The terminal saves its split tree to `layout.json`; the window saves its
//! own to `gui_layout.json`. They are separate files on purpose: a window leaf
//! carries the share a divider drag produced, so one file for both surfaces
//! would let either one corrupt the other. A missing, unreadable or outdated
//! file is not an error: the window opens on the plain chat, exactly as a
//! first run does.
//!
//! The file also holds the frame the window was showing (#3082), because where
//! a user put the window is worth keeping even when the panes are the plain
//! chat, whether the rail was drawn (#3105), because a rail the user closed
//! should stay closed across a restart, and whether the rail's nav cards were
//! folded (#3338), because a folded column should not unfold itself, and the
//! width the reader dragged the single-pane column to, because a column sized
//! by hand should not snap back on a restart. Each can stand alone: a frame, a
//! rail or a fold with no tree loads, a tree with none of them is a file from
//! before those changes and still loads.

use crate::logging;
use opencrabs::ui_core::pane_tree::PaneTree;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// The file's name under the OpenCrabs home, beside the terminal's
/// `layout.json`.
pub const FILE: &str = "gui_layout.json";

/// The snapshot's version. A file written by another one is discarded rather
/// than guessed at: the tree's fields may move between releases, and half a
/// tree draws a wrong window.
pub const VERSION: u32 = 1;

/// What the window writes down: the pane tree, the leaf that held the
/// caret, the leaf that was the window's own chat, the frame it was
/// showing, whether the rail was drawn, whether its nav cards were folded, and
/// the width the single-pane column was dragged to.
/// `focus` is `None` when the chat itself owned it, the same `None` the window
/// uses in memory, and `chat` says which leaf that chat was (#2689).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLayout {
    pub version: u32,
    pub panes: Option<PaneTree>,
    pub focus: Option<Uuid>,
    /// The window's own transcript leaf. Files written before #2689 have no
    /// such key and read as `None`; the boot pick then uses the caret leaf.
    #[serde(default)]
    pub chat: Option<Uuid>,
    /// The frame the window was showing (#3082). Files written before that
    /// have no such key and read as `None`, which opens on the fitted default.
    #[serde(default)]
    pub window: Option<WindowState>,
    /// Whether the rail was drawn (#3105). Files written before that have no
    /// such key and read as `None`, which opens the rail the way a first run
    /// does.
    ///
    /// A closed rail is a real choice, so it is written down: a restart that
    /// reopened it would undo something the user asked for. An open rail is
    /// the default, so it is written too rather than left out, because the
    /// file is one snapshot and a missing key would be read as a file from
    /// before this change.
    #[serde(default)]
    pub rail_open: Option<bool>,
    /// Whether the rail's five nav cards were folded down to just "+ New"
    /// (#3338). Files written before that have no such key and read as
    /// `None`, which opens the cards the way a first run does.
    ///
    /// Folded is the choice, unfolded is the default, so only a fold is worth
    /// writing on its own; but the key is written on every save that has
    /// something else to keep, for the same reason as `rail_open`: the file is
    /// one snapshot, and a missing key would be read as a file from before
    /// this change.
    #[serde(default)]
    pub nav_collapsed: Option<bool>,
    /// Each crab card's fold in the grouped rail (#3411), keyed the way the
    /// window keys it: a paired crab's host id, and the empty key for this
    /// machine's own card. Files written before that have no such key and
    /// read as empty, which leaves every card on its default: this machine
    /// unfolded, a paired crab folded. Only non-default folds are stored, so
    /// the map stays small no matter how many crabs are paired.
    #[serde(default)]
    pub crab_folds: HashMap<String, bool>,
    /// The window's rem size in px (#3553): the zoom the reader left. Files
    /// written before that have no such key and read as `None`, which opens
    /// at the base zoom. Only a non-default zoom is stored, so a reader who
    /// never zoomed writes no extra key.
    #[serde(default)]
    pub rem: Option<f32>,
    /// The width the reader dragged the single-pane column to, in px. `None`
    /// is the measure the pane picks on its own: the default, and what a
    /// first run draws. Files written before that have no such key and read
    /// as `None`. A stored width is clamped into the pane's band when it is
    /// drawn, so one kept from a wider window cannot overflow a narrower one.
    #[serde(default)]
    pub chat_width: Option<f32>,
}

/// The frame the window was showing (#3082): where it sat, how big it was, and
/// whether it was maximized.
///
/// Logical pixels, the same units `Window::bounds` reports and `WindowOptions`
/// takes, so the file round-trips through the one type the platform speaks
/// rather than a physical size that a scale change would misplace.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// Maximized is a state, not a size. The four lengths above are the frame
    /// the window restores to, so un-maximizing does not land on the full
    /// screen.
    #[serde(default)]
    pub maximized: bool,
}

/// Where the window keeps its layout.
pub fn path() -> PathBuf {
    opencrabs::config::opencrabs_home().join(FILE)
}

/// Whether a snapshot holds anything worth restoring. A tree, a frame and a
/// recorded rail are each enough on their own; an empty file is not.
fn holds_something(saved: &SavedLayout) -> bool {
    saved.panes.is_some()
        || saved.window.is_some()
        || saved.rail_open.is_some()
        || saved.nav_collapsed.is_some()
        // The chat alone is worth restoring: a window with one pane writes no
        // tree, and that chat is what the next launch has to open (#3197).
        || saved.chat.is_some()
        // So is a folded crab card (#3411): a restart that unfolded it would
        // undo a choice, the same way reopening a closed rail would.
        || !saved.crab_folds.is_empty()
        // And a non-default zoom (#3553): a restart that snapped back to the
        // base rem would undo the size the reader chose.
        || saved.rem.is_some()
        // And a dragged column width: a restart that snapped back to the
        // default measure would undo a size the reader set by hand.
        || saved.chat_width.is_some()
}

/// Read a snapshot. `None` when the file is absent, corrupt, from another
/// version, or holds neither a tree nor a frame. A file this function refuses
/// is removed, so the next write starts clean instead of reading the same bad
/// bytes every boot.
pub fn load(path: &Path) -> Option<SavedLayout> {
    let data = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<SavedLayout>(&data) {
        Ok(saved) if saved.version != VERSION => {
            logging::warn(&format!(
                "gui layout: version {} is not {VERSION}, starting on the chat",
                saved.version
            ));
            discard(path);
            None
        }
        Ok(saved) if holds_something(&saved) => Some(saved),
        Ok(_) => {
            logging::warn("gui layout: the file holds nothing to restore, starting fresh");
            discard(path);
            None
        }
        Err(e) => {
            logging::warn(&format!(
                "gui layout: unreadable ({e}), starting on the chat"
            ));
            discard(path);
            None
        }
    }
}

/// Write the layout the window is showing. One pane is the plain chat, so no
/// tree is written: no tree means "no custom layout", which is the signal the
/// terminal uses too, and it keeps a first run read-free. The frame is written
/// either way, because where the window sat is worth keeping even when it holds
/// nothing but the chat (#3082), and so is a closed rail (#3105), because a
/// restart that reopened it would undo a choice the user made. A file with no
/// tree, no frame, an open rail and an unfolded column holds nothing worth
/// keeping, so it is removed instead.
// One parameter per thing the layout remembers, the window's own fields in
// the window's own order; the crab cards' folds (#3411) are the eighth and
// the zoom's rem (#3553) the ninth and the column's width the tenth.
#[allow(clippy::too_many_arguments)]
pub fn save(
    path: &Path,
    panes: Option<&PaneTree>,
    focus: Option<Uuid>,
    chat: Option<Uuid>,
    window: Option<WindowState>,
    rail_open: bool,
    nav_collapsed: bool,
    crab_folds: &HashMap<String, bool>,
    rem: Option<f32>,
    chat_width: Option<f32>,
) {
    let split = panes.is_some_and(|tree| tree.leaves().len() > 1);
    // A file that names the chat is worth keeping even with no tree, no frame
    // and an open rail: the chat is what the next launch opens (#3197). A
    // non-default crab fold is too (#3411), and a non-default zoom (#3553).
    if !split
        && window.is_none()
        && rail_open
        && !nav_collapsed
        && chat.is_none()
        && crab_folds.is_empty()
        && rem.is_none()
        && chat_width.is_none()
    {
        discard(path);
        return;
    }
    let saved = SavedLayout {
        version: VERSION,
        panes: if split { panes.cloned() } else { None },
        focus,
        chat,
        window,
        rail_open: Some(rail_open),
        nav_collapsed: Some(nav_collapsed),
        crab_folds: crab_folds.clone(),
        rem,
        chat_width,
    };
    let Ok(json) = serde_json::to_string_pretty(&saved) else {
        logging::error("gui layout: could not serialise the pane tree");
        return;
    };
    // One rename lands the file whole or not at all. A kill mid-write left
    // a truncated snapshot behind, and the next boot discarded it, taking
    // the pane tree with it: every restart after a killed desktop then
    // opened plain, on whatever surface spoke last (#3305).
    if let Err(e) = opencrabs::config::atomic_write(path, &json) {
        logging::warn(&format!("gui layout: write failed ({e})"));
    }
}

/// The conversation a launch opens so the saved tree can come back (#2689).
/// The chat leaf first: the window's own transcript has to exist before the
/// tree can agree with it. Then the caret leaf, for files written before the
/// chat was recorded. Then the first leaf the ledger still holds. `None` when
/// no leaf survives, and the launch falls back to its normal pick.
///
/// A window with no split writes no tree (#2675): one pane is the plain chat.
/// The chat field is written on every switch either way, so it still names the
/// conversation the window was showing, and returning early on the missing
/// tree is what sent every single-pane restart to the shared pointer (#3197).
pub fn boot_session(saved: &SavedLayout, known: &HashSet<Uuid>) -> Option<Uuid> {
    let Some(tree) = saved.panes.as_ref() else {
        return [saved.chat, saved.focus]
            .into_iter()
            .flatten()
            .find(|id| known.contains(id));
    };
    let leaves = tree.leaves();
    for id in [saved.chat, saved.focus].into_iter().flatten() {
        if leaves.contains(&id) && known.contains(&id) {
            return Some(id);
        }
    }
    leaves.into_iter().find(|id| known.contains(id))
}

/// The rem the first frame paints at (#3553): the saved zoom clamped to the
/// theme's band, or the base when nothing was saved. The zoom chord already
/// clamps what it writes, but a hand-edited or stale snapshot can carry a rem
/// outside the band; clamping here keeps the first frame readable instead of
/// microscopic or oversized.
pub fn boot_rem(saved: Option<f32>) -> f32 {
    let base = crate::theme::BASE_REM;
    saved
        .map(|rem| rem.clamp(base * crate::theme::ZOOM_MIN, base * crate::theme::ZOOM_MAX))
        .unwrap_or(base)
}

/// The tree with the leaves the ledger no longer holds taken out. `None` when
/// fewer than two panes survive: one pane is not a split, and showing the
/// survivor is the plain chat's job, not the tree's.
pub fn prune(mut tree: PaneTree, known: &HashSet<Uuid>) -> Option<PaneTree> {
    let gone: Vec<Uuid> = tree
        .leaves()
        .into_iter()
        .filter(|id| !known.contains(id))
        .collect();
    for session in gone {
        tree.close(session);
    }
    (tree.leaves().len() > 1).then_some(tree)
}

/// Remove the file, treating "it was already gone" as success.
fn discard(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => logging::warn(&format!("gui layout: remove failed ({e})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencrabs::ui_core::pane_tree::DropHalf;
    use opencrabs::ui_core::split::Layout;

    /// Two leaves side by side.
    fn split_tree(left: Uuid, right: Uuid) -> PaneTree {
        let mut tree = PaneTree::leaf(left);
        assert!(tree.split(left, Layout::Side, right), "split the leaf");
        tree
    }

    #[test]
    fn a_saved_split_comes_back_with_its_shares_and_its_caret() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let mut tree = split_tree(left, right);
        assert!(tree.drag_divider(&[], 0, 80.0, 800.0), "drag the divider");
        save(
            &file,
            Some(&tree),
            Some(right),
            Some(left),
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );

        let saved = load(&file).expect("a saved layout reads back");
        assert_eq!(saved.version, VERSION);
        assert_eq!(saved.focus, Some(right), "the caret comes back");
        let restored = saved.panes.expect("the tree");
        assert_eq!(restored.leaves(), vec![left, right], "same draw order");
        // The drag moved the first pane off even: a restart must not snap the
        // panes back to 50/50.
        assert_ne!(restored.leaf_width_share(left), Some(0.5));
    }

    /// A moved pane survives a restart: the tree the move produced, with
    /// its shares, is the tree that loads back (#2683).
    #[test]
    fn a_moved_pane_survives_a_save_and_load_round_trip() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut tree = PaneTree::leaf(a);
        assert!(tree.split(a, Layout::Side, b), "split the leaf");
        assert!(tree.split(b, Layout::Stack, c), "split the second pane");
        assert!(
            tree.move_leaf(
                c,
                a,
                DropHalf {
                    layout: Layout::Side,
                    after: false,
                }
            ),
            "move c beside a"
        );
        let moved_leaves = tree.leaves();
        let moved_shares: Vec<Option<f32>> = moved_leaves
            .iter()
            .map(|session| tree.leaf_width_share(*session))
            .collect();
        save(
            &file,
            Some(&tree),
            Some(a),
            Some(a),
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );

        let saved = load(&file).expect("a saved layout reads back");
        let restored = saved.panes.expect("the tree");
        assert_eq!(restored.leaves(), moved_leaves, "the move comes back");
        let round_shares: Vec<Option<f32>> = moved_leaves
            .iter()
            .map(|session| restored.leaf_width_share(*session))
            .collect();
        assert_eq!(round_shares, moved_shares, "the shares come back");
        assert!(restored.duplicates().is_empty(), "no session twice");
    }

    /// A custom share inside a nested split loads back unchanged: the
    /// snapshot keeps the whole tree's numbers, not just the root pair
    /// (#2684).
    #[test]
    fn a_nested_custom_share_survives_a_save_and_load_round_trip() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut tree = PaneTree::leaf(a);
        assert!(tree.split(a, Layout::Side, b), "split the leaf");
        assert!(tree.split(b, Layout::Stack, c), "split the second pane");
        // The nested pair holds half of 2400px, so 120px of travel moves it
        // off even without touching the floor.
        assert!(tree.drag_divider(&[1], 0, 120.0, 2400.0), "drag the pair");
        let nested_before = tree.leaf_width_share(b);
        assert_ne!(nested_before, Some(0.25), "the drag moved the share");
        save(
            &file,
            Some(&tree),
            Some(b),
            Some(a),
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );

        let saved = load(&file).expect("a saved layout reads back");
        let restored = saved.panes.expect("the tree");
        assert_eq!(restored.leaves(), vec![a, b, c], "same draw order");
        assert_eq!(
            restored.leaf_width_share(b),
            nested_before,
            "the nested share comes back unchanged"
        );
    }

    #[test]
    fn one_pane_is_not_a_layout_and_leaves_no_file() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        save(
            &file,
            Some(&split_tree(left, right)),
            None,
            Some(left),
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        assert!(file.exists(), "a split writes the file");
        save(
            &file,
            Some(&PaneTree::leaf(left)),
            None,
            Some(left),
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        assert!(
            file.exists(),
            "one pane writes no tree, but the chat it was showing is kept (#3197)"
        );
        let saved = load(&file).expect("the file reads back");
        assert!(saved.panes.is_none(), "no tree for a single pane");
        assert_eq!(saved.chat, Some(left), "the conversation survives");
        save(
            &file,
            None,
            None,
            None,
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        assert!(
            !file.exists(),
            "nothing to restore at all: no tree, no chat, no frame, rail open"
        );
    }

    #[test]
    fn a_corrupt_file_is_discarded_instead_of_guessed_at() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        std::fs::write(&file, "{ not a layout").expect("write the bad file");
        assert!(load(&file).is_none());
        assert!(
            !file.exists(),
            "the bad bytes are gone, not read every boot"
        );
    }

    #[test]
    fn a_snapshot_from_another_version_is_discarded() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let saved = SavedLayout {
            version: VERSION + 1,
            panes: Some(split_tree(left, right)),
            focus: None,
            chat: None,
            window: None,
            rail_open: None,
            nav_collapsed: None,
            crab_folds: Default::default(),
            rem: None,
            chat_width: None,
        };
        std::fs::write(&file, serde_json::to_string(&saved).expect("json")).expect("write");
        assert!(load(&file).is_none());
        assert!(!file.exists());
    }

    /// A non-default zoom comes back after a restart (#3553). The rem is a
    /// choice like a closed rail: worth a file on its own, with no tree and no
    /// frame beside it, so a reader who zoomed does not open at the base size.
    #[test]
    fn a_non_default_zoom_survives_a_restart() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        save(
            &file,
            None,
            None,
            None,
            None,
            true,
            false,
            &HashMap::new(),
            Some(20.0),
            None,
        );
        let loaded = load(&file).expect("the zoom alone is worth restoring");
        assert_eq!(
            loaded.rem,
            Some(20.0),
            "the zoom the reader left comes back"
        );
    }

    /// The base zoom is the default, not a stored choice (#3553): a reader who
    /// never zoomed writes no rem key, and a file from before the key still
    /// loads at the base size.
    #[test]
    fn the_base_zoom_writes_no_rem_key() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let frame = WindowState {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
            maximized: false,
        };
        save(
            &file,
            None,
            None,
            None,
            Some(frame),
            true,
            false,
            &HashMap::new(),
            None,
            None,
        );
        let loaded = load(&file).expect("the frame is worth restoring");
        assert_eq!(
            loaded.rem, None,
            "the base zoom is the default, not a choice"
        );
    }

    /// A dragged column width comes back after a restart: it is a choice like
    /// a closed rail, worth a file on its own, with no tree and no frame
    /// beside it.
    #[test]
    fn a_dragged_column_width_survives_a_restart() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        save(
            &file,
            None,
            None,
            None,
            None,
            true,
            false,
            &HashMap::new(),
            None,
            Some(900.0),
        );
        let loaded = load(&file).expect("the width alone is worth restoring");
        assert_eq!(
            loaded.chat_width,
            Some(900.0),
            "the width the reader dragged to comes back"
        );
        let json = std::fs::read_to_string(&file).expect("the file reads back");
        assert!(json.contains("\"chat_width\": 900.0"), "the key is written");
    }

    /// The default measure is not a stored choice: a reader who never dragged
    /// the column has no key, and a file from before the key still loads.
    #[test]
    fn a_file_from_before_the_width_key_loads_at_the_default_measure() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let json = serde_json::json!({
            "version": VERSION,
            "panes": serde_json::Value::Null,
            "focus": serde_json::Value::Null,
            "window": {"x": 0.0, "y": 0.0, "width": 800.0, "height": 600.0},
        });
        std::fs::write(&file, json.to_string()).expect("write the old file");
        let saved = load(&file).expect("a file from before the key reads back");
        assert_eq!(
            saved.chat_width, None,
            "no key reads as the default measure"
        );
        assert!(saved.window.is_some(), "the rest of the file is intact");
    }

    #[test]
    fn boot_rem_passes_an_in_band_zoom_through() {
        assert_eq!(boot_rem(Some(20.0)), 20.0, "a zoom the chord wrote is kept");
    }

    #[test]
    fn boot_rem_clamps_a_snapshot_outside_the_band() {
        let base = crate::theme::BASE_REM;
        assert_eq!(
            boot_rem(Some(0.1)),
            base * crate::theme::ZOOM_MIN,
            "a microscopic rem clamps up to the floor"
        );
        assert_eq!(
            boot_rem(Some(999.0)),
            base * crate::theme::ZOOM_MAX,
            "an oversized rem clamps down to the ceiling"
        );
    }

    #[test]
    fn boot_rem_opens_at_the_base_when_nothing_was_saved() {
        assert_eq!(boot_rem(None), crate::theme::BASE_REM);
    }

    #[test]
    fn a_pane_whose_session_is_gone_is_dropped_from_the_tree() {
        let (left, middle, right) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut tree = split_tree(left, middle);
        assert!(tree.split(middle, Layout::Stack, right), "nested split");
        let known: HashSet<Uuid> = [left, right].into_iter().collect();
        let pruned = prune(tree, &known).expect("two panes survive");
        assert_eq!(pruned.leaves(), vec![left, right]);
    }

    #[test]
    fn a_tree_below_two_survivors_is_no_split_at_all() {
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let known: HashSet<Uuid> = [left].into_iter().collect();
        assert!(
            prune(split_tree(left, right), &known).is_none(),
            "one survivor means the plain chat, not a one-pane split"
        );
    }

    #[test]
    fn boot_opens_the_saved_chat_leaf_even_when_the_caret_is_elsewhere() {
        // #2689: last_session drifts to whatever surface spoke last, so the
        // boot pick is rarely one of the panes. The layout names its own chat.
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let saved = SavedLayout {
            version: VERSION,
            panes: Some(split_tree(left, right)),
            focus: Some(right),
            chat: Some(left),
            window: None,
            rail_open: None,
            nav_collapsed: None,
            crab_folds: Default::default(),
            rem: None,
            chat_width: None,
        };
        let known: HashSet<Uuid> = [left, right].into_iter().collect();
        assert_eq!(boot_session(&saved, &known), Some(left));
    }

    #[test]
    fn boot_falls_back_to_the_caret_leaf_when_the_chat_is_gone() {
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let saved = SavedLayout {
            version: VERSION,
            panes: Some(split_tree(left, right)),
            focus: Some(right),
            chat: Some(left),
            window: None,
            rail_open: None,
            nav_collapsed: None,
            crab_folds: Default::default(),
            rem: None,
            chat_width: None,
        };
        let known: HashSet<Uuid> = [right].into_iter().collect();
        assert_eq!(boot_session(&saved, &known), Some(right));
    }

    #[test]
    fn boot_falls_back_to_the_first_leaf_the_ledger_still_holds() {
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let saved = SavedLayout {
            version: VERSION,
            panes: Some(split_tree(left, right)),
            focus: None,
            chat: None,
            window: None,
            rail_open: None,
            nav_collapsed: None,
            crab_folds: Default::default(),
            rem: None,
            chat_width: None,
        };
        let known: HashSet<Uuid> = [right].into_iter().collect();
        assert_eq!(boot_session(&saved, &known), Some(right));
    }

    #[test]
    fn boot_with_no_surviving_leaf_leaves_the_pick_to_the_launch() {
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let saved = SavedLayout {
            version: VERSION,
            panes: Some(split_tree(left, right)),
            focus: Some(right),
            chat: Some(left),
            window: None,
            rail_open: None,
            nav_collapsed: None,
            crab_folds: Default::default(),
            rem: None,
            chat_width: None,
        };
        assert_eq!(boot_session(&saved, &HashSet::new()), None);
    }

    #[test]
    fn an_old_file_without_the_chat_field_still_loads() {
        // Files written before #2689 have no chat key; they must not be
        // discarded as unreadable.
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let json = serde_json::json!({
            "version": VERSION,
            "panes": split_tree(left, right),
            "focus": serde_json::Value::Null,
        });
        std::fs::write(&file, json.to_string()).expect("write the old file");
        let saved = load(&file).expect("an old file reads back");
        assert_eq!(saved.chat, None);
        let known: HashSet<Uuid> = [left, right].into_iter().collect();
        assert_eq!(boot_session(&saved, &known), Some(left));
    }

    #[test]
    fn the_chat_leaf_survives_a_save_and_load_round_trip() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        save(
            &file,
            Some(&split_tree(left, right)),
            Some(right),
            Some(left),
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        let saved = load(&file).expect("the layout reads back");
        assert_eq!(saved.chat, Some(left), "the chat leaf comes back");
    }

    /// Where the window sat comes back, so a restart does not re-centre a frame
    /// the user placed by hand (#3082).
    #[test]
    fn the_frame_survives_a_save_and_load_round_trip() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let frame = WindowState {
            x: -1450.0,
            y: 40.0,
            width: 1200.0,
            height: 800.0,
            maximized: false,
        };
        save(
            &file,
            None,
            None,
            None,
            Some(frame),
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        let saved = load(&file).expect("a frame on its own is worth reading");
        assert_eq!(saved.window, Some(frame));
        assert_eq!(saved.panes, None, "no tree means the plain chat");
    }

    /// A file that holds only the frame is a real file, not a corrupt one: the
    /// window writes it the first time it settles, before any split exists.
    #[test]
    fn a_file_that_holds_only_a_frame_loads() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let json = serde_json::json!({
            "version": VERSION,
            "panes": serde_json::Value::Null,
            "focus": serde_json::Value::Null,
            "window": { "x": 10.0, "y": 20.0, "width": 900.0, "height": 700.0 },
        });
        std::fs::write(&file, json.to_string()).expect("write the frame file");
        let saved = load(&file).expect("the frame reads back");
        assert_eq!(
            saved.window,
            Some(WindowState {
                x: 10.0,
                y: 20.0,
                width: 900.0,
                height: 700.0,
                maximized: false,
            }),
            "a frame without the maximize key is a windowed frame"
        );
        assert!(file.exists(), "a readable file is left alone");
    }

    /// A file from before #3082 has no frame key and must still load its tree.
    #[test]
    fn an_old_file_without_a_frame_still_loads() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let json = serde_json::json!({
            "version": VERSION,
            "panes": split_tree(left, right),
            "focus": serde_json::Value::Null,
            "chat": serde_json::Value::Null,
        });
        std::fs::write(&file, json.to_string()).expect("write the old file");
        let saved = load(&file).expect("an old file reads back");
        assert_eq!(saved.window, None, "no frame means the fitted default");
        assert_eq!(saved.panes.expect("the tree").leaves(), vec![left, right]);
    }

    /// Nothing to say means no file: no tree and no frame is the first run.
    #[test]
    fn no_tree_and_no_frame_leaves_no_file() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        save(
            &file,
            Some(&split_tree(left, right)),
            None,
            Some(left),
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        assert!(file.exists(), "a split writes the file");
        save(
            &file,
            None,
            None,
            None,
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        assert!(!file.exists(), "nothing to remember removes it");
    }

    /// A closed rail comes back closed (#3105). The tree and the frame are not
    /// the only things a restart has to respect: putting the sidebar away is a
    /// choice, and reopening it on every launch undoes that choice.
    #[test]
    fn a_closed_rail_survives_a_save_and_load_round_trip() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        save(
            &file,
            None,
            None,
            None,
            None,
            false,
            false,
            &Default::default(),
            None,
            None,
        );
        let saved = load(&file).expect("a closed rail on its own is worth reading");
        assert_eq!(saved.rail_open, Some(false), "the rail comes back closed");
        assert_eq!(saved.panes, None, "no tree still means the plain chat");
    }

    /// An open rail is the default, so on its own it writes nothing: a first
    /// run stays read-free, the same way a plain chat does.
    #[test]
    fn an_open_rail_on_its_own_leaves_no_file() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        save(
            &file,
            None,
            None,
            None,
            None,
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        assert!(!file.exists(), "the default rail is not worth a file");
    }

    /// A file written before #3105 has no rail key and must still load its
    /// tree: the missing key reads as "the rail opens", which is what those
    /// launches did.
    #[test]
    fn an_old_file_without_a_rail_key_still_loads() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let json = serde_json::json!({
            "version": VERSION,
            "panes": split_tree(left, right),
            "focus": serde_json::Value::Null,
            "chat": serde_json::Value::Null,
        });
        std::fs::write(&file, json.to_string()).expect("write the old file");
        let saved = load(&file).expect("a tree from before the rail key still loads");
        assert_eq!(saved.rail_open, None, "no key means no recorded choice");
        assert!(saved.panes.is_some(), "the tree comes back");
    }
    /// A folded rail column comes back folded (#3338). The five nav cards are
    /// one click away from gone, and a restart that unfolded them would undo a
    /// choice the user made, the same way reopening a closed rail would.
    #[test]
    fn a_folded_rail_column_survives_a_save_and_load_round_trip() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        save(
            &file,
            None,
            None,
            None,
            None,
            true,
            true,
            &Default::default(),
            None,
            None,
        );
        let saved = load(&file).expect("a folded column on its own is worth reading");
        assert_eq!(
            saved.nav_collapsed,
            Some(true),
            "the column comes back folded"
        );
        assert_eq!(saved.rail_open, Some(true), "and the rail is still drawn");
    }

    /// An unfolded column is the default, so it is written only beside
    /// something else worth keeping: the file is one snapshot and a missing key
    /// would read as a file from before the fold existed.
    #[test]
    fn an_unfolded_column_is_written_alongside_the_frame() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let frame = WindowState {
            x: 20.0,
            y: 30.0,
            width: 1000.0,
            height: 700.0,
            maximized: false,
        };
        save(
            &file,
            None,
            None,
            None,
            Some(frame),
            true,
            false,
            &Default::default(),
            None,
            None,
        );
        let saved = load(&file).expect("the frame keeps the file alive");
        assert_eq!(
            saved.nav_collapsed,
            Some(false),
            "the open column is recorded, not left to a default"
        );
    }

    /// A file written before #3338 has no nav key and must still load its
    /// tree: the missing key reads as "the cards are open", which is what those
    /// launches showed.
    #[test]
    fn an_old_file_without_a_nav_key_still_loads() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let (left, right) = (Uuid::new_v4(), Uuid::new_v4());
        let json = serde_json::json!({
            "version": VERSION,
            "panes": split_tree(left, right),
            "focus": serde_json::Value::Null,
            "chat": serde_json::Value::Null,
        });
        std::fs::write(&file, json.to_string()).expect("write the old file");
        let saved = load(&file).expect("a tree from before the fold key still loads");
        assert_eq!(saved.nav_collapsed, None, "no key means no recorded fold");
        assert!(saved.panes.is_some(), "the tree comes back");
    }

    /// A folded crab card comes back folded (#3411). The folds are a choice,
    /// like a closed rail: a restart that unfolded every card would undo what
    /// the reader asked for. They are worth a file on their own, with no tree
    /// and no frame beside them.
    #[test]
    fn a_folded_crab_card_survives_a_save_and_load_round_trip() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let folds = HashMap::from([(String::new(), true), ("travel-mac".to_string(), false)]);
        save(
            &file, None, None, None, None, true, false, &folds, None, None,
        );
        let saved = load(&file).expect("the folds alone are worth reading");
        assert_eq!(saved.crab_folds, folds, "each card's fold comes back");
        assert_eq!(saved.rail_open, Some(true), "and the rail is still drawn");
    }

    /// Every card on its default is not worth a file: a first run stays
    /// read-free, and a reader who never folded a card leaves no trace.
    #[test]
    fn default_crab_folds_leave_no_file() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        save(
            &file,
            None,
            None,
            None,
            None,
            true,
            false,
            &HashMap::new(),
            None,
            None,
        );
        assert!(!file.exists(), "nothing to remember removes it");
    }

    /// A file written before #3411 has no crab_folds key and must still load:
    /// the missing key reads as every card's default, which is what those
    /// launches showed.
    #[test]
    fn an_old_file_without_crab_folds_still_loads() {
        let dir = tempfile::tempdir().expect("temp home");
        let file = dir.path().join("gui_layout.json");
        let json = serde_json::json!({
            "version": VERSION,
            "panes": serde_json::Value::Null,
            "focus": serde_json::Value::Null,
            "window": { "x": 10.0, "y": 20.0, "width": 900.0, "height": 700.0 },
        });
        std::fs::write(&file, json.to_string()).expect("write the old file");
        let saved = load(&file).expect("a frame from before the cards still loads");
        assert!(
            saved.crab_folds.is_empty(),
            "no key means every card takes its default"
        );
        assert!(saved.window.is_some(), "the frame still comes back");
    }
}
