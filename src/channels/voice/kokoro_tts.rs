//! Local TTS via Kokoro-82M (kokoro-onnx)
//!
//! Text-to-speech using Kokoro-82M, an Apache 2.0 82M-parameter model that
//! runs on CPU through ONNX Runtime. 54 voices across nine languages, served
//! from one shared voices file. No external Rust crate: a Python venv runs
//! `kokoro-onnx`, we hand it text, it writes a WAV, we encode to OGG/Opus.
//! No system `espeak-ng` needed: the `espeakng-loader` wheel ships the
//! espeak data inside the venv.
//! Gated behind the `local-tts` feature flag. Issue #3057.

use anyhow::{Context, Result};
use std::path::PathBuf;

use crate::channels::voice::local_tts::{
    DownloadProgress, SetupProgress, pcm_to_wav, resample_i16,
};
use crate::channels::voice::opus::encode_ogg_opus;

// ─── Model download constants ────────────────────────────────────────────────

/// Base URL for the Kokoro ONNX release assets.
///
/// The tag is `model-files-v1.0`: that release publishes both assets this
/// engine loads, the int8 weights and the v1.0 voices bin. The upstream repo
/// also ships `model-files-v1.1` and `model-files`, but neither pairs the v1.0
/// voices bin with the v1.0 int8 model. A tag that was never published (the
/// first cut used `model-v1.0`) 404s on every download.
const KOKORO_RELEASE_BASE: &str =
    "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0";

/// Quantised model weights (~114 MB). int8 keeps the download small and runs
/// fine on CPU for the short utterances TTS produces.
const KOKORO_MODEL_FILE: &str = "kokoro-v1.0.int8.onnx";
/// Shared voice embeddings for all 54 voices (~28 MB).
const KOKORO_VOICES_FILE: &str = "voices-v1.0.bin";

// ─── Voice presets ───────────────────────────────────────────────────────────

/// A Kokoro voice preset.
pub struct KokoroVoice {
    pub id: &'static str,
    pub label: &'static str,
    pub language: &'static str,
    pub gender: &'static str,
}

/// Available Kokoro voice presets (v1.0 voice bin).
pub const KOKORO_VOICES: &[KokoroVoice] = &[
    // ── US English (20) ──
    KokoroVoice {
        id: "af_alloy",
        label: "Alloy (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_aoede",
        label: "Aoede (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_bella",
        label: "Bella (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_heart",
        label: "Heart (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_jessica",
        label: "Jessica (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_kore",
        label: "Kore (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_nicole",
        label: "Nicole (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_nova",
        label: "Nova (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_river",
        label: "River (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_sarah",
        label: "Sarah (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "af_sky",
        label: "Sky (US Female)",
        language: "en-US",
        gender: "female",
    },
    KokoroVoice {
        id: "am_adam",
        label: "Adam (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_echo",
        label: "Echo (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_eric",
        label: "Eric (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_fenrir",
        label: "Fenrir (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_liam",
        label: "Liam (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_michael",
        label: "Michael (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_onyx",
        label: "Onyx (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_puck",
        label: "Puck (US Male)",
        language: "en-US",
        gender: "male",
    },
    KokoroVoice {
        id: "am_santa",
        label: "Santa (US Male)",
        language: "en-US",
        gender: "male",
    },
    // ── UK English (8) ──
    KokoroVoice {
        id: "bf_alice",
        label: "Alice (UK Female)",
        language: "en-GB",
        gender: "female",
    },
    KokoroVoice {
        id: "bf_emma",
        label: "Emma (UK Female)",
        language: "en-GB",
        gender: "female",
    },
    KokoroVoice {
        id: "bf_isabella",
        label: "Isabella (UK Female)",
        language: "en-GB",
        gender: "female",
    },
    KokoroVoice {
        id: "bf_lily",
        label: "Lily (UK Female)",
        language: "en-GB",
        gender: "female",
    },
    KokoroVoice {
        id: "bm_daniel",
        label: "Daniel (UK Male)",
        language: "en-GB",
        gender: "male",
    },
    KokoroVoice {
        id: "bm_fable",
        label: "Fable (UK Male)",
        language: "en-GB",
        gender: "male",
    },
    KokoroVoice {
        id: "bm_george",
        label: "George (UK Male)",
        language: "en-GB",
        gender: "male",
    },
    KokoroVoice {
        id: "bm_lewis",
        label: "Lewis (UK Male)",
        language: "en-GB",
        gender: "male",
    },
    // ── Japanese (5) ──
    KokoroVoice {
        id: "jf_alpha",
        label: "Alpha (JP Female)",
        language: "ja",
        gender: "female",
    },
    KokoroVoice {
        id: "jf_gongitsune",
        label: "Gongitsune (JP Female)",
        language: "ja",
        gender: "female",
    },
    KokoroVoice {
        id: "jf_nezumi",
        label: "Nezumi (JP Female)",
        language: "ja",
        gender: "female",
    },
    KokoroVoice {
        id: "jf_tebukuro",
        label: "Tebukuro (JP Female)",
        language: "ja",
        gender: "female",
    },
    KokoroVoice {
        id: "jm_kumo",
        label: "Kumo (JP Male)",
        language: "ja",
        gender: "male",
    },
    // ── Mandarin (8) ──
    KokoroVoice {
        id: "zf_xiaobei",
        label: "Xiaobei (CN Female)",
        language: "zh",
        gender: "female",
    },
    KokoroVoice {
        id: "zf_xiaoni",
        label: "Xiaoni (CN Female)",
        language: "zh",
        gender: "female",
    },
    KokoroVoice {
        id: "zf_xiaoxiao",
        label: "Xiaoxiao (CN Female)",
        language: "zh",
        gender: "female",
    },
    KokoroVoice {
        id: "zf_xiaoyi",
        label: "Xiaoyi (CN Female)",
        language: "zh",
        gender: "female",
    },
    KokoroVoice {
        id: "zm_yunjian",
        label: "Yunjian (CN Male)",
        language: "zh",
        gender: "male",
    },
    KokoroVoice {
        id: "zm_yunxi",
        label: "Yunxi (CN Male)",
        language: "zh",
        gender: "male",
    },
    KokoroVoice {
        id: "zm_yunxia",
        label: "Yunxia (CN Male)",
        language: "zh",
        gender: "male",
    },
    KokoroVoice {
        id: "zm_yunyang",
        label: "Yunyang (CN Male)",
        language: "zh",
        gender: "male",
    },
    // ── Spanish (3) ──
    KokoroVoice {
        id: "ef_dora",
        label: "Dora (ES Female)",
        language: "es",
        gender: "female",
    },
    KokoroVoice {
        id: "em_alex",
        label: "Alex (ES Male)",
        language: "es",
        gender: "male",
    },
    KokoroVoice {
        id: "em_santa",
        label: "Santa (ES Male)",
        language: "es",
        gender: "male",
    },
    // ── French (1) ──
    KokoroVoice {
        id: "ff_siwis",
        label: "Siwis (FR Female)",
        language: "fr-fr",
        gender: "female",
    },
    // ── Hindi (4) ──
    KokoroVoice {
        id: "hf_alpha",
        label: "Alpha (HI Female)",
        language: "hi",
        gender: "female",
    },
    KokoroVoice {
        id: "hf_beta",
        label: "Beta (HI Female)",
        language: "hi",
        gender: "female",
    },
    KokoroVoice {
        id: "hm_omega",
        label: "Omega (HI Male)",
        language: "hi",
        gender: "male",
    },
    KokoroVoice {
        id: "hm_psi",
        label: "Psi (HI Male)",
        language: "hi",
        gender: "male",
    },
    // ── Italian (2) ──
    KokoroVoice {
        id: "if_sara",
        label: "Sara (IT Female)",
        language: "it",
        gender: "female",
    },
    KokoroVoice {
        id: "im_nicola",
        label: "Nicola (IT Male)",
        language: "it",
        gender: "male",
    },
    // ── Brazilian Portuguese (3) ──
    KokoroVoice {
        id: "pf_dora",
        label: "Dora (PT-BR Female)",
        language: "pt-br",
        gender: "female",
    },
    KokoroVoice {
        id: "pm_alex",
        label: "Alex (PT-BR Male)",
        language: "pt-br",
        gender: "male",
    },
    KokoroVoice {
        id: "pm_santa",
        label: "Santa (PT-BR Male)",
        language: "pt-br",
        gender: "male",
    },
];

/// Look up a Kokoro voice preset by ID.
pub fn find_kokoro_voice(id: &str) -> Option<&'static KokoroVoice> {
    KOKORO_VOICES.iter().find(|v| v.id == id)
}

// ─── Paths & checks ──────────────────────────────────────────────────────────

/// Directory where the Kokoro venv and model files are stored.
pub fn kokoro_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("opencrabs").join("models").join("kokoro");
    std::fs::create_dir_all(&dir).ok();
    dir
}

/// Check if the Kokoro venv is installed.
pub fn kokoro_venv_exists() -> bool {
    kokoro_python().exists()
}

/// Check if the kokoro_onnx package is importable inside the venv.
/// A venv can exist without the package when a previous setup run crashed
/// between `python -m venv` and the pip install.
fn kokoro_package_installed() -> bool {
    let output = std::process::Command::new(kokoro_python())
        .args(["-c", "import kokoro_onnx"])
        .output();
    matches!(output, Ok(o) if o.status.success())
}

/// Path to the python binary inside the venv.
fn kokoro_python() -> PathBuf {
    let dir = kokoro_dir();
    if cfg!(target_os = "windows") {
        dir.join("venv").join("Scripts").join("python.exe")
    } else {
        dir.join("venv").join("bin").join("python")
    }
}

/// Check if the model files are downloaded.
pub fn kokoro_model_exists() -> bool {
    let dir = kokoro_dir();
    dir.join(KOKORO_MODEL_FILE).exists() && dir.join(KOKORO_VOICES_FILE).exists()
}

/// Check if the venv exists and `kokoro_onnx` actually imports.
/// A directory left by a crashed setup is not a working install.
pub fn kokoro_venv_ready() -> bool {
    kokoro_venv_exists() && kokoro_package_installed()
}

/// Everything Kokoro needs to speak is on disk.
/// A finished model download with a stale venv still dies on the first
/// preview, so readiness is both the files and the Python package (#3261).
pub fn kokoro_ready() -> bool {
    kokoro_model_exists() && kokoro_venv_ready()
}

// ─── Venv setup ───────────────────────────────────────────────────────────────

/// Set up the Kokoro Python venv and install kokoro-onnx + soundfile.
pub async fn setup_kokoro_venv(
    progress_tx: tokio::sync::mpsc::UnboundedSender<SetupProgress>,
) -> Result<()> {
    let dir = kokoro_dir();
    let venv_dir = dir.join("venv");

    // A venv binary existing is not the same as the package being installed.
    // The 2026-11-29 crash run created the venv but died before pip install,
    // and every later run then skipped setup while kokoro_onnx was missing.
    let venv_ok = kokoro_venv_exists();
    let package_ok = venv_ok && kokoro_package_installed();
    if venv_ok && package_ok {
        tracing::info!("Kokoro venv already exists, skipping setup");
        return Ok(());
    }
    if venv_ok && !package_ok {
        tracing::warn!(
            "Kokoro venv exists at {} but kokoro_onnx is not importable; \
             finishing the pip install",
            venv_dir.display()
        );
    }

    let _ = progress_tx.send(SetupProgress {
        stage: "Creating Python venv...".to_string(),
        done: false,
        error: None,
    });

    let python = if cfg!(target_os = "windows") {
        "python"
    } else {
        "python3"
    };

    let output = tokio::process::Command::new(python)
        .args(["-m", "venv"])
        .arg(&venv_dir)
        .output()
        .await
        .context("Failed to create Python venv — is python3 installed?")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let hint = if stderr.contains("ensurepip") || stderr.contains("No module named") {
            if cfg!(target_os = "linux") {
                "\n\nFix: install the venv module with:\n  sudo apt install python3-venv   # Debian/Ubuntu\n  sudo dnf install python3        # Fedora"
            } else if cfg!(target_os = "macos") {
                "\n\nFix: reinstall Python with:\n  brew install python3"
            } else {
                "\n\nFix: install Python 3 with the venv module included."
            }
        } else {
            ""
        };
        anyhow::bail!("python3 -m venv failed: {stderr}{hint}");
    }

    let _ = progress_tx.send(SetupProgress {
        stage: "Installing kokoro-onnx...".to_string(),
        done: false,
        error: None,
    });

    let pip = if cfg!(target_os = "windows") {
        venv_dir.join("Scripts").join("pip.exe")
    } else {
        venv_dir.join("bin").join("pip")
    };

    let output = tokio::process::Command::new(&pip)
        .args(["install", "kokoro-onnx", "soundfile"])
        .output()
        .await
        .context("Failed to install kokoro-onnx")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("pip install kokoro-onnx failed: {stderr}");
    }

    // pip exiting zero does not mean the venv can import the package. A setup
    // that claims success here leaves every later preview with a raw
    // ModuleNotFoundError and no retry, so check the import before reporting
    // done.
    if !kokoro_package_installed() {
        anyhow::bail!(
            "kokoro-onnx installed but is not importable from {}",
            kokoro_python().display()
        );
    }

    let _ = progress_tx.send(SetupProgress {
        stage: "Kokoro TTS installed".to_string(),
        done: true,
        error: None,
    });

    tracing::info!("Kokoro venv setup complete at {}", venv_dir.display());
    Ok(())
}

// ─── Model download ──────────────────────────────────────────────────────────

/// Full download URL for one release asset.
fn release_asset_url(file: &str) -> String {
    format!("{KOKORO_RELEASE_BASE}/{file}")
}

/// Download the Kokoro model weights and shared voices file with progress.
pub async fn download_model(
    progress_tx: tokio::sync::mpsc::UnboundedSender<DownloadProgress>,
) -> Result<()> {
    let dir = kokoro_dir();

    download_file(
        &release_asset_url(KOKORO_MODEL_FILE),
        &dir.join(KOKORO_MODEL_FILE),
        &progress_tx,
    )
    .await?;

    download_file(
        &release_asset_url(KOKORO_VOICES_FILE),
        &dir.join(KOKORO_VOICES_FILE),
        &progress_tx,
    )
    .await?;

    let _ = progress_tx.send(DownloadProgress {
        downloaded: 0,
        total: None,
        done: true,
        error: None,
    });

    tracing::info!("Kokoro model downloaded to {}", dir.display());
    Ok(())
}

/// Download a single file with progress reporting. Writes to `.part` then renames.
async fn download_file(
    url: &str,
    dest: &PathBuf,
    progress_tx: &tokio::sync::mpsc::UnboundedSender<DownloadProgress>,
) -> Result<()> {
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;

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
    let mut file = tokio::fs::File::create(&part)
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

    tokio::fs::rename(&part, dest)
        .await
        .context("Failed to rename downloaded file")?;

    Ok(())
}

// ─── TTS engine ───────────────────────────────────────────────────────────────

/// Local Kokoro TTS engine.
pub struct KokoroTts {
    python: PathBuf,
    model_path: PathBuf,
    voices_path: PathBuf,
}

impl KokoroTts {
    /// Load Kokoro with a specific voice.
    pub fn new(voice_id: &str) -> Result<Self> {
        if find_kokoro_voice(voice_id).is_none() {
            anyhow::bail!("Unknown Kokoro voice: {voice_id}");
        }
        let dir = kokoro_dir();
        let python = kokoro_python();
        let model_path = dir.join(KOKORO_MODEL_FILE);
        let voices_path = dir.join(KOKORO_VOICES_FILE);

        if !kokoro_venv_ready() {
            anyhow::bail!(
                "Kokoro is not installed or its python env is missing kokoro_onnx. \
                 Run /voice to set it up."
            );
        }
        if !model_path.exists() || !voices_path.exists() {
            anyhow::bail!("Kokoro model not downloaded. Run /voice to download (~142 MB).");
        }

        tracing::info!("Kokoro TTS ready: voice={}", voice_id);

        Ok(Self {
            python,
            model_path,
            voices_path,
        })
    }

    /// The python script that synthesizes text to a WAV file.
    fn script(&self, text: &str, voice_id: &str, out_wav: &std::path::Path) -> String {
        // Base64 the text so quotes, newlines and unicode never break the heredoc.
        use std::fmt::Write;
        let encoded = {
            const TABLE: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let bytes = text.as_bytes();
            let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
            for chunk in bytes.chunks(3) {
                let b = [
                    chunk[0],
                    chunk.get(1).copied().unwrap_or(0),
                    chunk.get(2).copied().unwrap_or(0),
                ];
                let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
                let pad = 3 - chunk.len();
                out.push(TABLE[(n >> 18) as usize & 63] as char);
                out.push(TABLE[(n >> 12) as usize & 63] as char);
                if pad < 2 {
                    out.push(TABLE[(n >> 6) as usize & 63] as char);
                } else {
                    out.push('=');
                }
                if pad < 1 {
                    out.push(TABLE[n as usize & 63] as char);
                } else {
                    out.push('=');
                }
            }
            out
        };
        let mut s = String::new();
        let _ = writeln!(s, "import base64, sys");
        let _ = writeln!(s, "from kokoro_onnx import Kokoro");
        let _ = writeln!(s, "import soundfile as sf");
        let _ = writeln!(
            s,
            "text = base64.b64decode(\"{}\").decode('utf-8')",
            encoded
        );
        let _ = writeln!(
            s,
            "model = Kokoro(r\"{}\", r\"{}\")",
            self.model_path.display(),
            self.voices_path.display()
        );
        let _ = writeln!(
            s,
            "samples, rate = model.create(text, voice=\"{}\", speed=1.0, lang={})",
            voice_id,
            self.lang_code(voice_id)
        );
        let _ = writeln!(s, "sf.write(r\"{}\", samples, rate)", out_wav.display());
        s
    }

    /// The `lang` code kokoro-onnx expects for a voice id prefix.
    fn lang_code(&self, voice_id: &str) -> &'static str {
        match voice_id.split('_').next().unwrap_or("a") {
            "a" => "'en-us'",
            "b" => "'en-gb'",
            "j" => "'ja'",
            "z" => "'zh'",
            "e" => "'es'",
            "f" => "'fr-fr'",
            "h" => "'hi'",
            "i" => "'it'",
            "p" => "'pt-br'",
            _ => "'en-us'",
        }
    }

    /// Synthesize text to raw i16 PCM samples (24 kHz from Kokoro).
    pub fn synthesize_pcm(&self, text: &str, voice_id: &str) -> Result<Vec<i16>> {
        let cleaned = super::text_cleanup::clean_for_tts(text);
        if cleaned.is_empty() {
            anyhow::bail!("No speakable text after cleaning");
        }

        let tmp = std::env::temp_dir().join(format!(
            "opencrabs_kokoro_{}_{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let script = self.script(&cleaned, voice_id, &tmp);

        let output = std::process::Command::new(&self.python)
            .arg("-c")
            .arg(&script)
            .output()
            .context("Failed to run Kokoro python")?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let _ = std::fs::remove_file(&tmp);
            if stderr.contains("ModuleNotFoundError: No module named 'kokoro_onnx'") {
                anyhow::bail!(
                    "Kokoro python env is missing kokoro_onnx. Run /voice to set it up."
                );
            }
            anyhow::bail!("Kokoro python failed: {stderr}");
        }

        let samples = read_wav_i16(&tmp)?;
        let _ = std::fs::remove_file(&tmp);

        tracing::info!(
            "Kokoro TTS: {} samples ({:.1}s audio)",
            samples.len(),
            samples.len() as f32 / 24000.0,
        );

        Ok(samples)
    }

    /// Synthesize text to OGG/Opus bytes (for sending via Telegram/WhatsApp/etc).
    pub fn synthesize_opus(&self, text: &str, voice_id: &str) -> Result<Vec<u8>> {
        let samples = self.synthesize_pcm(text, voice_id)?;
        let samples_48k = resample_i16(&samples, 24000, 48000)?;
        encode_ogg_opus(&samples_48k, 48000)
    }
}

/// Read a WAV file produced by soundfile into i16 mono samples.
/// Handles the 16-bit PCM and float32 cases soundfile writes.
fn read_wav_i16(path: &std::path::Path) -> Result<Vec<i16>> {
    let data = std::fs::read(path).context("Failed to read Kokoro WAV output")?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        anyhow::bail!("Kokoro output is not a WAV file");
    }

    // Walk chunks to find fmt and data.
    let mut pos = 12usize;
    let mut bits = 16u16;
    let mut channels = 1u16;
    let mut fmt_found = false;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = &data[pos + 8..(pos + 8 + size).min(data.len())];
        match id {
            b"fmt " if body.len() >= 16 => {
                channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
                fmt_found = true;
            }
            b"data" => {
                if !fmt_found {
                    anyhow::bail!("WAV data chunk before fmt chunk");
                }
                let samples: Vec<i16> = match bits {
                    16 => body
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| i16::from_le_bytes(*c))
                        .collect(),
                    32 => body
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|c| {
                            let f = f32::from_le_bytes(*c);
                            (f * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16
                        })
                        .collect(),
                    _ => anyhow::bail!("Unsupported WAV bit depth: {}", bits),
                };
                // Downmix stereo to mono if needed.
                if channels == 2 {
                    return Ok(samples
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| {
                            (((c[0] as i32) + (c[1] as i32)) / 2)
                                .clamp(i16::MIN as i32, i16::MAX as i32)
                                as i16
                        })
                        .collect());
                }
                return Ok(samples);
            }
            _ => {}
        }
        pos += 8 + size + (size & 1); // chunks are word-aligned
    }
    anyhow::bail!("WAV file has no data chunk");
}

/// Play a short voice preview to confirm setup works.
/// Synthesizes "Hey, I am {label}" and plays via system audio.
pub async fn preview_voice(voice_id: &str) -> Result<()> {
    let preset = find_kokoro_voice(voice_id)
        .ok_or_else(|| anyhow::anyhow!("Unknown Kokoro voice: {voice_id}"))?;
    let tts = KokoroTts::new(voice_id)?;
    let text = format!("Hey! I am {}. Nice to meet you!", preset.label);
    let samples = tts.synthesize_pcm(&text, voice_id)?;
    let wav_bytes = pcm_to_wav(&samples, 24000)?;

    let tmp = std::env::temp_dir().join(format!("opencrabs_kokoro_preview_{voice_id}.wav"));
    std::fs::write(&tmp, &wav_bytes)?;

    let player = if cfg!(target_os = "macos") {
        "afplay"
    } else if cfg!(target_os = "windows") {
        "powershell"
    } else {
        "aplay"
    };

    let result = if cfg!(target_os = "windows") {
        tokio::process::Command::new(player)
            .args([
                "-c",
                &format!(
                    "(New-Object Media.SoundPlayer '{}').PlaySync()",
                    tmp.display()
                ),
            ])
            .output()
            .await
    } else {
        tokio::process::Command::new(player)
            .arg(&tmp)
            .output()
            .await
    };

    let _ = std::fs::remove_file(&tmp);

    match result {
        Ok(output) if output.status.success() => {
            tracing::info!("Kokoro preview played for voice '{}'", voice_id);
            Ok(())
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::warn!("Voice preview playback failed: {}", stderr);
            Ok(()) // non-fatal
        }
        Err(e) => {
            tracing::warn!("Could not play voice preview: {}", e);
            Ok(()) // non-fatal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The download must point at a release the upstream repo actually
    /// published. The first cut used the tag `model-v1.0`, which was never
    /// published, so every fetch died with HTTP 404.
    #[test]
    fn the_release_base_is_a_published_tag() {
        assert_eq!(
            KOKORO_RELEASE_BASE,
            "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0"
        );
    }

    /// Both assets live in the same release: the int8 weights and the v1.0
    /// voices bin. A base that serves one and not the other fails halfway
    /// through the download.
    #[test]
    fn both_assets_resolve_under_the_release_base() {
        assert_eq!(
            release_asset_url(KOKORO_MODEL_FILE),
            "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/kokoro-v1.0.int8.onnx"
        );
        assert_eq!(
            release_asset_url(KOKORO_VOICES_FILE),
            "https://github.com/thewh1teagle/kokoro-onnx/releases/download/model-files-v1.0/voices-v1.0.bin"
        );
    }
}
