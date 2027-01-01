//! TinyASR default local STT regression pins (#3576).
//!
//! Dispatch routing, availability gating, default selection and the
//! retained whisper/cloud fallback, plus source pins so a refactor cannot
//! silently drop the TinyAsr arm or flip the default back to whisper.
//! No test downloads or loads model weights: the cfg(test) guard in the
//! engine cache fails fast, exactly like the whisper dispatch tests.

use crate::channels::voice::local_presets::{
    LocalSttEngine, find_local_stt_option, local_stt_options,
};
use crate::channels::voice::service::{
    SttProviderKind, resolve_fallback_chain, resolve_primary_stt,
};
use crate::config::{ProviderConfig, SttMode, TINYASR_MODEL_PRESET, VoiceConfig};

fn local_cfg() -> VoiceConfig {
    VoiceConfig {
        stt_enabled: true,
        stt_mode: SttMode::Local,
        ..VoiceConfig::default()
    }
}

fn groq_cfg(mode: SttMode) -> VoiceConfig {
    VoiceConfig {
        stt_enabled: true,
        stt_mode: mode,
        stt_provider: Some(ProviderConfig {
            api_key: Some("fake-key-for-tests".to_string()),
            ..ProviderConfig::default()
        }),
        ..VoiceConfig::default()
    }
}

#[test]
fn tinyasr_labels_parse_and_round_trip() {
    for label in ["tinyasr", "tiny_asr", "local_tinyasr", " TinyASR "] {
        assert_eq!(
            SttProviderKind::from_label(label),
            Some(SttProviderKind::TinyAsr),
            "label {label:?} must parse to TinyAsr"
        );
    }
    assert_eq!(SttProviderKind::TinyAsr.label(), "tinyasr");
}

#[test]
fn whisper_labels_still_route_to_local() {
    // The whisper engine keeps its labels: explicit presets and the
    // cloud-fallback ladder must not lose the Local kind (#3576).
    for label in ["local", "whisper", "local_whisper"] {
        assert_eq!(
            SttProviderKind::from_label(label),
            Some(SttProviderKind::Local),
            "label {label:?} must still parse to Local (whisper)"
        );
    }
}

#[test]
fn default_local_model_is_tinyasr() {
    assert_eq!(TINYASR_MODEL_PRESET, "tinyasr");
    assert_eq!(VoiceConfig::default().local_stt_model, TINYASR_MODEL_PRESET);
}

#[test]
fn local_mode_default_preset_selects_tinyasr() {
    let primary = resolve_primary_stt(&local_cfg());
    if cfg!(feature = "local-stt-tinyasr") {
        assert_eq!(primary, SttProviderKind::TinyAsr);
    } else {
        // Without the feature the preset cannot route to TinyAsr; the
        // whisper engine stays the local fallback.
        assert_eq!(primary, SttProviderKind::Local);
    }
}

#[test]
fn whisper_preset_still_selects_local_whisper() {
    // An explicit whisper preset must keep routing to the whisper
    // engine even when TinyASR is compiled in.
    let cfg = VoiceConfig {
        local_stt_model: "local-tiny".to_string(),
        ..local_cfg()
    };
    assert_eq!(resolve_primary_stt(&cfg), SttProviderKind::Local);
}

#[test]
fn groq_key_leads_with_tinyasr_in_fallback() {
    // Cloud whisper (Groq) stays the primary when a key is set, and the
    // default local engine joins the fallback ladder behind it.
    let cfg = groq_cfg(SttMode::Local);
    let primary = resolve_primary_stt(&cfg);
    assert_eq!(primary, SttProviderKind::Groq);
    let chain = resolve_fallback_chain(&cfg, primary);
    if cfg!(feature = "local-stt-tinyasr") {
        assert!(chain.contains(&SttProviderKind::TinyAsr));
    }
}

#[test]
fn api_mode_gates_tinyasr_out_of_the_chain() {
    // #1399 shape: the enabled flag gates the local engines. In API
    // mode neither TinyAsr nor whisper may enter the fallback ladder.
    let cfg = groq_cfg(SttMode::Api);
    let primary = resolve_primary_stt(&cfg);
    assert_eq!(primary, SttProviderKind::Groq);
    let chain = resolve_fallback_chain(&cfg, primary);
    assert!(!chain.contains(&SttProviderKind::TinyAsr));
    assert!(!chain.contains(&SttProviderKind::Local));
}

#[test]
fn user_chain_local_entry_resolves_to_the_preset_engine() {
    // A user-written "local" entry must follow the configured preset,
    // not hardcode whisper.
    let cfg = VoiceConfig {
        stt_fallback_chain: vec!["local".to_string()],
        ..local_cfg()
    };
    let primary = resolve_primary_stt(&cfg);
    if cfg!(feature = "local-stt-tinyasr") {
        assert_eq!(primary, SttProviderKind::TinyAsr);
    } else {
        assert_eq!(primary, SttProviderKind::Local);
    }
}

#[test]
fn tinyasr_availability_is_the_feature_flag() {
    // No AVX2 runtime gate: compiled in means available (the upstream
    // crate carries its own scalar fallback).
    assert_eq!(
        crate::channels::voice::tinyasr_stt_available(),
        cfg!(feature = "local-stt-tinyasr")
    );
}

#[tokio::test]
#[cfg(feature = "local-stt-tinyasr")]
async fn tinyasr_dispatch_fails_fast_without_downloading() {
    // The cfg(test) engine guard must bail before any network or model
    // load, and the dispatcher must surface that failure, not hang.
    let cfg = local_cfg();
    let result = crate::channels::voice::service::transcribe(vec![0u8; 64], &cfg).await;
    let err = result.expect_err("undownloaded pack must fail in test mode");
    let msg = format!("{err:#}");
    assert!(msg.contains("not downloaded"), "unexpected error: {msg}");
    assert!(msg.contains("test mode"), "unexpected error: {msg}");
}

#[test]
fn picker_lists_tinyasr_first() {
    let options = local_stt_options();
    if cfg!(feature = "local-stt-tinyasr") {
        let first = options.first().expect("tinyasr option must exist");
        assert_eq!(first.engine, LocalSttEngine::TinyAsr);
        assert_eq!(first.id, TINYASR_MODEL_PRESET);
        let found = find_local_stt_option(TINYASR_MODEL_PRESET).expect("preset id resolves");
        assert_eq!(found.engine, LocalSttEngine::TinyAsr);
        if cfg!(feature = "local-stt") {
            assert!(options.len() > 1, "whisper presets must follow tinyasr");
            assert!(
                options[1..]
                    .iter()
                    .all(|o| o.engine == LocalSttEngine::Whisper),
                "only whisper presets may follow the tinyasr row"
            );
        }
    } else {
        assert!(options.iter().all(|o| o.engine == LocalSttEngine::Whisper));
    }
}

#[test]
fn dispatch_source_pins() {
    let src = include_str!("../channels/voice/service.rs");
    // The try_stt dispatch arm and its availability gate.
    assert!(src.contains("SttProviderKind::TinyAsr =>"));
    assert!(src.contains("tinyasr_stt_available()"));
    // Label parsing for both engines.
    assert!(src.contains("\"tinyasr\" | \"tiny_asr\" | \"local_tinyasr\""));
    assert!(src.contains("\"local\" | \"whisper\" | \"local_whisper\""));
    // Preset-driven local engine selection.
    assert!(src.contains("fn local_engine_kind"));
    assert!(src.contains("crate::config::TINYASR_MODEL_PRESET"));
    // Startup preload lane for the default engine.
    assert!(src.contains("pub async fn preload_local_tinyasr"));
}

#[test]
fn availability_source_pin() {
    let src = include_str!("../channels/voice/availability.rs");
    assert!(src.contains(
        "pub fn tinyasr_stt_available() -> bool {\n    cfg!(feature = \"local-stt-tinyasr\")\n}"
    ));
}

#[test]
fn default_source_pins() {
    let src = include_str!("../config/types.rs");
    assert!(src.contains("pub const TINYASR_MODEL_PRESET: &str = \"tinyasr\";"));
    assert!(src.contains(
        "fn default_local_stt_model() -> String {\n    TINYASR_MODEL_PRESET.to_string()\n}"
    ));
}

#[test]
fn cargo_feature_pins() {
    let src = include_str!("../../Cargo.toml");
    // Default build ships the TinyASR engine.
    assert!(src.contains("\"local-stt\", \"local-stt-tinyasr\""));
    assert!(src.contains("local-stt-tinyasr = [\"dep:tinyasr\""));
    // Apache-2.0 GitHub pin: crates.io 0.1.0 is GPL-3.0 and must never
    // be substituted.
    assert!(src.contains("rev = \"c2e03f26442ab2e4b9e14c3919a85eede2f86d84\""));
}

#[test]
fn engine_source_pins() {
    let src = include_str!("../channels/voice/tinyasr.rs");
    // tinylid language detection, VAD binding, shared lid cache.
    assert!(src.contains("lid.detect(&audio_16k, &langs)"));
    assert!(src.contains("lid.set_vad(&vad_bytes)"));
    assert!(src.contains("const TINYLID_FILE: &str = \"tinylid.bin\";"));
    // Transcript with language and per-word timestamps.
    assert!(src.contains("pub struct Transcript"));
    assert!(src.contains("pub language: String"));
    assert!(src.contains("pub words: Vec<tinyasr::Word>"));
    assert!(src.contains("transcription.finish()"));
}

#[test]
fn preload_ui_source_pin() {
    let src = include_str!("../cli/ui.rs");
    assert!(src.contains("preload_local_tinyasr"));
}
