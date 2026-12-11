//! Test builds must never write the live default home (#1399).

use std::path::Path;

use crate::config::live_home_guard::{refusal_for, refuse_live_home_write};

#[test]
fn a_file_directly_in_the_live_home_is_refused() {
    let home = Path::new("/Users/someone/.opencrabs");
    let reason = refusal_for(&home.join("config.toml"), home).expect("refused");
    assert!(reason.contains("config.toml"), "{reason}");
    assert!(reason.contains("with_home_override"), "{reason}");
    assert!(refusal_for(&home.join("keys.toml"), home).is_some());
}

#[test]
fn a_profile_scoped_or_temp_home_passes() {
    let home = Path::new("/Users/someone/.opencrabs");
    assert!(refusal_for(&home.join("profiles/test-x/config.toml"), home).is_none());
    assert!(refusal_for(Path::new("/tmp/abc/.opencrabs/config.toml"), home).is_none());
}

#[test]
fn the_guard_bites_in_a_test_build() {
    // This binary IS a test build, so the real base dir is off limits.
    let live = crate::config::profile::base_opencrabs_dir().join("config.toml");
    let err = refuse_live_home_write(&live).expect_err("must refuse");
    assert!(err.to_string().contains("test build"), "{err}");
}

#[test]
fn the_guard_lets_a_temp_home_through() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join(".opencrabs").join("config.toml");
    refuse_live_home_write(&target).expect("temp home is fine");
}

#[test]
fn atomic_write_into_the_live_home_is_refused_without_touching_it() {
    let live = crate::config::profile::base_opencrabs_dir().join("config.toml");
    let before = std::fs::metadata(&live).ok().map(|m| m.modified().ok());
    let err = crate::config::types::io::atomic_write(&live, "poison = true\n")
        .expect_err("the live config must not be rewritten by a test");
    assert!(err.to_string().contains("refusing to write"), "{err}");
    let after = std::fs::metadata(&live).ok().map(|m| m.modified().ok());
    assert_eq!(before, after, "the live file must be untouched");
}

/// The projects directory sits directly in the live home, and every project
/// create ensures it (#3400): a test that created a project without a home
/// override made `~/.opencrabs/projects` on the machine running it. The
/// ensure consults the guard before it creates anything, so such a test now
/// fails instead of writing. Pinned by source and by the pure rule, so this
/// test itself never reaches the write.
#[test]
fn ensuring_the_projects_directory_is_a_guarded_write() {
    let live = crate::config::profile::base_opencrabs_dir();
    assert!(
        refusal_for(&live.join("projects"), &live).is_some(),
        "the live projects directory is a live home write"
    );
    let service = include_str!("../services/project.rs");
    let body = service
        .split("pub fn ensure_projects_dir()")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("ensure_projects_dir exists");
    let guard = body
        .find("refuse_live_home_write(&dir)")
        .expect("the ensure consults the live home guard");
    let create = body
        .find("create_dir_all(&dir)")
        .expect("the ensure creates the directory");
    assert!(guard < create, "the guard runs before the create");
    assert!(
        guard < body.find("if !dir.exists()").expect("the existence check"),
        "the guard bites even where the directory already exists, so a \
         misscoped test fails on every machine, not only on a fresh one"
    );
}
