//! `blob/upload`: the bytes behind an attachment, so a paired crab can open a
//! file the other box never had (#3319).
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
use serde::Deserialize;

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
