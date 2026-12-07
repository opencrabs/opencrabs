//! Where a topic's custom image lives, and what a stored value is allowed to
//! name (#2790, #3315).
//!
//! The rail stores an icon as a plain string: an emoji, a `topic:` mark, or
//! `img:<filename>` for a picture the human picked. That last form names a
//! file, and two different processes resolve it: the window that paints the
//! row, and a host answering `session/topics` for a peer's window. Both must
//! mean exactly the same path and obey exactly the same refusal, or a value
//! that is safe to paint locally becomes a way to read a host's disk over the
//! wire. So the rule lives here once, in the library both sides link, rather
//! than twice in two crates.
//!
//! Before this, `src/a2a/handler/sessions.rs` carried its own copy of the
//! prefix and the size cap with a comment admitting the two had to be changed
//! together. A comment is not a gate (Prumo: a rule with no mechanical check
//! is a rule that drifts), so the copies are gone and the handler calls
//! [`stored_image_path`] like the window does.

use std::path::{Path, PathBuf};

/// The prefix a custom image icon writes in front of its stored filename
/// (#2790). The file itself lives under `gui-icons/` in the OpenCrabs home;
/// only a bare filename is ever stored, so a value can never name a path
/// outside the store.
pub const IMG_PREFIX: &str = "img:";

/// The stored value for a custom image filename, e.g. `img:<uuid>.png`.
pub fn img_store_name(filename: &str) -> String {
    format!("{IMG_PREFIX}{filename}")
}

/// The directory custom icon images live in: `gui-icons/` under the
/// OpenCrabs home of the process doing the reading. On a paired window that
/// is the window's home; on a host serving `session/topics` it is the host's.
pub fn image_store_dir() -> PathBuf {
    crate::config::opencrabs_home().join("gui-icons")
}

/// Resolve a stored `img:` value to its file path, or `None` when the value
/// is not an image reference or names anything but a bare filename. Path
/// separators and `..` are refused, so a stored value can never escape the
/// store (#2790).
///
/// The same refusal is what makes it safe for a host to read the file on a
/// peer's behalf: the database row is attacker-adjacent text, and only a bare
/// name under the store is ever opened.
pub fn stored_image_path(stored: &str) -> Option<PathBuf> {
    let name = stored.strip_prefix(IMG_PREFIX)?;
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return None;
    }
    Some(image_store_dir().join(name))
}

/// The extensions GPUI can decode for a custom icon (#2790).
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "svg"];

/// The largest file the icon picker accepts, and the largest file the wire
/// will read for a peer: 5MB (#2790, #3315).
pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;

/// Whether a picked file can become an icon: a decodable extension and a
/// size under the cap. Pure, so the picker's refusal rules are testable
/// without a window.
pub fn image_pick_allowed(path: &Path, bytes: u64) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let known = ext.is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.as_str()));
    known && bytes <= MAX_IMAGE_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_value_names_only_a_bare_filename() {
        // The whole escape guard, in the one place both surfaces read.
        assert!(stored_image_path("img:crab.png").is_some());
        assert!(stored_image_path("img:../../etc/passwd").is_none());
        assert!(stored_image_path("img:/etc/passwd").is_none());
        assert!(stored_image_path("img:sub/crab.png").is_none());
        assert!(stored_image_path("img:sub\\crab.png").is_none());
        assert!(stored_image_path("img:").is_none());
        // Not an image reference at all: an emoji or a `topic:` mark.
        assert!(stored_image_path("🦀").is_none());
        assert!(stored_image_path("topic:crab_blue").is_none());
    }

    #[test]
    fn a_round_trip_keeps_the_prefix() {
        assert_eq!(img_store_name("ab.png"), "img:ab.png");
        assert_eq!(
            stored_image_path(&img_store_name("ab.png")).map(|p| p
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()),
            Some("ab.png".to_string())
        );
    }

    #[test]
    fn the_pick_gate_checks_both_extension_and_size() {
        assert!(image_pick_allowed(Path::new("crab.png"), MAX_IMAGE_BYTES));
        assert!(!image_pick_allowed(
            Path::new("crab.png"),
            MAX_IMAGE_BYTES + 1
        ));
        assert!(!image_pick_allowed(Path::new("crab.exe"), 10));
        // Case is not a way past the list.
        assert!(image_pick_allowed(Path::new("CRAB.PNG"), 10));
    }
}
