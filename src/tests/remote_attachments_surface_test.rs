//! Files a turn carries to a paired crab (#3319).
//!
//! Two halves have to agree: the window uploads the bytes and rewrites the
//! markers, and the gateway receives raw bytes behind `a2a:send` and answers
//! where it put them. The rewrite itself is unit-tested in
//! `src/ui_core/attachment_wire.rs`; what is pinned here is the wiring, since a
//! window that sends the original text would still compile and still look
//! right while handing the host a path that only exists on this machine.

use super::*;
use crate::remote::blob_store;
use crate::ui_core::attachment_wire::{Upload, prepare_payload, still_names};
use std::path::{Path, PathBuf};

const SERVER: &str = include_str!("../a2a/server.rs");
const WINDOW: &str = include_str!("../gui/dashboard_instances.rs");
const CLIENT: &str = include_str!("../remote/instance_client.rs");
const CRAB: &str = include_str!("../ui_core/crab_source.rs");

#[test]
fn the_gateway_serves_a_blob_route_with_its_own_body_limit() {
    assert!(
        SERVER.contains("\"/a2a/blob\""),
        "the route has to exist before a client can find it"
    );
    assert!(
        SERVER.contains("DefaultBodyLimit::max("),
        "axum's 2MB default would refuse every clip; the route raises it"
    );
    assert!(
        SERVER.contains("crate::remote::blob_store::MAX_UPLOAD_BYTES as usize"),
        "the body limit is the ceiling, not a second number that drifts from it"
    );
}

#[test]
fn an_upload_rides_the_send_scope() {
    // The blob handler is the only place a file arrives; it must gate on
    // a2a:send. Pinning the handler's own slice keeps a later edit from
    // swapping in the read scope, which would let a read-only pairing write
    // into this host's inbox.
    let start = SERVER
        .find("async fn handle_blob_upload(")
        .expect("the handler exists");
    let handler = &SERVER[start..];
    let end = handler
        .find("\nasync fn handle_jsonrpc(")
        .unwrap_or(handler.len());
    let handler = &handler[..end];
    assert!(
        handler.contains("SCOPE_SEND"),
        "an upload is part of sending a turn"
    );
}

#[test]
fn the_window_uploads_before_it_sends_and_sends_the_rewritten_text() {
    let upload = WINDOW
        .find("crab.upload_blob(")
        .expect("the window uploads");
    let prepare = WINDOW
        .find("attachment_wire::prepare_payload(&body, &uploads)")
        .expect("the window rewrites the markers");
    let send = WINDOW
        .find("send_turn(&prepared.payload")
        .expect("the rewritten payload is what travels");
    assert!(upload < prepare, "the bytes go first, the paths follow");
    assert!(prepare < send, "a marker is rewritten before it is sent");
}

#[test]
fn a_local_path_never_survives_the_rewrite() {
    let local = PathBuf::from("/home/me/Pictures/praia.png");
    let prepared = prepare_payload(
        "olha isto <<IMG:/home/me/Pictures/praia.png>>",
        &[Upload::Done {
            local: local.clone(),
            host: "/home/host/a2a-inbox/9f-praia.png".to_string(),
        }],
    );
    assert!(
        !still_names(&prepared.payload, &local),
        "the point of the whole module: the local path does not cross the wire"
    );
    assert!(
        prepared
            .payload
            .contains("/home/host/a2a-inbox/9f-praia.png")
    );
}

#[test]
fn a_file_that_did_not_go_is_named_in_the_notice() {
    assert!(
        WINDOW.contains("não foi: "),
        "a refused file has to be named; silence reads as delivered"
    );
    assert!(
        WINDOW.contains("prepared.refused.clone()"),
        "the window paints what the rewrite refused, not its own guess"
    );
}

#[test]
fn a_turn_of_only_refused_files_never_opens_a_session() {
    assert!(
        WINDOW.contains("prepared.payload.trim().is_empty() && prepared.sent.is_empty()"),
        "an empty turn on the host would open a session for files that never went"
    );
}

#[test]
fn the_ceiling_is_one_number_on_both_sides() {
    assert!(
        WINDOW.contains("blob_store::size_allowed(m.len())"),
        "the window checks the host's own ceiling before it reads the file"
    );
    assert!(
        CLIENT.contains("blob_store::{MAX_UPLOAD_BYTES, size_allowed}"),
        "the client refuses the same ceiling before a socket opens"
    );
    assert!(
        CRAB.contains("a local turn reads its own files; nothing to upload"),
        "a local crab must not upload a file it can already read"
    );
}

#[test]
fn uploads_land_in_their_own_directory_next_to_nothing_else() {
    let inbox = blob_store::inbox_dir();
    assert!(
        inbox.ends_with("a2a-inbox"),
        "uploads live in their own directory: {}",
        inbox.display()
    );
    // A file that arrives from another machine must never land inside the
    // config tree: that tree is parsed on load, and a stray blob there is a
    // startup failure waiting for a reboot.
    assert!(
        !inbox.display().to_string().contains("config"),
        "the inbox is not the config tree"
    );
}

#[test]
fn a_peer_name_cannot_reach_outside_the_inbox() {
    for hostile in ["../../../etc/passwd", "/etc/crab.png", "..\\win\\crab.png"] {
        let name = blob_store::stored_name(Some(hostile), uuid::Uuid::nil());
        assert!(!name.contains('/') && !name.contains('\\'), "{name}");
        assert!(!name.contains(".."), "{name}");
    }
}
