//! The microphone and the speaker of a paired window (#3322).
//!
//! A window driving another machine's crab has no access to that machine's
//! voice setup: the STT chain and the TTS voices are assembled from the HOST's
//! `providers.stt` / `providers.tts`, and the keys behind them never leave it.
//! Until now the window was on its own: a take was heard by whatever the local
//! box had configured (nothing, on a laptop with no key), and a spoken reply
//! never happened at all, because the turn ran on the host and the host never
//! synthesized.
//!
//! Two methods close that:
//!
//! * `voice/transcribe` takes the finished take as bytes, writes it into the
//!   same `channel_attachments/a2a/` store `blob/upload` uses, and runs the
//!   host's own chain over it. The answer carries the words AND the path the
//!   host wrote, so the marker the peer sends names a file this machine can
//!   actually open.
//! * `voice/speak` speaks the host's own last answer, appends the clip to that
//!   row (so the transcript carries a player across restarts, exactly as a
//!   channel reply does) and hands the bytes back for the peer to play.
//!
//! Both refuse loudly. The local window treats silence as the normal failure
//! (no TTS configured is not an error to show a person reading an answer), but
//! a peer asked for this explicitly, so "speech output is off on this crab" is
//! a sentence the peer's notice bar can show instead of a clip that never
//! arrives.

use crate::a2a::types::*;
use crate::channels::voice::{spoken, synthesize, transcribe};
use crate::services::{MessageService, ServiceContext};
use serde::Deserialize;

/// `voice/speak` params: which conversation's answer should be read aloud.
#[derive(Deserialize)]
struct SpeakParams {
    /// The host session the peer is looking at.
    session: String,
}

/// `voice/transcribe` params: one take, already recorded on the peer.
#[derive(Deserialize)]
struct TranscribeParams {
    /// Name the clip would have had, sanitised by the store before it is used.
    name: String,
    /// The recording, base64 (standard alphabet, padded).
    #[serde(rename = "contentBase64")]
    content_base64: String,
}

/// Speak one settled answer, keeping the clip on this machine.
pub async fn handle_voice_speak(
    id: serde_json::Value,
    params: serde_json::Value,
    service_context: ServiceContext,
) -> JsonRpcResponse {
    let p: SpeakParams = match serde_json::from_value(params) {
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
        Ok(u) => u,
        Err(_) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                "session must be a UUID".to_string(),
            );
        }
    };

    let config = crate::config::Config::current();
    let voice = config.voice_config();
    if !voice.tts_enabled {
        // The same switch the channels honour. A crab that answers its own
        // terminal in text only must not start spending voice credits because
        // a peer asked nicely.
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            "speech output is off on this crab".to_string(),
        );
    }

    let service = MessageService::new(service_context);
    let rows = match service.list_messages_for_session(session).await {
        Ok(rows) => rows,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Could not read the session: {e}"),
            );
        }
    };
    // The row to speak is the last thing the crab said. A peer only calls this
    // after a turn settled, so a missing assistant row means it asked too
    // early, which is a different sentence than a synthesis failure.
    let Some(row) = rows
        .iter()
        .rev()
        .find(|m| m.role == "assistant" && !m.content.trim().is_empty())
    else {
        return JsonRpcResponse::error(
            id,
            error_codes::TASK_NOT_FOUND,
            "this conversation has no answer to speak yet".to_string(),
        );
    };

    // The spoken half is the block the model wrote for the ear; a model that
    // skipped it is still read aloud from the paragraph it led with, exactly
    // like the window's own voice replies (#3092).
    let (answer, spoken_block) = spoken::split(&row.content);
    let speech = match spoken_block {
        Some(text) => text,
        None => spoken::first_paragraph(&answer),
    };
    if speech.trim().is_empty() {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            "the answer has no words to speak".to_string(),
        );
    }

    let audio = match synthesize(&speech, &voice).await {
        Ok(bytes) => bytes,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("Synthesis failed on this crab: {e:#}"),
            );
        }
    };

    // The same durable store the uploads land in, so the agent's prompt already
    // knows the folder and nothing new has to be disclosed to it.
    let Some(path) = crate::channels::persist_channel_attachment_in(
        &crate::channels::channel_attachments_dir(),
        crate::a2a::handler::blob::UPLOAD_PLATFORM,
        "reply.ogg",
        &audio,
    ) else {
        return JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            "could not write the spoken reply".to_string(),
        );
    };

    // The marker goes into the row, not just into this response: it is what
    // makes every later read of the conversation draw a player, and what lets
    // `blob/fetch` serve the clip at all (that method only serves files the
    // session's own rows name). One clip per row: a replay on the peer's side
    // is served from its own cache, so a second marker would only stack
    // players under one answer.
    let marker = format!("\n\n<<AUD:{}>>", path.display());
    // One `if` with a let-chain, which is what clippy's collapsible_if asks for
    // and what the rest of this handler already reads like (#3322).
    if !row.content.contains("<<AUD:")
        && let Err(e) = service.append_content(row.id, &marker).await
    {
        return JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("could not attach the clip to the answer: {e}"),
        );
    }

    JsonRpcResponse::success(
        id,
        serde_json::json!({
            "path": path.display().to_string(),
            "name": path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "reply.ogg".to_string()),
            "bytes": audio.len(),
            "contentBase64": base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                &audio,
            ),
        }),
    )
}

/// Hear one take with this crab's own chain.
pub async fn handle_voice_transcribe(
    id: serde_json::Value,
    params: serde_json::Value,
) -> JsonRpcResponse {
    let p: TranscribeParams = match serde_json::from_value(params) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INVALID_PARAMS,
                format!("Invalid params: {e}"),
            );
        }
    };

    let config = crate::config::Config::current();
    let voice = config.voice_config();
    if !voice.stt_enabled {
        return JsonRpcResponse::error(
            id,
            error_codes::INVALID_PARAMS,
            "speech recognition is off on this crab".to_string(),
        );
    }

    // Reuse the upload path rather than a second decoder: one ceiling, one
    // name sanitiser, one place the store rules live (#3319).
    let path = match crate::a2a::handler::blob::store_upload(
        &crate::channels::channel_attachments_dir(),
        &p.name,
        &p.content_base64,
    ) {
        Ok(path) => path,
        Err(reason) => return JsonRpcResponse::error(id, error_codes::INVALID_PARAMS, reason),
    };

    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return JsonRpcResponse::error(
                id,
                error_codes::INTERNAL_ERROR,
                format!("could not read back the take: {e}"),
            );
        }
    };

    match transcribe(bytes, &voice).await {
        Ok(text) => JsonRpcResponse::success(
            id,
            serde_json::json!({
                "path": path.display().to_string(),
                "text": text,
            }),
        ),
        Err(e) => JsonRpcResponse::error(
            id,
            error_codes::INTERNAL_ERROR,
            format!("Transcription failed on this crab: {e:#}"),
        ),
    }
}
