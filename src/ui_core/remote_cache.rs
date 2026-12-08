//! Where the bytes of a paired crab's files land on THIS machine (#3321).
//!
//! A remote panel draws rows that name files living on the host. The transcript
//! no longer reads them (#3320), but an actual preview cannot be drawn from a
//! string: the image decoder, the video poster probe and the document parser
//! all take a path. So the bytes come over `blob/fetch` and are written here,
//! once, under a directory keyed by the host that sent them.
//!
//! The layout has two jobs. Keying by host means two paired crabs can both hold
//! `/home/x/relatorio.pdf` without one preview showing the other's file. Keying
//! by the source path (a short hash of it, in the file name) means a path
//! fetched twice replaces its own copy instead of piling up, and two files that
//! share a basename in different directories never overwrite each other.
//!
//! It is a cache, not a store: nothing here is authoritative, every entry can be
//! refetched, and nothing here is ever named back to the host as if it were the
//! host's own path.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};

/// The subdirectory of the profile home that holds every fetched copy.
pub const CACHE_DIR: &str = "remote_cache";

/// A stable, filesystem-safe key for one paired host.
///
/// The readable half keeps the directory recognisable in a bug report; the
/// hash keeps two hosts that sanitize to the same word (a port change, a case
/// difference, a trailing slash) apart.
fn host_key(base_url: &str) -> String {
    let normalized = base_url.trim_end_matches('/').to_ascii_lowercase();
    let readable: String = normalized
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let readable: String = readable.trim_matches('_').chars().take(48).collect();
    format!("{}-{:016x}", readable, hash(&normalized))
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// A file name that cannot leave the directory it is joined to.
///
/// `file_name()` already drops any leading directories, so the only dangerous
/// shapes left are the two separator-free dot cases; both are neutralized
/// rather than refused, because a preview is not worth a failed fetch.
fn safe_name(source: &Path) -> String {
    let name = source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == '\0' {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

/// The directory one paired crab's fetched bytes live in.
pub fn host_dir(home: &Path, base_url: &str) -> PathBuf {
    home.join(CACHE_DIR).join(host_key(base_url))
}

/// Where one host file's copy is kept on this machine.
pub fn cache_path(home: &Path, base_url: &str, source: &Path) -> PathBuf {
    let tag = format!("{:08x}", hash(&source.to_string_lossy()) as u32);
    host_dir(home, base_url).join(format!("{tag}-{}", safe_name(source)))
}

/// Write a fetched copy, atomically, and hand back where it landed.
///
/// Atomic because the reader is a background parse: a half-written file read by
/// the document parser is a broken preview with no error to explain it.
pub fn store(home: &Path, base_url: &str, source: &Path, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let path = cache_path(home, base_url, source);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_file_name(format!(
        "{}.tmp",
        path.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_string())
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two paired crabs must never share a directory: `/home/x/a.pdf` exists on
    /// both, and one preview showing the other's contract is the kind of bug
    /// that looks like a rendering glitch.
    #[test]
    fn a_host_never_shares_a_directory_with_another() {
        let home = Path::new("/home/u/.opencrabs");
        let a = cache_path(home, "http://10.0.0.5:8082", Path::new("/home/x/a.pdf"));
        let b = cache_path(home, "http://10.0.0.6:8082", Path::new("/home/x/a.pdf"));
        assert_ne!(a.parent(), b.parent());
        assert_eq!(a.file_name(), b.file_name());
    }

    /// The same file asked for twice is the same copy, so a re-open does not
    /// leave a trail of duplicates behind.
    #[test]
    fn the_same_source_maps_to_the_same_copy() {
        let home = Path::new("/home/u/.opencrabs");
        let first = cache_path(home, "http://h:1", Path::new("/srv/a/report.pdf"));
        let second = cache_path(home, "http://h:1/", Path::new("/srv/a/report.pdf"));
        assert_eq!(first, second);
    }

    /// Two files with the same name in different folders must not collide: the
    /// hash of the whole source path is in the name for exactly this.
    #[test]
    fn same_basename_different_folder_stays_apart() {
        let home = Path::new("/home/u/.opencrabs");
        let first = cache_path(home, "http://h:1", Path::new("/srv/a/photo.png"));
        let second = cache_path(home, "http://h:1", Path::new("/srv/b/photo.png"));
        assert_ne!(first, second);
    }

    /// A source path that climbs out of its own tree cannot climb out of the
    /// cache: the copy is always inside that host's directory.
    #[test]
    fn a_traversing_source_stays_inside_the_host_directory() {
        let home = Path::new("/home/u/.opencrabs");
        let dir = host_dir(home, "http://h:1");
        for source in ["../../etc/passwd", "/etc/passwd", "..", ".", ""] {
            let path = cache_path(home, "http://h:1", Path::new(source));
            assert_eq!(path.parent(), Some(dir.as_path()), "{source}");
            assert!(!path.components().any(|c| c.as_os_str() == ".."));
        }
    }

    /// The write is atomic and idempotent: a second fetch of the same file
    /// leaves the bytes of the second one and no `.tmp` behind.
    #[test]
    fn a_stored_copy_holds_the_last_bytes_and_no_leftovers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let source = Path::new("/srv/a/report.pdf");
        let first = store(tmp.path(), "http://h:1", source, b"one").expect("store");
        assert_eq!(std::fs::read(&first).expect("read"), b"one");
        let second = store(tmp.path(), "http://h:1", source, b"two").expect("store");
        assert_eq!(first, second);
        assert_eq!(std::fs::read(&second).expect("read"), b"two");
        let names: Vec<String> = std::fs::read_dir(first.parent().expect("parent"))
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
    }
}
