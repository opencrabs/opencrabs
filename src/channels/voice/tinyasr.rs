//! Local STT via TinyASR (Telegram's zero-dependency INT4 Zipformer, #3576).
//!
//! Language-pack download/cache and the transcription engine. Gated behind
//! the `local-stt-tinyasr` feature flag.
//!
//! TinyASR recognizes in exactly one language per session. A pack file names
//! the languages it carries (`Models::langs`); the default pack covers
//! English, Spanish, Italian and Portuguese in one ~35 MB download. Silero
//! VAD ships alongside the packs and is required to load one. tinylid
//! language ID and pack selection are wired by the STT dispatcher.
//!
//! The crate is pinned to the Apache-2.0 GitHub revision: crates.io 0.1.0 is
//! GPL-3.0-or-later, incompatible with this crate's MIT license.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::audio::{clean_transcript, decode_audio, resample};

// ─── Model files ────────────────────────────────────────────────────────────

/// Hugging Face directory holding every TinyASR model file.
const HF_MODELS_BASE: &str =
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models";

/// Default language pack: en + es + it + pt in one file (~35 MB gzipped).
pub const DEFAULT_PACK: &str = "en-es-it-pt";

/// Silero VAD, required by `Models::load_file` next to every pack.
const VAD_FILE: &str = "silero_vad.onnx";

/// Cap for the decoder thread pool. Upstream defaults to 1; four keeps a
/// voice note fast without eating a shared machine.
const MAX_THREADS: usize = 4;

/// Download progress info sent via channel.
#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub done: bool,
    pub error: Option<String>,
}

// ─── Paths & checks ─────────────────────────────────────────────────────────

/// Directory where TinyASR packs and the shared VAD file are stored.
pub fn tinyasr_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("opencrabs").join("models").join("tinyasr");
    std::fs::create_dir_all(&dir).ok();
    dir
}

/// Uncompressed pack path (`.tzf`) inside the cache.
pub fn pack_path(pack: &str) -> PathBuf {
    tinyasr_dir().join(format!("{pack}.tzf"))
}

/// Shared Silero VAD path inside the cache.
pub fn vad_path() -> PathBuf {
    tinyasr_dir().join(VAD_FILE)
}

/// URL of a pack's gzipped download.
fn pack_url(pack: &str) -> String {
    format!("{HF_MODELS_BASE}/{pack}.tzf.gz")
}

/// URL of the gzipped VAD download.
fn vad_url() -> String {
    format!("{HF_MODELS_BASE}/{VAD_FILE}.gz")
}

/// A cached artifact is ready only when it exists and is not empty, so an
/// interrupted fetch never paints as downloaded.
fn is_file_ready(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.len() > 0,
        Err(_) => false,
    }
}

/// Whether a pack and the shared VAD are both on disk.
pub fn is_pack_downloaded(pack: &str) -> bool {
    is_file_ready(&pack_path(pack)) && is_file_ready(&vad_path())
}

// ─── Download ───────────────────────────────────────────────────────────────

/// Download a language pack (and the shared VAD if missing) with progress.
/// Files arrive gzipped; each is decompressed and renamed into place.
pub async fn download_pack(
    pack: &str,
    progress_tx: tokio::sync::mpsc::UnboundedSender<DownloadProgress>,
) -> Result<PathBuf> {
    let dir = tinyasr_dir();
    let dest = dir.join(format!("{pack}.tzf"));
    if !is_file_ready(&dest) {
        download_gunzip(&pack_url(pack), &dest, &progress_tx).await?;
    }
    let vad = dir.join(VAD_FILE);
    if !is_file_ready(&vad) {
        download_gunzip(&vad_url(), &vad, &progress_tx).await?;
    }
    let _ = progress_tx.send(DownloadProgress {
        downloaded: 0,
        total: None,
        done: true,
        error: None,
    });
    tracing::info!("TinyASR pack '{pack}' ready in {}", dir.display());
    Ok(dest)
}

/// Download a gzipped file, decompress it, and rename it into place. The
/// compressed bytes land in `.gz.part`, the decoded file in `.part`; a crash
/// mid-way leaves neither final name half-written.
async fn download_gunzip(
    url: &str,
    dest: &Path,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<DownloadProgress>,
) -> Result<()> {
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;

    let gz_part = dest.with_extension("gz.part");
    let part = dest.with_extension("part");

    tracing::info!("Downloading {} to {}", url, dest.display());

    let response = reqwest::get(url)
        .await
        .context("Failed to start download")?;
    if !response.status().is_success() {
        anyhow::bail!("Download failed: HTTP {} ({url})", response.status());
    }

    let total = response.content_length();
    let mut stream = response.bytes_stream();
    let mut file = tokio::fs::File::create(&gz_part)
        .await
        .context("Failed to create temp file")?;
    let mut downloaded: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("Download stream error")?;
        file.write_all(&chunk)
            .await
            .context("Failed to write chunk")?;
        downloaded += chunk.len() as u64;
        let _ = progress_tx.send(DownloadProgress {
            downloaded,
            total,
            done: false,
            error: None,
        });
    }
    file.flush().await?;
    drop(file);

    // Decompress off the async runtime: a 35 MB pack is real CPU work.
    let gz_part_clone = gz_part.clone();
    let part_clone = part.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let input =
            std::fs::File::open(&gz_part_clone).context("Failed to open downloaded gzip")?;
        let mut output =
            std::fs::File::create(&part_clone).context("Failed to create temp file")?;
        let mut decoder = flate2::read::GzDecoder::new(input);
        std::io::copy(&mut decoder, &mut output).context("Failed to decompress model file")?;
        output.flush().context("Failed to flush decompressed file")?;
        Ok(())
    })
    .await
    .context("Decompression task failed")??;

    tokio::fs::rename(&part, dest)
        .await
        .context("Failed to rename downloaded file")?;
    let _ = tokio::fs::remove_file(&gz_part).await;
    Ok(())
}

// ─── Transcription engine ───────────────────────────────────────────────────

/// Local TinyASR transcription engine: one loaded pack, one language per
/// transcription call.
pub struct LocalTinyAsr {
    models: Arc<tinyasr::Models>,
    pack: String,
}

impl LocalTinyAsr {
    /// Load a pack, downloading it (and the shared VAD) on first use.
    pub async fn new(pack: &str) -> Result<Self> {
        if !is_pack_downloaded(pack) {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            download_pack(pack, tx).await?;
        }
        let pack_file = pack_path(pack);
        let vad_file = vad_path();
        tracing::info!("Local STT: loading TinyASR pack '{pack}'...");
        let models = tokio::task::spawn_blocking(move || -> Result<tinyasr::Models> {
            let mut models = tinyasr::Models::load_file(&pack_file, &vad_file)
                .map_err(|e| anyhow::anyhow!("Failed to load TinyASR pack: {e}"))?;
            let threads = std::thread::available_parallelism()
                .map(|n| n.get().min(MAX_THREADS))
                .unwrap_or(1);
            models.set_threads(threads);
            Ok(models)
        })
        .await
        .context("TinyASR load task failed")??;
        tracing::info!(
            "Local STT: TinyASR pack '{pack}' loaded ({:?})",
            models.langs()
        );
        Ok(Self {
            models: Arc::new(models),
            pack: pack.to_string(),
        })
    }

    /// The pack this engine loaded.
    pub fn pack(&self) -> &str {
        &self.pack
    }

    /// The languages the loaded pack carries, in its own order.
    pub fn langs(&self) -> Vec<String> {
        self.models
            .langs()
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    /// Transcribe OGG/Opus or WAV audio bytes to text in `lang` (one of the
    /// pack's languages; a plain subtag picks the pack's first variant).
    pub async fn transcribe(&self, audio_bytes: &[u8], lang: &str) -> Result<String> {
        let (samples, sample_rate) = decode_audio(audio_bytes)?;
        if samples.is_empty() {
            anyhow::bail!("No audio samples decoded");
        }

        let mut audio_16k = if sample_rate == tinyasr::SAMPLE_RATE {
            samples
        } else {
            resample(&samples, sample_rate, tinyasr::SAMPLE_RATE)?
        };
        // Sanitize: replace NaN/Inf with 0.0 so a corrupt decode never
        // reaches the kernels.
        for s in audio_16k.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
        }

        let models = Arc::clone(&self.models);
        let lang = lang.to_string();
        let text = tokio::task::spawn_blocking(move || -> Result<String> {
            let mut transcription =
                tinyasr::Transcription::new(&models, &lang, tinyasr::DEFAULT_BEAM)
                    .map_err(|e| anyhow::anyhow!("TinyASR session: {e}"))?;
            transcription.push(&audio_16k);
            transcription.finish();
            Ok(join_words(transcription))
        })
        .await
        .context("TinyASR transcription task failed")??;

        let cleaned = clean_transcript(&text);
        tracing::info!("Local STT: TinyASR transcribed {} chars", cleaned.len());
        Ok(cleaned)
    }
}

/// Join decoded pieces into running text. `Word::join` marks a word written
/// without a space before it (Chinese characters, Khmer syllables, attached
/// punctuation); everything else gets one space.
pub(crate) fn join_words(pieces: impl Iterator<Item = Vec<tinyasr::Word>>) -> String {
    let mut text = String::new();
    for words in pieces {
        for word in words {
            if !word.join && !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&word.text);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, join: bool) -> tinyasr::Word {
        tinyasr::Word {
            text: text.to_string(),
            start: 0.0,
            end: 0.0,
            join,
        }
    }

    #[test]
    fn pack_url_points_at_the_gzipped_hf_file() {
        let expected = concat!(
            "https://huggingface.co/TelegramMessenger/TinyASR/",
            "resolve/main/models/en-es-it-pt.tzf.gz"
        );
        assert_eq!(pack_url(DEFAULT_PACK), expected);
        assert!(vad_url().ends_with("/silero_vad.onnx.gz"));
    }

    #[test]
    fn join_words_spaces_latin_and_glues_join_marked_words() {
        let pieces = vec![
            vec![word("Hello", false), word(",", true), word("world", false)],
            vec![word("Olá", false), word("mundo", false)],
        ];
        assert_eq!(join_words(pieces.into_iter()), "Hello, world Olá mundo");
    }

    #[test]
    fn join_words_empty_pieces_stay_empty() {
        let empty: Vec<Vec<tinyasr::Word>> = Vec::new();
        assert_eq!(join_words(empty.into_iter()), "");
    }
}