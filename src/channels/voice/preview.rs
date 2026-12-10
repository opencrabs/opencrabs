//! Local playback for an onboarding voice preview.
//!
//! A successful synthesis is not a successful preview. The audio still has to
//! reach a system player, and a missing player or a non-zero exit is an error
//! the caller must show (#3357).

use anyhow::{Context, Result};

/// Name the container from its magic bytes so the temporary file has a suffix
/// the platform player understands.
pub(crate) fn audio_extension(bytes: &[u8]) -> Result<&'static str> {
    if bytes.is_empty() {
        anyhow::bail!("the voice provider returned no audio");
    }
    if bytes.starts_with(b"RIFF") {
        return Ok("wav");
    }
    if bytes.starts_with(b"OggS") {
        return Ok("ogg");
    }
    if bytes.starts_with(b"ID3")
        || (bytes.starts_with(&[0xff]) && bytes.get(1).is_some_and(|byte| byte & 0xe0 == 0xe0))
    {
        return Ok("mp3");
    }
    if bytes.get(4..8).is_some_and(|magic| magic == b"ftyp") {
        return Ok("m4a");
    }
    anyhow::bail!("the voice provider returned an unsupported audio container");
}

/// The useful part of a player failure, with no empty stderr mystery.
fn playback_failure(player: &str, code: Option<i32>, stderr: &str) -> String {
    let code = code
        .map(|code| code.to_string())
        .unwrap_or_else(|| "terminated by signal".to_string());
    let detail = stderr.trim();
    if detail.is_empty() {
        format!("{player} exited with {code} and no error output")
    } else {
        format!("{player} exited with {code}: {detail}")
    }
}

/// Synthesize first, then call this on the same worker lane. The await belongs
/// to tokio's process driver; the function never runs on the UI thread.
pub(crate) async fn play(bytes: &[u8], provider: &str) -> Result<()> {
    let extension = audio_extension(bytes)?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .context("the system clock is before the Unix epoch")?
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "opencrabs_{}_preview_{}_{}.{}",
        provider.to_lowercase(),
        std::process::id(),
        unique,
        extension
    ));
    std::fs::write(&path, bytes)
        .with_context(|| format!("could not write the preview audio at {}", path.display()))?;

    let player = if cfg!(target_os = "macos") {
        "afplay"
    } else if cfg!(target_os = "windows") {
        "powershell"
    } else {
        "aplay"
    };
    let mut command = tokio::process::Command::new(player);
    if cfg!(target_os = "windows") {
        command.args([
            "-c",
            &format!(
                "(New-Object Media.SoundPlayer '{}').PlaySync()",
                path.display()
            ),
        ]);
    } else {
        command.arg(&path);
    }
    command.kill_on_drop(true);
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), command.output()).await;
    if let Err(error) = std::fs::remove_file(&path) {
        tracing::warn!("could not remove preview audio {}: {error}", path.display());
    }

    match result {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(Ok(output)) => anyhow::bail!(
            "{provider} playback failed: {}",
            playback_failure(
                player,
                output.status.code(),
                &String::from_utf8_lossy(&output.stderr)
            )
        ),
        Ok(Err(error)) => {
            anyhow::bail!("could not start {provider} playback with {player}: {error}")
        }
        Err(_) => anyhow::bail!("{provider} playback with {player} timed out after 30 seconds"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_and_empty_audio_are_named_or_rejected() {
        assert_eq!(audio_extension(b"RIFF....WAVE").unwrap(), "wav");
        assert_eq!(audio_extension(b"OggS....").unwrap(), "ogg");
        assert_eq!(audio_extension(b"ID3....").unwrap(), "mp3");
        assert_eq!(audio_extension(b"\xff\xfb....").unwrap(), "mp3");
        assert_eq!(audio_extension(b"....ftyp....").unwrap(), "m4a");
        assert!(
            audio_extension(b"")
                .unwrap_err()
                .to_string()
                .contains("no audio")
        );
        assert!(
            audio_extension(b"not audio")
                .unwrap_err()
                .to_string()
                .contains("unsupported audio container")
        );
    }

    #[test]
    fn player_failures_keep_status_and_stderr() {
        assert_eq!(
            playback_failure("afplay", Some(7), "bad audio\n"),
            "afplay exited with 7: bad audio"
        );
        assert_eq!(
            playback_failure("aplay", None, ""),
            "aplay exited with terminated by signal and no error output"
        );
    }
}
