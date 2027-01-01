//! Local STT via TinyASR (Telegram's zero-dependency INT4 Zipformer, #3576).
//!
//! Language-pack download/cache and the transcription engine. Gated behind
//! the `local-stt-tinyasr` feature flag.
//!
//! TinyASR recognizes in exactly one language per session. A pack file names
//! the languages it carries (`Models::langs`); the default pack covers
//! English, Spanish, Italian and Portuguese in one ~35 MB download. Silero
//! VAD ships alongside the packs: the recognizer runs it incrementally on
//! every transcription, and tinylid (the shared language-ID model) uses it
//! to hear only speech. tinylid picks the session language among the pack's
//! languages, one language per voice note.
//!
//! The crate is pinned to the Apache-2.0 GitHub revision: crates.io 0.1.0 is
//! GPL-3.0-or-later, incompatible with this crate's MIT license.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::audio::{clean_transcript, decode_audio, resample};

// ─── Model files ────────────────────────────────────────────────────────────

/// Hugging Face directory holding every TinyASR model file.
const HF_MODELS_BASE: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models";

/// Default language pack: en + es + it + pt in one file (~35 MB gzipped).
pub const DEFAULT_PACK: &str = "en-es-it-pt";

/// Silero VAD, required by `Models::load_file` next to every pack.
const VAD_FILE: &str = "silero_vad.onnx";

/// tinylid language-ID model, shared by every pack.
const TINYLID_FILE: &str = "tinylid.bin";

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

/// Shared tinylid path inside the cache.
pub fn tinylid_path() -> PathBuf {
    tinyasr_dir().join(TINYLID_FILE)
}

/// URL of a pack's gzipped download.
fn pack_url(pack: &str) -> String {
    format!("{HF_MODELS_BASE}/{pack}.tzf.gz")
}

/// URL of the gzipped VAD download.
fn vad_url() -> String {
    format!("{HF_MODELS_BASE}/{VAD_FILE}.gz")
}

/// URL of the gzipped tinylid download.
fn tinylid_url() -> String {
    format!("{HF_MODELS_BASE}/{TINYLID_FILE}.gz")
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

/// Download a language pack with progress, plus the shared VAD and tinylid
/// files when missing. Files arrive gzipped; each is decompressed and
/// renamed into place.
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
    let lid = dir.join(TINYLID_FILE);
    if !is_file_ready(&lid) {
        download_gunzip(&tinylid_url(), &lid, &progress_tx).await?;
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
    use std::io::Write;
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
        output
            .flush()
            .context("Failed to flush decompressed file")?;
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

/// Local TinyASR transcription engine: one loaded pack plus the shared
/// tinylid language-ID model. Each transcription detects its own language
/// (one language per session) and reports word timestamps.
pub struct LocalTinyAsr {
    models: Arc<tinyasr::Models>,
    /// tinylid, shared by every pack. `None` when it failed to load: the
    /// session then falls back to the pack's first language.
    lid: Option<Arc<tinyasr::lid::Model>>,
    pack: String,
}

impl LocalTinyAsr {
    /// Load a pack, downloading it (and the shared VAD + tinylid) on first
    /// use. A pack cached before tinylid shipped gets the file fetched here.
    pub async fn new(pack: &str) -> Result<Self> {
        if !is_pack_downloaded(pack) {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            download_pack(pack, tx).await?;
        }
        let lid_file = tinylid_path();
        if !is_file_ready(&lid_file) {
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            download_gunzip(&tinylid_url(), &lid_file, &tx).await?;
        }
        let pack_file = pack_path(pack);
        let vad_file = vad_path();
        tracing::info!("Local STT: loading TinyASR pack '{pack}'...");
        let (models, lid) = tokio::task::spawn_blocking(
            move || -> Result<(tinyasr::Models, Option<tinyasr::lid::Model>)> {
                let mut models = tinyasr::Models::load_file(&pack_file, &vad_file)
                    .map_err(|e| anyhow::anyhow!("Failed to load TinyASR pack: {e}"))?;
                let threads = std::thread::available_parallelism()
                    .map(|n| n.get().min(MAX_THREADS))
                    .unwrap_or(1);
                models.set_threads(threads);
                // A broken tinylid degrades to the pack's first language
                // instead of killing voice input.
                let lid = match load_tinylid(&lid_file, &vad_file, threads) {
                    Ok(lid) => Some(lid),
                    Err(e) => {
                        tracing::warn!(
                            "tinylid unavailable ({e:#}); TinyASR sessions fall back \
                             to the pack's first language"
                        );
                        None
                    }
                };
                Ok((models, lid))
            },
        )
        .await
        .context("TinyASR load task failed")??;
        tracing::info!(
            "Local STT: TinyASR pack '{pack}' loaded ({:?})",
            models.langs()
        );
        Ok(Self {
            models: Arc::new(models),
            lid: lid.map(Arc::new),
            pack: pack.to_string(),
        })
    }

    /// The pack this engine loaded.
    pub fn pack(&self) -> &str {
        &self.pack
    }

    /// The loaded models, shared read-only with a streaming session (#3578).
    ///
    /// `Models` is read-only, so one loaded pack serves the batch path and any
    /// number of live sessions at once. The caller keeps the Arc alive for as
    /// long as the session borrows it.
    pub fn models(&self) -> Arc<tinyasr::Models> {
        Arc::clone(&self.models)
    }

    /// Pick the one language a session runs in, from the first ~1s of audio.
    ///
    /// Same rule as the batch path: tinylid's answer when it hears speech it
    /// can place among the pack's languages, else the pack's first language.
    /// Sync, so a live worker can call it before opening its `Session`.
    pub fn pick_session_language(&self, audio_16k: &[f32]) -> String {
        let langs = self.models.langs();
        let detected = self
            .lid
            .as_ref()
            .and_then(|lid| lid.detect(audio_16k, &langs));
        pick_language(detected.as_ref(), &langs)
    }

    /// Transcribe OGG/Opus or WAV audio bytes. tinylid picks the session
    /// language among the pack's languages (one language per session); the
    /// pack's first language is the fallback when tinylid hears no speech
    /// it can place. Returns the cleaned text, the language the session ran
    /// in, and every decoded word with its timestamps.
    pub async fn transcribe(&self, audio_bytes: &[u8]) -> Result<Transcript> {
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
        let lid = self.lid.as_ref().map(Arc::clone);
        let transcript = tokio::task::spawn_blocking(move || -> Result<Transcript> {
            let langs = models.langs();
            let detected = lid.as_ref().and_then(|lid| lid.detect(&audio_16k, &langs));
            if let Some((code, prob)) = &detected {
                tracing::info!("tinylid heard '{code}' (p={prob:.2})");
            }
            let lang = pick_language(detected.as_ref(), &langs);
            let mut transcription =
                tinyasr::Transcription::new(&models, &lang, tinyasr::DEFAULT_BEAM)
                    .map_err(|e| anyhow::anyhow!("TinyASR session: {e}"))?;
            transcription.push(&audio_16k);
            transcription.finish();
            let pieces: Vec<Vec<tinyasr::Word>> = transcription.collect();
            Ok(assemble_transcript(pieces, lang))
        })
        .await
        .context("TinyASR transcription task failed")??;

        tracing::info!(
            "Local STT: TinyASR transcribed {} chars in '{}' ({} words)",
            transcript.text.len(),
            transcript.language,
            transcript.words.len()
        );
        Ok(transcript)
    }
}

/// A finished TinyASR transcription: cleaned text, the one language the
/// session ran in, and every decoded word with its timestamps (seconds
/// from the start of the audio).
#[derive(Debug, Clone)]
pub struct Transcript {
    pub text: String,
    pub language: String,
    pub words: Vec<tinyasr::Word>,
}

/// Load tinylid and bind the same Silero VAD the recognizer uses, so
/// detection hears speech and not the silence around it.
fn load_tinylid(lid_file: &Path, vad_file: &Path, threads: usize) -> Result<tinyasr::lid::Model> {
    let mut lid = tinyasr::lid::Model::from_file(lid_file)
        .map_err(|e| anyhow::anyhow!("tinylid load: {e}"))?;
    let vad_bytes = std::fs::read(vad_file).context("Failed to read Silero VAD for tinylid")?;
    lid.set_vad(&vad_bytes)
        .map_err(|e| anyhow::anyhow!("tinylid VAD: {e}"))?;
    lid.set_threads(threads);
    Ok(lid)
}

/// One language per session: tinylid's answer when it heard speech it can
/// place among the pack's languages, else the pack's first language.
fn pick_language(detected: Option<&(String, f32)>, langs: &[&str]) -> String {
    match detected {
        Some((lang, _)) => lang.clone(),
        None => langs
            .first()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "en".to_string()),
    }
}

/// Flatten the decoded pieces into a transcript, keeping word timestamps.
fn assemble_transcript(pieces: Vec<Vec<tinyasr::Word>>, language: String) -> Transcript {
    let text = clean_transcript(&join_words(pieces.iter().cloned()));
    let words = pieces.into_iter().flatten().collect();
    Transcript {
        text,
        language,
        words,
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

    #[test]
    fn tinylid_url_points_at_the_gzipped_hf_file() {
        assert!(tinylid_url().ends_with("/tinylid.bin.gz"));
    }

    #[test]
    fn pick_language_prefers_tinylid_and_falls_back_to_the_first_pack_language() {
        let langs = ["en", "es", "it", "pt"];
        let detected = ("pt".to_string(), 0.91);
        assert_eq!(pick_language(Some(&detected), &langs), "pt");
        assert_eq!(pick_language(None, &langs), "en");
        assert_eq!(pick_language(None, &[]), "en");
    }

    #[test]
    fn assemble_transcript_keeps_word_timestamps_and_cleans_text() {
        let pieces = vec![vec![
            tinyasr::Word {
                text: "Hello".to_string(),
                start: 0.0,
                end: 0.4,
                join: false,
            },
            tinyasr::Word {
                text: ",".to_string(),
                start: 0.4,
                end: 0.45,
                join: true,
            },
            tinyasr::Word {
                text: "world".to_string(),
                start: 0.6,
                end: 1.0,
                join: false,
            },
        ]];
        let transcript = assemble_transcript(pieces, "en".to_string());
        assert_eq!(transcript.text, "Hello, world");
        assert_eq!(transcript.language, "en");
        assert_eq!(transcript.words.len(), 3);
        assert_eq!(transcript.words[2].start, 0.6);
        assert_eq!(transcript.words[2].end, 1.0);
        assert!(transcript.words[1].join);
    }
}
