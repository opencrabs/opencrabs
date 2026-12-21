//! A send to a paired crab carries the bytes behind its attachments (#3319).
//!
//! The bug: the window read a file for its own thumbnail, then wrote the marker
//! with THIS machine's path into a message an agent on another box would read.
//! Nothing arrived there except a path that did not exist, so a screenshot was
//! words and a voice note was a dead string.
//!
//! What is pinned here: the shared marker scan (the editor's copy is gone), the
//! host store that keeps an upload under `channel_attachments/a2a`, the ceiling
//! on both sides of the wire, the raised body limit on the authenticated route
//! only, and the send path uploading before it speaks.

use crate::a2a::handler::blob::{UPLOAD_PLATFORM, handle_blob_upload, store_upload};
use crate::remote::instance_client::{Target, upload_blob};
use crate::ui_core::attachments::{
    MAX_UPLOAD_BODY_BYTES, MAX_UPLOAD_BYTES, markers, rewrite_markers,
};

/// A tempdir that cleans itself: uploads write real files and the test must not
/// leave them in the profile's store.
fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "oc-3319-{tag}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).expect("tempdir");
    dir
}

#[test]
fn the_host_keeps_an_upload_beside_the_chat_attachments() {
    let base = temp_dir("store");
    let path = store_upload(&base, "shot.png", "aGVsbG8=").expect("stored");
    assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    assert_eq!(
        path.parent().and_then(|p| p.file_name()),
        Some(std::ffi::OsStr::new(UPLOAD_PLATFORM)),
        "an upload belongs in channel_attachments/{UPLOAD_PLATFORM}: {:?}",
        path
    );
    assert!(
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with("-shot.png")),
        "the millis prefix keeps two uploads of one name apart: {path:?}"
    );
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn a_peer_cannot_steer_a_write_out_of_its_subdir() {
    let base = temp_dir("escape");
    let path = store_upload(&base, "../../etc/passwd", "aGVsbG8=").expect("stored");
    assert_eq!(
        path.parent(),
        Some(base.join(UPLOAD_PLATFORM).as_path()),
        "the name is flattened, never a path: {path:?}"
    );
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn the_host_refuses_a_file_over_the_ceiling_and_says_the_size() {
    let base = temp_dir("ceiling");
    use base64::Engine as _;
    let oversized = vec![0u8; MAX_UPLOAD_BYTES + 1];
    let encoded = base64::engine::general_purpose::STANDARD.encode(&oversized);
    let err = store_upload(&base, "huge.bin", &encoded).expect_err("must refuse");
    assert!(err.contains("huge.bin"), "{err}");
    assert!(err.contains(&MAX_UPLOAD_BYTES.to_string()), "{err}");
    assert!(
        !base.join(UPLOAD_PLATFORM).exists(),
        "a refused upload writes nothing"
    );
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn the_host_refuses_a_body_that_is_not_base64() {
    let base = temp_dir("b64");
    let err = store_upload(&base, "x.png", "not base64 at all").expect_err("must refuse");
    assert!(err.contains("contentBase64"), "{err}");
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn the_handler_answers_a_parameter_error_rather_than_panicking() {
    let answer = handle_blob_upload(serde_json::json!(7), serde_json::json!({"name": 3}));
    let body = serde_json::to_value(&answer).unwrap();
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(|c| c.as_i64()),
        Some(crate::a2a::types::error_codes::INVALID_PARAMS)
    );
}

#[tokio::test]
async fn the_sender_refuses_the_ceiling_before_it_encodes_anything() {
    // The address is never reached: the length check runs first, which is the
    // point (an oversized file must cost no upload, not a failed one).
    let target = Target::new("http://127.0.0.1:1", Some("token"));
    let oversized = vec![0u8; MAX_UPLOAD_BYTES + 1];
    let err = upload_blob(&target, "huge.bin", &oversized)
        .await
        .expect_err("must refuse locally");
    let text = format!("{err:#}");
    assert!(text.contains("huge.bin"), "{text}");
    assert!(text.contains(&MAX_UPLOAD_BYTES.to_string()), "{text}");
}

#[test]
fn a_body_keeps_its_words_and_names_only_paths_the_host_can_open() {
    let text = "olha isto <<IMG:/home/me/a.png>> <<AUD:/home/me/b.ogg>>";
    let found = markers(text);
    assert_eq!(found.len(), 2);
    // The image travelled, the clip was refused: the words stay either way.
    let swapped = rewrite_markers(
        text,
        &[
            (
                found[0].clone(),
                Some("/root/.opencrabs/a2a/1-a.png".to_string()),
            ),
            (found[1].clone(), None),
        ],
    );
    assert_eq!(
        swapped.trim_end(),
        "olha isto <<IMG:/root/.opencrabs/a2a/1-a.png>>"
    );
    assert!(!swapped.contains("/home/me/b.ogg"), "{swapped}");
}

#[test]
fn the_marker_scan_has_one_home() {
    // The editor used to carry its own copy; a second scanner is how the send
    // path and the transcript drift apart.
    let editor = include_str!("../gui/editor.rs");
    assert!(
        editor.contains(
            "pub(crate) use opencrabs::ui_core::attachments::{attachment_spans, marker_paths}"
        ),
        "the editor re-exports the shared scan instead of defining one"
    );
    assert!(
        !editor.contains("fn attachment_spans(") && !editor.contains("fn trailing_markers("),
        "a second scanner in the editor is the drift this pins against"
    );
}

#[test]
fn the_send_uploads_before_it_speaks() {
    let send = include_str!("../gui/dashboard_instances.rs");
    let upload = send
        .find("crab.upload_attachment(&marker.path)")
        .expect("the send path uploads each marker");
    let speak = send[upload..]
        .find("crab.require_remote()?")
        .map(|at| upload + at)
        .expect("the send path calls the host");
    assert!(upload < speak, "the bytes travel before the message does");
    assert!(
        send.contains("opencrabs::ui_core::attachments::rewrite_markers"),
        "the body must be rewritten to the host's paths"
    );
}

#[test]
fn the_wire_carries_the_file_on_the_authenticated_route_only() {
    let server = include_str!("../a2a/server.rs");
    assert!(
        server.contains("DefaultBodyLimit::max(")
            && server.contains("crate::ui_core::attachments::MAX_UPLOAD_BODY_BYTES"),
        "the router raises axum's 2 MB default to the sender's own ceiling"
    );
    // The raise sits inside `build_router`'s protected block, and axum's 2 MB
    // default could not hold a 20 MiB file base64'd whatever else happened.
    let protected = server
        .find("let protected = Router::new()")
        .expect("the authenticated router exists");
    let limit = server
        .find("DefaultBodyLimit::max(")
        .expect("the limit is set");
    assert!(
        protected < limit,
        "the limit belongs to the protected router"
    );
    assert!(MAX_UPLOAD_BODY_BYTES > MAX_UPLOAD_BYTES.div_ceil(3) * 4);
}

#[test]
fn the_method_is_scoped_and_known() {
    assert_eq!(
        crate::remote::scopes::scope_for_method("blob/upload"),
        Some(crate::remote::scopes::SCOPE_SEND),
        "an upload is the attachment half of a send, so it rides `send` (#3476)"
    );
    let known = include_str!("remote_scopes_test.rs");
    assert!(known.contains("\"blob/upload\""), "KNOWN_METHODS lists it");
}
