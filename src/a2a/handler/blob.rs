//! The bytes behind an attachment, both ways: `blob/upload` (a paired crab
//! receives a file the other box had, #3319) and `blob/fetch` (a paired window
//! reads a file the crab has, #3321).
//!
//! A send from the window appended `<<IMG:/Users/me/Desktop/shot.png>>` to the
//! message text. When the session lived on another machine, that path named a
//! file on the SENDING box: the host's agent resolved nothing, so a screenshot
//! arrived as a line of text and a voice note as a dead string. The window had
//! read the file all along (it drew the thumbnail), it just never sent it.
//!
//! The window now reads each marker's file, refuses above
//! [`MAX_UPLOAD_BYTES`](crate::ui_core::attachments::MAX_UPLOAD_BYTES), posts
//! the bytes here, and rewrites the marker to the path THIS host wrote before
//! calling `message/send`. The host keeps no other record of the transfer: what
//! makes the file usable over there is the marker pointing at it.
//!
//! ## Where the bytes land
//!
//! `channel_attachments/a2a/<millis>-<name>`, through the same
//! [`persist_channel_attachment_in`] the chat channels use, so an attachment
//! that arrived over A2A sits in the one store the agent already knows to look
//! in, with the same collision-free prefix and the same name sanitiser (a peer
//! cannot steer a write out of its subdir with `../../`).
//!
//! ## What this discloses and what it costs
//!
//! A write under the host's home, of bytes the peer supplies, in the same
//! place a Telegram photo lands. It is `a2a:manage` (it is a write), it never
//! overwrites (the millisecond prefix makes a second write a second file), and
//! it is capped on both sides. The response is the host path, which the peer
//! already sees on the message it is about to send.

use crate::a2a::types::*;
use crate::services::{MessageService, ServiceContext};
use serde::Deserialize;
use std::collections::HashSet;

use crate::ui_core::attachments::MAX_UPLOAD_BYTES;

/// The platform subdir uploads land in, beside `telegram` and `discord`.
pub const UPLOAD_PLATFORM: &str = "a2a";

/// `blob/upload` params: a file the peer wants this host to hold.
#[derive(Deserialize)]
struct UploadParams {
    /// Sender-supplied name, sanitised before it touches the filesystem.
    name: String,
    /// The file, base64 (standard alphabet, padded).
    #[serde(rename = "contentBase64")]
    content_base64: String,
}

/// Decode and size-check one upload, then write it.
///
/// Split from the handler so the ceiling, the name sanitiser and the returned
/// path are exercisable against a tempdir: the same bytes the wire carries,
/// without a server.
pub fn store_upload(
    base: &std::path::Path,
    name: &str,
    content_base64: &str,
) -> Result<std::path::PathBuf, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(content_base64)
        .map_err(|e| format!("contentBase64 is not base64: {e}"))?;
    if bytes.is_empty() {
        return Err(format!("{name} decoded to zero bytes"));
    }
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(format!(
            "{name} is {} bytes; this host accepts {}",
            bytes.len(),
            MAX_UPLOAD_BYTES
        ));
    }
    // Best-effort is right for an inbound chat message (a failed write must not
    // lose the words) and wrong here: the peer asked for a file to exist and
    // will point a marker at it, so a silent `None` would hand back a path that
    // is not there.
    crate::channels::persist_channel_attachment_in(base, UPLOAD_PLATFORM, name, &bytes).ok_or_else(
        || {
            format!(
                "could not write {name} under channel_attachments/{UPLOAD_PLATFORM} on this host"
            )
        },
    )
}

/// `blob/upload`: keep a peer's attachment on this host and answer its path.
pub fn handle_blob_upload(id: serde_json::Value, params: serde_json::Value) -> JsonRpcResponse {
    let p: UploadParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let base = crate::channels::channel_attachments_dir();
    match store_upload(&base, &p.name, &p.content_base64) {
        Ok(path) => JsonRpcResponse::success(
            id,
            serde_json::json!({ "path": path.display().to_string() }),
        ),
        // The reason travels: "too large" and "I cannot write" need different
        // fixes, and the window shows it to the human rather than dropping the
        // attachment quietly.
        Err(e) => JsonRpcResponse::error(id, error_codes::INVALID_PARAMS, e),
    }
}

/// `blob/fetch` params: a file a HOST session named, and that session.
#[derive(Deserialize)]
struct FetchParams {
    /// The session whose rows name the file. It is what makes the read
    /// answerable: a path alone is not a permission.
    session: String,
    /// The path exactly as the row carries it, which is the crab's own string.
    path: String,
}

/// How much of one file a paired window may pull (#3321).
///
/// The same ceiling an upload has, for the same reason: a preview needs a
/// document or a picture, not a disk image, and the window holds the bytes in
/// memory once.
pub const MAX_FETCH_BYTES: u64 = MAX_UPLOAD_BYTES as u64;

/// The set of paths one session's rows name as attachments.
///
/// This is the whole permission model for `blob/fetch`: the host hands over a
/// file only if its own conversation already pointed at it. A token that can
/// drive a crab can ask its agent to read a file anyway; this makes that cost a
/// named row instead of a browse of the host's disk, and it leaves nothing to
/// guess about roots, project dirs or symlinks.
pub fn named_by_session<'a>(contents: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
    contents
        .into_iter()
        .flat_map(crate::ui_core::attachments::marker_paths)
        .map(|path| path.display().to_string())
        .collect()
}

/// Read one named file for a peer, refusing everything else.
pub fn read_named_file(
    named: &HashSet<String>,
    path: &str,
) -> Result<(String, u64, String), String> {
    use base64::Engine as _;
    if !named.contains(path) {
        return Err("this session never named that file".to_string());
    }
    let file = std::path::Path::new(path);
    let meta = std::fs::metadata(file).map_err(|e| format!("{path}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a file"));
    }
    if meta.len() > MAX_FETCH_BYTES {
        return Err(format!(
            "{path} is {} bytes; this host hands over at most {}",
            meta.len(),
            MAX_FETCH_BYTES
        ));
    }
    let bytes = std::fs::read(file).map_err(|e| format!("{path}: {e}"))?;
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string());
    Ok((
        name,
        bytes.len() as u64,
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

/// `blob/fetch`: hand a paired window the bytes of a file its session named.
///
/// The documents a remote panel draws live on the crab, so a preview has to be
/// a copy: the window fetches the bytes into its own per-crab cache and opens
/// that, and every reader downstream (image decode, video probe, document
/// parse) then works on a path that exists. Refusals name the reason, because
/// "not named", "too large" and "not there" need different fixes.
pub async fn handle_blob_fetch(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: FetchParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };
    let session = match uuid::Uuid::parse_str(&p.session) {
        Ok(s) => s,
        Err(_) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "session must be a UUID".to_string(),
            );
        }
    };
    let rows = match MessageService::new(service_context)
        .list_messages_for_session(session)
        .await
    {
        Ok(rows) => rows,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not read the session: {e}"),
            );
        }
    };
    let named = named_by_session(rows.iter().map(|row| row.content.as_str()));
    match read_named_file(&named, &p.path) {
        Ok((name, size, content_base64)) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "name": name,
                "size": size,
                "contentBase64": content_base64,
            }),
        ),
        Err(e) => JsonRpcResponse::error(id, error_codes::INVALID_PARAMS, e),
    }
}
