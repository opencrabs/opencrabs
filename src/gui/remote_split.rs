//! A paired crab's conversations in split panes (#3402): the tree, which pane
//! is live, what the others park, and the file that puts them back.
//!
//! A local split leaf holds a session id read from this machine's ledger, so
//! it cannot name a conversation that lives on another crab. A remote split is
//! its own tree, keyed by the crab it belongs to, whose leaves are that crab's
//! session ids: the pane target is `(host_id, host session id)`.
//!
//! Exactly one pane is live. It is drawn from the remote panel's own slot (the
//! transcript, the field, the event stream and the send's follow the single
//! remote view already runs), so a remote pane has no transport of its own.
//! Every other pane parks that same state, keyed by its session, and is drawn
//! by the same painter from what it parked; the caret moving onto it swaps it
//! into the live slot. The payload is generic so this bookkeeping is plain
//! data the tests can drive without a window.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use opencrabs::ui_core::pane_tree::PaneTree;
use opencrabs::ui_core::split::Layout;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::logging;

/// The file's name under the OpenCrabs home, beside `gui_layout.json`. Its own
/// file because the local layout is written on every caret move and divider
/// drag, and a remote tree riding in it would be lost by any write that ran
/// while another crab was on screen.
pub const FILE: &str = "gui_remote_layout.json";

/// The snapshot's version. A file written by another one is discarded.
pub const VERSION: u32 = 1;

/// One crab's split, as the window holds it.
pub(crate) struct RemoteSplit<L> {
    /// The crab every leaf belongs to.
    pub(crate) host_id: String,
    /// The panes, by the crab's own session ids.
    pub(crate) tree: PaneTree,
    /// The pane drawn from the panel's live slot: the one holding the caret.
    pub(crate) live: Uuid,
    /// Every other pane's state, waiting for the caret.
    pub(crate) parked: HashMap<Uuid, L>,
}

/// What a close took out of the split.
pub(crate) enum Closed<L> {
    /// No pane held that session.
    Absent,
    /// A parked pane left; its state is handed back to be dropped.
    Parked(L),
    /// The live pane left: `next` is live now, and `state` is what it parked,
    /// to be installed in the live slot.
    Live { next: Uuid, state: L },
}

impl<L> RemoteSplit<L> {
    /// One pane, the live one: not a split yet.
    pub(crate) fn new(host_id: String, live: Uuid) -> Self {
        Self {
            host_id,
            tree: PaneTree::leaf(live),
            live,
            parked: HashMap::new(),
        }
    }

    /// Whether more than one pane is drawn.
    pub(crate) fn is_split(&self) -> bool {
        self.tree.leaves().len() > 1
    }

    /// Split the live pane along `layout` and put `new` after it, live. The
    /// pane being split parks `outgoing`, the state the live slot held for it.
    /// A session some pane already holds is refused, and `outgoing` comes back
    /// untouched so the caller still owns it.
    pub(crate) fn split_live(&mut self, layout: Layout, new: Uuid, outgoing: L) -> Result<(), L> {
        if self.tree.contains(new) || !self.tree.split(self.live, layout, new) {
            return Err(outgoing);
        }
        self.parked.insert(self.live, outgoing);
        self.live = new;
        Ok(())
    }

    /// Give the caret to the parked pane `to`: its parked state comes out to
    /// be drawn live, and the live pane parks `outgoing`. A live slot holding
    /// nothing (a New still on its way to the host) has nothing to park, so
    /// its pane closes rather than drawing empty. `Err(outgoing)` when `to` is
    /// not a parked pane.
    pub(crate) fn focus(&mut self, to: Uuid, outgoing: Option<L>) -> Result<L, Option<L>> {
        let Some(state) = self.parked.remove(&to) else {
            return Err(outgoing);
        };
        let from = self.live;
        match outgoing {
            Some(outgoing) => {
                self.parked.insert(from, outgoing);
            }
            None => {
                self.tree.close(from);
            }
        }
        self.live = to;
        Ok(state)
    }

    /// Point the live pane at `to`, the way a rail pick moves the local chat
    /// leaf without the tree losing its shape. `false` when a pane already
    /// holds `to`: that pane is focused instead.
    pub(crate) fn rename_live(&mut self, to: Uuid) -> bool {
        if to == self.live || self.tree.contains(to) {
            return false;
        }
        if !self.tree.rename_leaf(self.live, to) {
            return false;
        }
        self.live = to;
        true
    }

    /// Take the pane holding `session` out of the tree.
    pub(crate) fn close(&mut self, session: Uuid) -> Closed<L> {
        if !self.tree.contains(session) || !self.is_split() {
            return Closed::Absent;
        }
        let Some(survivor) = self.tree.close(session) else {
            return Closed::Absent;
        };
        if session != self.live {
            return match self.parked.remove(&session) {
                Some(state) => Closed::Parked(state),
                None => Closed::Absent,
            };
        }
        // The neighbour the tree named takes the slot; a neighbour with no
        // parked state cannot exist, but the first parked pane stands in
        // rather than leaving the slot pointing at nothing.
        let next = if self.parked.contains_key(&survivor) {
            survivor
        } else {
            match self
                .tree
                .leaves()
                .into_iter()
                .find(|id| self.parked.contains_key(id))
            {
                Some(id) => id,
                None => return Closed::Absent,
            }
        };
        let state = self
            .parked
            .remove(&next)
            .expect("the next live pane was checked to be parked");
        self.live = next;
        Closed::Live { next, state }
    }

    /// The parked pane whose state answers `pred`.
    pub(crate) fn find_parked(&self, pred: impl Fn(&L) -> bool) -> Option<Uuid> {
        self.parked
            .iter()
            .find(|(_, state)| pred(state))
            .map(|(id, _)| *id)
    }

    /// What the file keeps of this split, or `None` when it is one pane.
    pub(crate) fn saved(&self) -> Option<SavedRemoteSplit> {
        self.is_split().then(|| SavedRemoteSplit {
            panes: self.tree.clone(),
            focus: Some(self.live),
        })
    }

    /// Rebuild a split from the file: the caret pane is live, every other pane
    /// parks the state `make` builds for it.
    pub(crate) fn restore(
        host_id: String,
        saved: SavedRemoteSplit,
        mut make: impl FnMut(Uuid) -> L,
    ) -> Self {
        let leaves = saved.panes.leaves();
        let live = saved
            .focus
            .filter(|id| leaves.contains(id))
            .or_else(|| leaves.first().copied())
            .unwrap_or_else(Uuid::nil);
        let parked = leaves
            .iter()
            .copied()
            .filter(|id| *id != live)
            .map(|id| (id, make(id)))
            .collect();
        Self {
            host_id,
            tree: saved.panes,
            live,
            parked,
        }
    }
}

/// One crab's split on disk.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedRemoteSplit {
    pub panes: PaneTree,
    /// The pane that held the caret: the live one on the way back.
    #[serde(default)]
    pub focus: Option<Uuid>,
}

/// Every paired crab's split, by the crab's host id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedRemoteLayouts {
    pub version: u32,
    #[serde(default)]
    pub crabs: BTreeMap<String, SavedRemoteSplit>,
}

impl Default for SavedRemoteLayouts {
    fn default() -> Self {
        Self {
            version: VERSION,
            crabs: BTreeMap::new(),
        }
    }
}

impl SavedRemoteLayouts {
    /// Record `host`'s split, or forget it when there is none.
    pub fn put(&mut self, host: &str, split: Option<SavedRemoteSplit>) {
        match split {
            Some(split) => {
                self.crabs.insert(host.to_string(), split);
            }
            None => {
                self.crabs.remove(host);
            }
        }
    }
}

/// Where the window keeps the remote splits.
pub fn path() -> PathBuf {
    opencrabs::config::opencrabs_home().join(FILE)
}

/// Read the remote splits. A missing file is none; a corrupt file or one from
/// another version is none too, and is removed so the next write starts clean.
pub fn load(path: &Path) -> SavedRemoteLayouts {
    let Ok(data) = std::fs::read_to_string(path) else {
        return SavedRemoteLayouts::default();
    };
    match serde_json::from_str::<SavedRemoteLayouts>(&data) {
        Ok(saved) if saved.version == VERSION => saved,
        Ok(saved) => {
            logging::warn(&format!(
                "gui remote layout: version {} is not {VERSION}, dropping it",
                saved.version
            ));
            discard(path);
            SavedRemoteLayouts::default()
        }
        Err(e) => {
            logging::warn(&format!("gui remote layout: unreadable ({e}), dropping it"));
            discard(path);
            SavedRemoteLayouts::default()
        }
    }
}

/// Write the remote splits; none at all is no file.
pub fn save(path: &Path, layouts: &SavedRemoteLayouts) {
    if layouts.crabs.is_empty() {
        discard(path);
        return;
    }
    let Ok(json) = serde_json::to_string_pretty(layouts) else {
        logging::error("gui remote layout: could not serialise the remote splits");
        return;
    };
    if let Err(e) = opencrabs::config::atomic_write(path, &json) {
        logging::warn(&format!("gui remote layout: write failed ({e})"));
    }
}

/// The split to put back for `host`, or `None` when there is nothing safe to
/// put back: the crab is no longer paired, or fewer than two distinct panes
/// were saved. A caret on a pane the tree does not hold falls back to the
/// first pane. A pane whose session the host has since lost is not pruned
/// here: the host's list is a page, not the ledger, and the pane says the
/// read failed in its own notice instead.
pub fn restorable(
    layouts: &SavedRemoteLayouts,
    host: &str,
    paired: bool,
) -> Option<SavedRemoteSplit> {
    if !paired {
        return None;
    }
    let saved = layouts.crabs.get(host)?;
    let leaves = saved.panes.leaves();
    if leaves.len() < 2 || !saved.panes.duplicates().is_empty() {
        return None;
    }
    let focus = saved
        .focus
        .filter(|id| leaves.contains(id))
        .or_else(|| leaves.first().copied());
    Some(SavedRemoteSplit {
        panes: saved.panes.clone(),
        focus,
    })
}

/// Remove the file, treating "it was already gone" as success.
fn discard(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => logging::warn(&format!("gui remote layout: remove failed ({e})")),
    }
}
