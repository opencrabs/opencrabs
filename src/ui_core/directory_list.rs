//! The directory listing behind `/cd`, owned by the shared core (#3312).
//!
//! The function used to live in `src/gui/overlays.rs`, where only the window
//! could reach it. A paired peer needs the same listing from the HOST, because
//! a folder is a fact of the machine that has it: the window used to seed its
//! picker with this box's directories while showing a crab on another one, and
//! picked a path that did not exist over there. So the listing moves here,
//! where the A2A handler can call it too, and the window's `cd_entries_for`
//! becomes a thin reader of the same answer. One function, both surfaces: a
//! peer cannot be shown a tree the host's own picker would not build.
//!
//! Nothing in here is remote-aware. The wire is `src/a2a/handler/cwd.rs`; this
//! is only the filesystem question, asked once.

use std::path::{Path, PathBuf};

/// One readable directory: what it resolved to, whether a parent can be
/// climbed to, and its subdirectories in the order a picker paints them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectoryListing {
    /// The directory as the machine sees it, after `~` and `..` are settled.
    pub dir: PathBuf,
    /// True when there is a level above `dir` to climb to. The picker paints
    /// a `..` row from this rather than from a path suffix, so a peer never
    /// has to guess how the host spells its own parent.
    pub parent: bool,
    /// `(name, path)` of every subdirectory, sorted by name.
    pub entries: Vec<(String, PathBuf)>,
}

/// List `dir`'s subdirectories, dotfile directories hidden until asked.
///
/// `None` means the machine cannot answer for that path: it is absent, it is a
/// file, or it is not readable. Both surfaces need that distinction rather
/// than an empty list, because an empty list is also what a genuine directory
/// with no subdirectories looks like, and a reader that cannot tell them apart
/// tells the human "no subdirectories" when the truth is "no permission".
///
/// `show_hidden` only affects the entries, never the answer itself: an
/// unreadable path stays unreadable with the toggle flipped.
pub fn list_directories(dir: &Path, show_hidden: bool) -> Option<DirectoryListing> {
    if !dir.is_dir() {
        return None;
    }
    let parent = dir.parent().is_some();
    let mut entries = Vec::new();
    if let Ok(read) = std::fs::read_dir(dir) {
        for entry in read.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') && !show_hidden {
                continue;
            }
            entries.push((name.to_string(), path));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Some(DirectoryListing {
        dir: dir.to_path_buf(),
        parent,
        entries,
    })
}

/// The same listing in the shape the wire carries: absolute paths as strings.
///
/// A path is only ever a string on the wire, and the receiving side may run a
/// different OS than the one that read the directory. The host joins with the
/// separator it uses, and the peer keeps what it is given as text, so a Linux
/// path read by a Windows window still names the same directory.
pub fn listing_json(listing: &DirectoryListing) -> serde_json::Value {
    serde_json::json!({
        "dir": listing.dir.to_string_lossy(),
        "parent": listing.parent,
        "entries": listing
            .entries
            .iter()
            .map(|(name, path)| serde_json::json!({
                "name": name,
                "path": path.to_string_lossy(),
            }))
            .collect::<Vec<_>>(),
    })
}
