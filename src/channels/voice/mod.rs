//! Voice Processing Module
//!
//! Speech-to-text and text-to-speech services.
//! Supports:
//! - API-based STT (Groq Whisper, OpenAI-compatible, Voicebox)
//! - Local STT (rwhisper, TinyASR)
//! - API-based TTS (OpenAI, OpenAI-compatible, Voicebox)
//! - Local TTS (Piper, Kokoro)
//!
//! This file is declarations only — no function definitions live here
//! (CONTRIBUTING.md); [`availability`] holds the local-backend probes.

mod availability;
pub mod openai_stt;
pub mod openai_tts;
pub(crate) mod preview;
pub mod voicebox_stt;
pub mod voicebox_tts;

// Shared audio decode/resample helpers for the local STT engines. Gated on
// either engine so a TinyASR-only build still decodes voice notes (#3576).
#[cfg(any(feature = "local-stt", feature = "local-stt-tinyasr"))]
pub(crate) mod audio;

#[cfg(feature = "local-stt")]
pub mod local_whisper;

// The unified local STT picker list (#3576): TinyASR plus whisper presets,
// feature-aware, shared by onboarding, /voice and the desktop window.
pub mod local_presets;

#[cfg(feature = "local-stt-tinyasr")]
pub mod tinyasr;

#[cfg(feature = "local-stt-tinyasr")]
pub mod live;

#[cfg(feature = "local-tts")]
pub mod kokoro_tts;
#[cfg(feature = "local-tts")]
pub mod local_tts;

// The OGG/Opus encoder is shared: the channel replies encode with it, and the
// window records with it. Gated on either feature so a GUI build without Piper
// still gets a playable voice note.
#[cfg(any(feature = "local-tts", feature = "gui"))]
pub mod opus;

pub mod text_cleanup;

// The spoken summary a voice turn answers with, kept out of the `local-tts`
// gate because every provider reads it.
pub mod spoken;

pub(crate) mod service;

pub use service::transcribe_with_language;
pub use service::{
    format_tts_runtime_error, format_tts_setup_error, synthesize, synthesize_speech, transcribe,
    transcribe_audio,
};

#[cfg(feature = "local-stt")]
pub use service::{preload_local_whisper, transcribe_audio_local};

#[cfg(feature = "local-stt-tinyasr")]
pub use service::{preload_local_tinyasr, transcribe_audio_tinyasr};

#[cfg(feature = "local-stt-tinyasr")]
pub use live::{LiveCaption, LiveTranscription};

pub use availability::{local_stt_available, local_tts_available, tinyasr_stt_available};
