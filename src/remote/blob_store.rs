//! Where a file a peer uploads lands on this host (#3319).
//!
//! The window's composer appends `<<IMG:/local/path>>` markers to a turn, and
//! a paired crab cannot open a path on this machine. So the file travels and
//! the host writes its own copy, which the marker then names.
//!
//! The rules here are the whole safety story of that write:
//!
//! - **A name is a hint, never a path.** Only a sanitised stem and a known
//!   extension survive; separators, `..` and everything else are dropped, and
//!   the stem is prefixed with a fresh uuid, so an upload can never overwrite
//!   another or escape the inbox.
//! - **A ceiling exists.** A gateway that writes whatever arrives is a disk
//!   filler; [`MAX_UPLOAD_BYTES`] is the same number the window checks before
//!   it reads the file and the route's body limit enforces before it parses.
//! - **The inbox is a directory, not a promise of cleanup.** Nothing prunes it
//!   yet; the file is named so its origin is legible and the operator can
//!   clear it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The largest file a peer may upload: 32MB (#3319). Videos above it are
/// refused with a note in the window instead of a stalled upload, and the
/// gateway's body limit is this same number so nothing larger is ever read
/// into memory.
pub const MAX_UPLOAD_BYTES: u64 = 32 * 1024 * 1024;

/// The extensions an upload may keep. A name arrives from another machine, so
/// the extension is checked against a list rather than trusted: it decides how
/// the file is opened later, and `../x` does not survive this by accident.
pub const UPLOAD_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "svg", "heic", "mp4", "mov", "webm", "mkv",
    "avi", "mp3", "ogg", "wav", "m4a", "flac", "opus", "pdf", "txt", "md", "csv", "json", "log",
];

/// Where uploads land: `a2a-inbox/` under this host's OpenCrabs home.
pub fn inbox_dir() -> PathBuf {
    crate::config::opencrabs_home().join("a2a-inbox")
}

/// Whether a body of `len` bytes may be stored. Zero is refused: an empty file
/// is a mistake on the sending side, and answering a path to it would only
/// make the turn fail later with a worse message.
pub fn size_allowed(len: u64) -> bool {
    len > 0 && len <= MAX_UPLOAD_BYTES
}

/// The extension an upload keeps, lowercased and trimmed to a known one.
pub fn extension_of(name: &str) -> Option<String> {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    UPLOAD_EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

/// A legible stem from the peer's name: lowercase, alphanumeric with `-` and
/// `_`, at most 24 characters. Everything that could mean "path" is gone.
pub fn stem_of(name: &str) -> String {
    let file = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let mut out = String::new();
    for ch in file.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 24 {
            break;
        }
    }
    out.trim_matches('-').to_string()
}

/// The filename an upload is stored under: a fresh uuid (never a collision,
/// never an overwrite), then the sanitised stem, then the known extension.
pub fn stored_name(name: Option<&str>, id: uuid::Uuid) -> String {
    let name = name.unwrap_or("");
    let stem = stem_of(name);
    let ext = extension_of(name);
    let mut out = id.simple().to_string();
    if !stem.is_empty() {
        out.push('-');
        out.push_str(&stem);
    }
    if let Some(ext) = ext {
        out.push('.');
        out.push_str(&ext);
    }
    out
}

/// Write an upload under `dir` and answer the path it landed on.
///
/// `dir` is a parameter so the rule is testable without touching the real
/// home; [`store_upload`] is the production call that names the inbox.
pub fn store_upload_in(dir: &Path, bytes: &[u8], name: Option<&str>) -> Result<PathBuf> {
    if !size_allowed(bytes.len() as u64) {
        anyhow::bail!(
            "an upload of {} bytes does not fit the {MAX_UPLOAD_BYTES}-byte ceiling",
            bytes.len()
        );
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join(stored_name(name, uuid::Uuid::new_v4()));
    std::fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// Write an upload into this host's inbox.
pub fn store_upload(bytes: &[u8], name: Option<&str>) -> Result<PathBuf> {
    store_upload_in(&inbox_dir(), bytes, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oc-blob-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_upload_lands_inside_the_inbox_with_its_extension() {
        let dir = temp_dir();
        let path = store_upload_in(&dir, b"crab", Some("Praia de Matosinhos.PNG")).unwrap();
        assert_eq!(path.parent(), Some(dir.as_path()));
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with(".png"), "{name} keeps a known extension");
        assert!(
            name.contains("praia-de-matosinhos"),
            "{name} keeps a legible stem"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"crab");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_name_can_never_name_a_path() {
        for hostile in [
            "../../etc/passwd",
            "/etc/crab.png",
            "..\\..\\windows\\crab.png",
            "sub/dir/crab.png",
        ] {
            let name = stored_name(Some(hostile), uuid::Uuid::nil());
            assert!(!name.contains('/'), "{name} keeps no separator");
            assert!(!name.contains('\\'), "{name} keeps no separator");
            assert!(!name.contains(".."), "{name} keeps no traversal");
        }
        let dir = temp_dir();
        let path = store_upload_in(&dir, b"x", Some("../../etc/passwd")).unwrap();
        assert_eq!(path.parent(), Some(dir.as_path()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn two_uploads_of_one_name_never_overwrite_each_other() {
        let dir = temp_dir();
        let a = store_upload_in(&dir, b"one", Some("crab.png")).unwrap();
        let b = store_upload_in(&dir, b"two", Some("crab.png")).unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_unknown_extension_is_dropped_not_kept_verbatim() {
        assert_eq!(extension_of("crab.exe"), None);
        assert_eq!(extension_of("crab"), None);
        assert_eq!(extension_of("crab.JPEG"), Some("jpeg".to_string()));
        let name = stored_name(Some("payload.sh"), uuid::Uuid::nil());
        assert!(!name.ends_with(".sh"), "{name} keeps no unlisted extension");
    }

    #[test]
    fn the_ceiling_refuses_empty_and_oversized_bodies() {
        assert!(!size_allowed(0));
        assert!(size_allowed(1));
        assert!(size_allowed(MAX_UPLOAD_BYTES));
        assert!(!size_allowed(MAX_UPLOAD_BYTES + 1));
        // The size check runs before the directory is created, so an empty
        // body never leaves a folder behind on a host that refused it.
        assert!(store_upload_in(Path::new("/nonexistent/oc-blob"), b"", None).is_err());
    }
}
