//! A paired crab's chat paints the attached picture, not an empty tile (#3403).
//!
//! Two faults stacked. The host scrubbed the stored question for secrets, and
//! the Trello prefix `ATTA` was matched case-insensitively mid-word, so the
//! marker's `channel_attachments/a2a/<millis>-shot.png` became
//! `channel_atta[REDACTED]`:
//! the name the tile printed, and a path no `blob/fetch` could ever be granted.
//! Then the window drew every remote picture as a glyph, because the tile only
//! ever decoded this machine's disk and never brought the host's bytes over.
//!
//! The scrub is exercised directly. The window cannot be driven in a unit test,
//! so its side is pinned by source, the way #3321's previews are.

use crate::a2a::handler::blob::named_by_session;
use crate::utils::sanitize::redact_secrets_for_logs;

const HOST_PATH: &str = "/home/host/.opencrabs/channel_attachments/a2a/1765400000000-shot.png";

fn source(name: &str) -> &'static str {
    match name {
        "transcript" => include_str!("../gui/transcript.rs"),
        "instances_gui" => include_str!("../gui/dashboard_instances.rs"),
        "thumbs" => include_str!("../gui/thumbs.rs"),
        other => panic!("unknown source {other}"),
    }
}

/// The marker is a reference the agent, the transcript and `blob/fetch` all
/// resolve, and `attachments` is a word, not a Trello key.
#[test]
fn the_scrub_leaves_an_attachment_marker_whole() {
    let body = format!("what is in this picture? <<IMG:{HOST_PATH}>>");
    assert_eq!(redact_secrets_for_logs(&body), body);
}

/// What the host stores is what `blob/fetch` grants: the real path has to be
/// named by the row, or the window is refused the bytes it needs to draw.
#[test]
fn the_stored_question_still_names_the_uploaded_file() {
    let body = format!("look <<IMG:{HOST_PATH}>>");
    let stored = redact_secrets_for_logs(&body);
    let named = named_by_session([stored.as_ref()]);
    assert!(
        named.contains(HOST_PATH),
        "the row must name the file it carries, got {stored}"
    );
}

/// A key written at the start of a token is still a key, inside a marker
/// too: only a prefix in the middle of a word stopped counting.
#[test]
fn a_key_inside_a_marker_is_still_scrubbed() {
    let token = format!("ATTA{}", "a1b2c3d4e5".repeat(4));
    let body = format!("look <<IMG:{token}>>");
    let stored = redact_secrets_for_logs(&body);
    assert!(!stored.contains(&token), "the token leaked: {stored}");
}

/// Leaving the path whole must not keep secrets: a token in the words of the
/// same message is still scrubbed.
#[test]
fn a_token_beside_the_marker_is_still_scrubbed() {
    let token = format!("ATTA{}", "a1b2c3d4e5".repeat(4));
    let body = format!("my trello token is {token} <<IMG:{HOST_PATH}>>");
    let stored = redact_secrets_for_logs(&body);
    assert!(!stored.contains(&token), "the token leaked: {stored}");
    assert!(stored.ends_with(&format!("<<IMG:{HOST_PATH}>>")));
}

fn attachment_cell() -> &'static str {
    source("transcript")
        .split_once("fn attachment_cell(")
        .expect("attachment_cell exists")
        .1
        .split_once("fn fold_cell(")
        .expect("fold_cell follows")
        .0
}

/// A remote picture paints through the same `thumbs::picture` the local chat
/// uses, fed the copy this machine holds. One call site: no second thumbnail
/// path for a paired crab.
#[test]
fn a_remote_picture_paints_through_the_local_thumbnail() {
    let cell = attachment_cell();
    assert!(
        cell.contains("crate::thumbs::remote_copy("),
        "a remote tile looks up the copy this machine holds"
    );
    assert_eq!(
        cell.matches("crate::thumbs::picture(").count(),
        1,
        "local and remote pictures share one render call"
    );
    assert!(
        !cell.contains("attachment.is_image() && !remote"),
        "a remote picture is no longer refused a thumbnail outright"
    );
}

/// The copies come from two places, both into the one registry the tile reads:
/// the original the window just uploaded, and `blob/fetch` for every picture a
/// read of the host's rows names.
#[test]
fn the_window_holds_a_copy_of_every_remote_picture() {
    let thumbs = source("thumbs");
    assert!(thumbs.contains("pub fn remote_copy("));
    assert!(thumbs.contains("pub fn remember_remote_copy("));

    let gui = source("instances_gui");
    let send = gui
        .split_once("crab.upload_attachment(&marker.path)")
        .expect("the send uploads")
        .1;
    let sent = send.split_once("Err(e) =>").expect("the error arm").0;
    assert!(
        sent.contains("remember_remote_copy("),
        "the uploaded original is what the sent bubble paints"
    );

    let fetch = gui
        .split_once("fn fetch_remote_pictures(")
        .expect("fetch_remote_pictures exists")
        .1;
    assert!(fetch.contains("crab.fetch_attachment(session"));
    assert!(fetch.contains("remember_remote_copy("));

    let tail = gui
        .split_once("pub(crate) fn reload_remote_tail(")
        .expect("reload_remote_tail exists")
        .1
        .split_once("fn speak_remote_answer(")
        .expect("speak follows")
        .0;
    assert!(tail.contains("fetch_remote_pictures("));
    let open = gui
        .split_once("pub(crate) fn open_remote_session(")
        .expect("open_remote_session exists")
        .1
        .split_once("pub(crate) fn open_remote_session_by_id(")
        .expect("by id follows")
        .0;
    assert!(open.contains("fetch_remote_pictures("));
}

/// The echo of a send names the host's paths, so the bubble and the stored row
/// it gives way to are keyed by the same string.
#[test]
fn the_echo_names_the_paths_the_host_wrote() {
    let gui = source("instances_gui");
    let send = gui
        .split_once("crab.upload_attachment(&marker.path)")
        .expect("the send uploads")
        .1;
    assert!(
        !send.contains("transcript.live.begin(text.clone())"),
        "the echo must not carry this machine's paths"
    );
}
