//! Tests for launch-cwd sanitization: a process started by a Windows
//! service/scheduled task lands in `%SystemRoot%\System32`, which must not
//! become the agent's working directory.

use crate::utils::cwd::{launch_cwd, sanitize_launch_cwd};
use std::path::PathBuf;

#[test]
fn normal_cwd_passes_through_unchanged() {
    // The fixture must be a real directory: a nonexistent path is
    // itself a launch accident and heals to the OpenCrabs home.
    let tmp = tempfile::tempdir().expect("tempdir");
    assert_eq!(sanitize_launch_cwd(tmp.path().to_path_buf()), tmp.path());
}

#[cfg(windows)]
#[test]
fn system_dir_launch_falls_back_to_home() {
    let root = std::env::var("SYSTEMROOT").unwrap_or_else(|_| "C:\\Windows".into());
    for cand in [
        root.clone(),
        format!("{root}\\System32"),
        // alternate separators + case, as canonicalization may emit them
        format!("{root}\\system32\\")
            .replace('\\', "/")
            .to_ascii_uppercase(),
        format!("{root}\\SysWOW64"),
        format!("{root}\\Sysnative"),
    ] {
        assert_eq!(
            sanitize_launch_cwd(PathBuf::from(&cand)),
            crate::config::opencrabs_home(),
            "cwd {cand} must fall back to the OpenCrabs home"
        );
    }
}

#[cfg(windows)]
#[test]
fn lookalike_user_dir_is_not_treated_as_system() {
    // A user directory that merely looks like the system tree (e.g.
    // "<project>\\Windows\\System32") must pass through untouched,
    // so the fixture is created for real under a tempdir.
    let tmp = tempfile::tempdir().expect("tempdir");
    let p = tmp.path().join("Windows").join("System32");
    std::fs::create_dir_all(&p).expect("create lookalike dirs");
    assert_eq!(sanitize_launch_cwd(p.clone()), p);
}

#[cfg(not(windows))]
#[test]
fn unix_cwd_is_never_rewritten() {
    let p = PathBuf::from("/usr/bin");
    assert_eq!(sanitize_launch_cwd(p.clone()), p);
}

#[test]
fn launch_cwd_returns_a_real_directory() {
    // Whatever the environment, the launcher must resolve to a usable dir:
    // never the empty path `unwrap_or_default()` can produce.
    let cwd = launch_cwd();
    assert!(cwd.is_dir(), "launch_cwd() must be an existing directory");
}
