//! The local STT engines onboarding and /voice offer (#3576).
//!
//! One list across every surface: TinyASR first (the default local
//! engine), then the whisper presets when `local-stt` is compiled in.
//! The pickers index into this list and the config model ID is the
//! option's `id`, so the terminal, the window and the dispatcher cannot
//! drift apart.

use anyhow::Result;

/// Which engine runs a local STT option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSttEngine {
    TinyAsr,
    Whisper,
}

/// A selectable local STT engine in the onboarding and /voice pickers.
#[derive(Debug, Clone)]
pub struct LocalSttOption {
    /// Config model ID written to providers.stt.local.model.
    pub id: &'static str,
    /// Human label for the picker row.
    pub label: &'static str,
    /// Approximate download size for the picker row.
    pub size_label: &'static str,
    /// The engine that runs this option.
    pub engine: LocalSttEngine,
}

impl LocalSttOption {
    /// Lowercase engine name for save reviews and confirm dialogs.
    pub fn engine_word(&self) -> &'static str {
        match self.engine {
            LocalSttEngine::TinyAsr => "tinyasr",
            LocalSttEngine::Whisper => "whisper",
        }
    }
}

/// Progress of a local STT download, whichever engine runs it. Same
/// shape as the engines' own progress types so picker lanes stay
/// unchanged.
#[derive(Debug, Clone)]
pub struct LocalSttProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub done: bool,
    pub error: Option<String>,
}

/// The local STT options this build offers, in picker order. TinyASR
/// leads because it is the default local engine (#3576); whisper sizes
/// follow when their feature is compiled in. Empty when neither is.
pub fn local_stt_options() -> Vec<LocalSttOption> {
    let mut options = Vec::new();
    #[cfg(feature = "local-stt-tinyasr")]
    options.push(LocalSttOption {
        id: crate::config::TINYASR_MODEL_PRESET,
        label: "TinyASR (Multilingual, INT4)",
        size_label: "~35 MB",
        engine: LocalSttEngine::TinyAsr,
    });
    #[cfg(feature = "local-stt")]
    for preset in super::local_whisper::LOCAL_MODEL_PRESETS {
        options.push(LocalSttOption {
            id: preset.id,
            label: preset.label,
            size_label: preset.size_label,
            engine: LocalSttEngine::Whisper,
        });
    }
    options
}

/// Look up an option by its config model ID.
pub fn find_local_stt_option(id: &str) -> Option<LocalSttOption> {
    local_stt_options().into_iter().find(|o| o.id == id)
}

/// Whether the option's model files are fully on disk.
pub fn is_local_stt_downloaded(option: &LocalSttOption) -> bool {
    match option.engine {
        LocalSttEngine::TinyAsr => {
            #[cfg(feature = "local-stt-tinyasr")]
            {
                super::tinyasr::is_pack_downloaded(super::tinyasr::DEFAULT_PACK)
            }
            #[cfg(not(feature = "local-stt-tinyasr"))]
            {
                false
            }
        }
        LocalSttEngine::Whisper => {
            #[cfg(feature = "local-stt")]
            {
                super::local_whisper::find_local_model(option.id)
                    .is_some_and(super::local_whisper::is_model_downloaded)
            }
            #[cfg(not(feature = "local-stt"))]
            {
                false
            }
        }
    }
}

/// Download the option's model files with progress, whichever engine it
/// names. The engine's own progress channel is forwarded into the
/// unified one so picker lanes keep their shape.
pub async fn download_local_stt(
    option: &LocalSttOption,
    progress_tx: tokio::sync::mpsc::UnboundedSender<LocalSttProgress>,
) -> Result<()> {
    match option.engine {
        LocalSttEngine::TinyAsr => {
            #[cfg(feature = "local-stt-tinyasr")]
            {
                use super::tinyasr::DownloadProgress as TinyAsrProgress;
                let (engine_tx, mut engine_rx) =
                    tokio::sync::mpsc::unbounded_channel::<TinyAsrProgress>();
                tokio::spawn(async move {
                    while let Some(p) = engine_rx.recv().await {
                        let _ = progress_tx.send(LocalSttProgress {
                            downloaded: p.downloaded,
                            total: p.total,
                            done: p.done,
                            error: p.error,
                        });
                    }
                });
                super::tinyasr::download_pack(super::tinyasr::DEFAULT_PACK, engine_tx).await?;
                Ok(())
            }
            #[cfg(not(feature = "local-stt-tinyasr"))]
            {
                let _ = progress_tx;
                anyhow::bail!("TinyASR STT feature not compiled in")
            }
        }
        LocalSttEngine::Whisper => {
            #[cfg(feature = "local-stt")]
            {
                use super::local_whisper::DownloadProgress as WhisperProgress;
                let preset = super::local_whisper::find_local_model(option.id)
                    .ok_or_else(|| anyhow::anyhow!("Unknown local STT model: {}", option.id))?;
                let (engine_tx, mut engine_rx) =
                    tokio::sync::mpsc::unbounded_channel::<WhisperProgress>();
                tokio::spawn(async move {
                    while let Some(p) = engine_rx.recv().await {
                        let _ = progress_tx.send(LocalSttProgress {
                            downloaded: p.downloaded,
                            total: p.total,
                            done: p.done,
                            error: p.error,
                        });
                    }
                });
                super::local_whisper::download_model(preset, engine_tx).await?;
                Ok(())
            }
            #[cfg(not(feature = "local-stt"))]
            {
                let _ = progress_tx;
                anyhow::bail!("Local STT feature not compiled in")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_match_the_compiled_features() {
        let options = local_stt_options();
        let has_tinyasr = options.iter().any(|o| o.engine == LocalSttEngine::TinyAsr);
        assert_eq!(has_tinyasr, cfg!(feature = "local-stt-tinyasr"));
        let has_whisper = options.iter().any(|o| o.engine == LocalSttEngine::Whisper);
        assert_eq!(has_whisper, cfg!(feature = "local-stt"));
    }

    #[cfg(feature = "local-stt-tinyasr")]
    #[test]
    fn tinyasr_leads_the_picker() {
        let options = local_stt_options();
        assert_eq!(options[0].id, crate::config::TINYASR_MODEL_PRESET);
        assert_eq!(options[0].engine, LocalSttEngine::TinyAsr);
    }

    #[test]
    fn find_round_trips_every_option_id() {
        for option in local_stt_options() {
            let found = find_local_stt_option(option.id).expect("option id must resolve");
            assert_eq!(found.id, option.id);
            assert_eq!(found.engine, option.engine);
        }
    }
}
