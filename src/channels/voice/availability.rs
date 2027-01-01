//! Runtime probes for the locally compiled STT/TTS backends: the machine
//! must actually be able to run them, not just have them compiled in.

/// Returns true if local STT is compiled in and can run on this machine.
///
/// On x86_64, candle (the inference backend) requires AVX2. We check for it
/// at runtime so that machines without AVX2 (e.g. Sandy Bridge) never attempt
/// local STT and get a SIGILL crash.
pub fn local_stt_available() -> bool {
    if !cfg!(feature = "local-stt") {
        return false;
    }
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true // ARM/Apple Silicon — no AVX2 constraint
    }
}

/// Returns true if TinyASR STT is compiled in and can run on this machine.
///
/// Unlike candle whisper, TinyASR needs no AVX2 gate: its x86_64 kernels
/// dispatch at runtime and fall back to SSE2, so any CPU that runs the
/// binary runs the engine. Compiled in means available.
pub fn tinyasr_stt_available() -> bool {
    cfg!(feature = "local-stt-tinyasr")
}

/// Returns true if local TTS (Piper) can run on this machine.
/// Result is cached so the probe runs at most once per process.
pub fn local_tts_available() -> bool {
    #[cfg(feature = "local-tts")]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| {
            // Check python3 exists
            let python_ok = std::process::Command::new("python3")
                .arg("--version")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !python_ok {
                return false;
            }
            // Check venv module is available (missing on some Debian/Ubuntu installs)
            std::process::Command::new("python3")
                .args(["-c", "import venv"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        })
    }
    #[cfg(not(feature = "local-tts"))]
    {
        false
    }
}
