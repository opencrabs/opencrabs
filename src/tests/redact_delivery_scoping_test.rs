//! Scoped redaction on the delivery paths (#3228).
//!
//! The #677 resolver is covered by `redact_scope_test.rs`, and that suite
//! passed while the user-visible behaviour was wrong: the 18 delivery sites
//! called the global-gated `redact_secrets`, so `/redact dm off` never reached
//! the reply anyone reads. These pins cover what the resolver test cannot
//! see: that EVERY outbound delivery site routes through
//! `redact_secrets_scoped` with a real chat scope, and that the scoped
//! redactor itself honours the DM gate end to end (config in, token out).
//!
//! Live-bot behaviour needs a transport, so the wiring is pinned as source,
//! the same pattern `discord_resume_turn_tracking_test.rs` uses for the
//! #1990 orderings.

use crate::config::Config;
use crate::config::profile::with_home_override;
use crate::utils::redact_secrets_scoped;
use std::path::PathBuf;

// One needle per #3228 delivery site. A file that switches back to the
// global-gated `redact_secrets` on a delivery path, or drops the scope
// argument, breaks these pins.
const DELIVERY_SOURCES: &[(&str, &str)] = &[
    // telegram
    (
        "telegram/delivery.rs",
        include_str!("../channels/telegram/delivery.rs"),
    ),
    (
        "telegram/handler.rs",
        include_str!("../channels/telegram/handler.rs"),
    ),
    // discord
    (
        "discord/handler.rs",
        include_str!("../channels/discord/handler.rs"),
    ),
    (
        "discord/interactions.rs",
        include_str!("../channels/discord/interactions.rs"),
    ),
    (
        "discord/tracked_turn.rs",
        include_str!("../channels/discord/tracked_turn.rs"),
    ),
    // slack
    (
        "slack/handler.rs",
        include_str!("../channels/slack/handler.rs"),
    ),
    (
        "slack/resume_turn.rs",
        include_str!("../channels/slack/resume_turn.rs"),
    ),
    // whatsapp
    (
        "whatsapp/handler.rs",
        include_str!("../channels/whatsapp/handler.rs"),
    ),
    (
        "whatsapp/flow_render.rs",
        include_str!("../channels/whatsapp/flow_render.rs"),
    ),
    (
        "whatsapp/resume.rs",
        include_str!("../channels/whatsapp/resume.rs"),
    ),
];

// These wrappers do not redact inline. They pass the chat scope into the
// direct delivery functions above, so pin the delegation instead of forcing
// a second redactor into the wrapper.
const DELEGATING_SOURCES: &[(&str, &str, &[&str])] = &[
    (
        "telegram/resume.rs",
        include_str!("../channels/telegram/resume.rs"),
        &[
            "deliver_final_response(",
            "drain_remaining_display(",
            "chat_id.0 > 0",
        ],
    ),
    (
        "discord/resume.rs",
        include_str!("../channels/discord/resume.rs"),
        &["run_tracked_resume_turn("],
    ),
    (
        "whatsapp/flow_message.rs",
        include_str!("../channels/whatsapp/flow_message.rs"),
        &["fold(&mut self.steps, event, self.config.is_dm)"],
    ),
];

/// A config home with stock defaults: group redacts, DM shows.
fn temp_home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let opencrabs = dir.path().join(".opencrabs");
    std::fs::create_dir_all(&opencrabs).expect("create .opencrabs");
    std::fs::write(opencrabs.join("config.toml"), b"").expect("write config");
    std::fs::write(opencrabs.join("keys.toml"), b"").expect("write keys");
    (dir, opencrabs)
}

/// A synthetic OpenAI-shaped key. Not a real credential.
const FAKE_KEY: &str = "sk-testfaketokenvalue1234567890abcdef";

#[test]
fn every_delivery_path_goes_through_the_scoped_redactor() {
    for (name, src) in DELIVERY_SOURCES {
        assert!(
            src.contains("redact_secrets_scoped("),
            "{name}: no scoped redactor call on any delivery path (#3228)"
        );
    }
}

#[test]
fn wrappers_delegate_with_the_chat_scope() {
    for (name, src, needles) in DELEGATING_SOURCES {
        for needle in *needles {
            assert!(
                src.contains(needle),
                "{name}: missing scoped delivery delegation `{needle}` (#3228)"
            );
        }
    }
}

#[test]
fn no_delivery_path_still_calls_the_global_gate() {
    // The only plain `redact_secrets(` allowed in channels/ is the guest-chat
    // family, which hardcodes the group gate on purpose (#677: guest chats
    // must always scrub).
    for (name, src) in DELIVERY_SOURCES {
        for line in src.lines() {
            if line.contains("redact_secrets(") && !line.contains("redact_secrets_scoped(") {
                let trimmed = line.trim();
                assert!(
                    trimmed.starts_with("//") || trimmed.starts_with('*'),
                    "{name}: delivery line still on the global gate: {trimmed}"
                );
            }
        }
    }
}

#[test]
fn a_dm_reply_shows_secrets_when_redact_dm_is_off() {
    let (_temp, home) = temp_home();
    with_home_override(home, || {
        Config::write_key("agent", "redact_dm", "false").expect("write redact_dm");
        // The exact call shape the delivery sites run: is_dm = true, the
        // default DM posture is show, so the token must survive.
        let out = redact_secrets_scoped(&format!("here is your key {FAKE_KEY}"), true);
        assert!(
            out.contains(FAKE_KEY),
            "a DM reply must honour redact_dm = false: {out}"
        );
    });
}

#[test]
fn a_group_reply_still_scrubs_under_the_same_config() {
    let (_temp, home) = temp_home();
    with_home_override(home, || {
        Config::write_key("agent", "redact_dm", "false").expect("write redact_dm");
        // Same config, group scope: the global default (redact) wins.
        let out = redact_secrets_scoped(&format!("here is your key {FAKE_KEY}"), false);
        assert!(
            !out.contains("testfaketokenvalue1234567890abcdef"),
            "a group reply must still scrub: {out}"
        );
        assert!(out.contains("[REDACTED]"), "{out}");
    });
}

#[test]
fn stock_defaults_keep_dm_replies_visible() {
    // An empty home is a valid stock config, not an unresolved one. The
    // stock DM posture is show; group redaction is covered above.
    let dir = tempfile::tempdir().expect("tempdir");
    with_home_override(dir.path().to_path_buf(), || {
        let out = redact_secrets_scoped(&format!("key {FAKE_KEY}"), true);
        assert!(out.contains(FAKE_KEY), "stock DM defaults must show: {out}");
    });
}
