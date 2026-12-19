use crate::channels::voice::service::{format_tts_runtime_error, format_tts_setup_error_for_os};

#[test]
fn runtime_formatter_keeps_all_failed_provider_attempts_and_suggests_a_fix() {
    let formatted = format_tts_runtime_error(
        "All TTS providers failed. Attempts:\n  - Voicebox: connection refused\n  - OpenAI: unauthorized",
    );
    assert!(formatted.contains("Voicebox: connection refused"));
    assert!(formatted.contains("OpenAI: unauthorized"));
    assert!(formatted.contains("Fix:"));
    assert!(formatted.contains("/voice"));
}

#[test]
fn runtime_alsa_error_suggests_the_arch_audio_package() {
    let formatted = format_tts_runtime_error("Piper failed: libasound.so.2 not found");
    assert!(formatted.contains("pacman -S alsa-lib"));
}

#[test]
fn setup_formatter_has_distro_fixes_without_leading_with_raw_stderr() {
    let formatted = format_tts_setup_error_for_os("pip install failed: raw wheel stderr", "linux");
    assert!(formatted.contains("package installation failed"));
    assert!(formatted.contains("pacman -S alsa-lib python-pip"));
    assert!(formatted.contains("apt install python3-venv"));
    assert!(!formatted.contains("raw wheel stderr"));
}

#[test]
fn gui_runtime_failure_arm_sends_a_visible_error_event() {
    let source = include_str!("../gui/agent_bridge.rs");
    let arm = source
        .split("let audio = match runtime")
        .nth(1)
        .and_then(|part| {
            part.split("let path = match crate::voice_input::save_reply_audio")
                .next()
        })
        .expect("voice synthesis result arm");
    assert!(arm.contains("TurnEvent::VoiceReplyFailed"));
    assert!(arm.contains("format_tts_runtime_error"));
}

#[test]
fn discord_runtime_failure_arm_sends_a_formatted_notice() {
    let source = include_str!("../channels/discord/handler.rs");
    let arm = source
        .split("match crate::channels::voice::synthesize(&speech, &voice_config).await")
        .nth(1)
        .and_then(|part| part.split("Err(ref e) if matches!").next())
        .expect("Discord TTS result arm");
    assert!(arm.contains("format_tts_runtime_error"));
    assert!(arm.contains("say_recorded"));
}

#[test]
fn telegram_runtime_failure_arm_sends_a_formatted_notice() {
    let source = include_str!("../channels/telegram/delivery.rs");
    let arm = source
        .split("Telegram: TTS synthesis failed")
        .nth(1)
        .expect("Telegram TTS failure branch");
    let arm = arm.split("Err(ref e) if matches!").next().unwrap_or(arm);
    assert!(arm.contains("format_tts_runtime_error"));
    assert!(arm.contains("message_in_thread"));
}
