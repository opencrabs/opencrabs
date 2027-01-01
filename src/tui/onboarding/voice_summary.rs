//! The active voice receipt shared by the terminal and desktop chat surfaces.

use crate::channels::voice::service::{
    SttProviderKind, TtsProviderKind, resolve_primary_stt, resolve_primary_tts,
};
use crate::config::{Config, VoiceConfig};

/// Name the primary STT and TTS engines the dispatcher will actually use.
/// No key, URL, or fallback secret belongs in this chat-facing line.
pub fn active_voice_summary(config: &Config) -> String {
    let voice = config.voice_config();
    let stt = if voice.stt_enabled {
        stt_summary(&voice)
    } else {
        "Off".to_string()
    };
    let tts = if voice.tts_enabled {
        tts_summary(&voice)
    } else {
        "Off".to_string()
    };
    format!("Voice active: STT: {stt} | TTS: {tts}")
}

fn stt_summary(voice: &VoiceConfig) -> String {
    match resolve_primary_stt(voice) {
        SttProviderKind::Voicebox => "Voicebox".to_string(),
        SttProviderKind::OpenAiCompatible => format!(
            "OpenAI-compatible STT ({})",
            value(voice.stt_model.as_deref(), "model not set")
        ),
        SttProviderKind::Groq => format!(
            "Groq Whisper ({})",
            value(voice.stt_model.as_deref(), "whisper-large-v3-turbo")
        ),
        SttProviderKind::Local => format!("Whisper ({})", voice.local_stt_model),
        SttProviderKind::TinyAsr => "TinyASR (local)".to_string(),
    }
}

fn tts_summary(voice: &VoiceConfig) -> String {
    match resolve_primary_tts(voice) {
        TtsProviderKind::Voicebox => format!(
            "Voicebox TTS (engine {}, profile {})",
            value(Some(voice.voicebox_tts_engine.as_str()), "not set"),
            value(Some(voice.voicebox_tts_profile_id.as_str()), "not set")
        ),
        TtsProviderKind::OpenAiCompatible => format!(
            "OpenAI-compatible TTS ({}, voice {})",
            voice.tts_model, voice.tts_voice
        ),
        TtsProviderKind::OpenAi => format!(
            "OpenAI TTS ({}, voice {})",
            voice.tts_model, voice.tts_voice
        ),
        TtsProviderKind::Local if voice.local_tts_engine.eq_ignore_ascii_case("kokoro") => {
            format!("Kokoro TTS (voice {})", voice.local_tts_voice)
        }
        TtsProviderKind::Local => format!("Piper TTS (voice {})", voice.local_tts_voice),
    }
}

fn value<'a>(field: Option<&'a str>, fallback: &'a str) -> &'a str {
    field
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback)
}
