//! A remote crab's attachment upload is safe to await from any executor
//! (#3378).
//!
//! The window awaits `CrabSource` calls on gpui's executor, which is not a
//! Tokio runtime. `upload_attachment` read the file with `tokio::fs::read` and
//! posted it with reqwest, both of which panic without a reactor: attaching a
//! photo in a remote chat closed the whole window. These tests await it from a
//! plain thread with no runtime at all, the way the window does, and require an
//! answer, never a panic.

use std::io::Write;

use crate::ui_core::crab_source::CrabSource;

/// A paired crab nobody answers for: port 1 on loopback refuses at once, so
/// the upload fails on the network, after the read that used to panic.
fn unreachable_remote() -> CrabSource {
    CrabSource::remote(
        "runtime-host".to_string(),
        "http://127.0.0.1:1".to_string(),
        Some("runtime-key".to_string()),
    )
}

#[test]
fn a_remote_upload_awaited_off_tokio_answers_instead_of_panicking() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("photo.png");
    std::fs::File::create(&path)
        .and_then(|mut f| f.write_all(b"\x89PNG\r\n\x1a\nbytes"))
        .expect("write the attachment");

    let crab = unreachable_remote();
    let answer = futures::executor::block_on(crab.upload_attachment(&path));

    assert!(
        answer.is_err(),
        "nobody listens on the host, so the upload must fail, got {answer:?}"
    );
}

#[test]
fn a_remote_upload_of_a_missing_file_answers_instead_of_panicking() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("gone.png");

    let crab = unreachable_remote();
    let answer = futures::executor::block_on(crab.upload_attachment(&path));

    let err = answer.expect_err("a file that is not there cannot travel");
    assert!(
        format!("{err:#}").contains("could not be read for the host"),
        "the error names the read, got {err:#}"
    );
}
