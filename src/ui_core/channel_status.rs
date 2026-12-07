//! Channel ownership, as the GUI reports it (#2452).
//!
//! The channels (Telegram, Discord, Slack, WhatsApp, Trello) are served by
//! the running instance: the daemon or the TUI. The GUI alone never spawns
//! them, so when it runs by itself the bots go quiet. This module is the
//! pure model behind the quiet chip that says so: who owns the channels
//! right now, and the one line the chip draws. Both frontends can share it,
//! and so can a host answering a paired window's chip over the wire (#3316):
//! the config read and the two lock probes live here, once, so a window and
//! the crab it is looking at cannot disagree about what is configured or who
//! is serving it.

use super::palette::Channel;
use crate::config::Config;
use std::path::Path;

/// Who is serving the configured channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership {
    /// A live instance holds the locks: the bots are answering.
    Running,
    /// Lock files exist but name no live process: the instance that owned
    /// them is gone and took the bots with it.
    Stale,
    /// No locks at all: nothing has claimed the channels on this machine.
    Unowned,
}

/// Classify channel ownership from two cheap probes.
///
/// `lock_present`: at least one channel token lock file exists on disk.
/// `live_responder`: the instance lock names a live process (the daemon or
/// TUI that would run the channels).
pub fn ownership(lock_present: bool, live_responder: bool) -> Ownership {
    match (lock_present, live_responder) {
        (false, _) => Ownership::Unowned,
        (true, true) => Ownership::Running,
        (true, false) => Ownership::Stale,
    }
}

/// The line the chip draws, or `None` for no chip at all.
///
/// No chip when every channel is being served (`Running`) or when nothing
/// is configured: the chip exists to explain silence, not to decorate.
/// The line names the channels and the action, in that order.
pub fn status_line(channels: &[&str], own: &Ownership) -> Option<String> {
    if channels.is_empty() {
        return None;
    }
    let listed = channels.join(", ");
    match own {
        Ownership::Running => None,
        Ownership::Stale => Some(format!(
            "{listed} configured · the instance serving them closed · start the daemon"
        )),
        Ownership::Unowned => Some(format!(
            "{listed} configured · nothing is serving them · start the daemon"
        )),
    }
}

/// The channels the config says are live: enabled and carrying the credential
/// that channel needs (#2462).
///
/// Moved here from the window's chip when a paired crab's chip had to ask its
/// host the same question (#3316): one mapping, two readers, so the window and
/// the crab it is looking at cannot disagree about what is configured.
pub fn configured_channels_from(config: &Config) -> Vec<Channel> {
    let channels = &config.channels;
    let filled = |value: &Option<String>| value.as_deref().is_some_and(|text| !text.is_empty());
    let mut live = Vec::new();
    if channels.telegram.enabled && filled(&channels.telegram.token) {
        live.push(Channel::Telegram);
    }
    if channels.discord.enabled && filled(&channels.discord.token) {
        live.push(Channel::Discord);
    }
    if channels.slack.enabled && filled(&channels.slack.token) && filled(&channels.slack.app_token)
    {
        live.push(Channel::Slack);
    }
    // WhatsApp pairs by QR: being enabled is the whole credential.
    if channels.whatsapp.enabled {
        live.push(Channel::WhatsApp);
    }
    if channels.trello.enabled
        && filled(&channels.trello.app_token)
        && filled(&channels.trello.token)
    {
        live.push(Channel::Trello);
    }
    live
}

/// At least one channel token lock exists on this machine (#2452).
///
/// Token locks are files named `{channel}_{hash}.lock`; the instance, paths
/// and scheduler locks live in their own subdirectories, so the suffix test on
/// files only sees the channel claims.
pub fn lock_present(locks: &Path) -> bool {
    std::fs::read_dir(locks)
        .map(|entries| {
            entries.filter_map(Result::ok).any(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                e.path().is_file() && name.ends_with(".lock") && name.contains('_')
            })
        })
        .unwrap_or(false)
}

/// Ownership as the machine holding the locks would report it: the two probes
/// behind [`ownership`], read for real.
///
/// The window calls it for its own home, and a host calls it for the home a
/// peer's chip is asking about (#3316), so the line a paired crab shows is the
/// host's answer and not this machine's guess.
pub fn ownership_at(locks: &Path, profile: &str) -> Ownership {
    let live = crate::config::profile::instance_running_in(&locks.join("instance"), profile);
    ownership(lock_present(locks), live)
}

/// The word an ownership travels as on the wire.
pub fn wire_name(own: Ownership) -> &'static str {
    match own {
        Ownership::Running => "running",
        Ownership::Stale => "stale",
        Ownership::Unowned => "unowned",
    }
}

/// The way back from a wire word. A peer that answers anything else reads as
/// `Unowned`: a chip that cannot explain itself must not claim the bots are
/// answering.
pub fn from_wire(name: &str) -> Ownership {
    match name {
        "running" => Ownership::Running,
        "stale" => Ownership::Stale,
        _ => Ownership::Unowned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_instance_means_running() {
        assert_eq!(ownership(true, true), Ownership::Running);
    }

    #[test]
    fn locks_without_a_live_owner_mean_stale() {
        assert_eq!(ownership(true, false), Ownership::Stale);
    }

    #[test]
    fn no_locks_mean_unowned_even_if_something_else_is_live() {
        assert_eq!(ownership(false, false), Ownership::Unowned);
        assert_eq!(ownership(false, true), Ownership::Unowned);
    }

    #[test]
    fn a_channel_needs_its_credential_to_count_as_configured() {
        let mut config = Config::default();
        config.channels.telegram.enabled = true;
        config.channels.telegram.token = Some("123:abc".to_string());
        // Enabled with an empty token is not configured: the bot cannot come up.
        config.channels.discord.enabled = true;
        config.channels.discord.token = Some(String::new());
        // WhatsApp pairs by QR, so the flag is the whole credential.
        config.channels.whatsapp.enabled = true;
        assert_eq!(
            configured_channels_from(&config),
            vec![Channel::Telegram, Channel::WhatsApp]
        );
    }

    #[test]
    fn a_lock_subdirectory_is_not_a_channel_claim() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!lock_present(dir.path()), "nothing written yet");
        std::fs::create_dir(dir.path().join("instance")).unwrap();
        assert!(
            !lock_present(dir.path()),
            "the instance lock lives in its own subdirectory"
        );
        std::fs::write(dir.path().join("telegram_ab12.lock"), "1").unwrap();
        assert!(lock_present(dir.path()));
    }

    #[test]
    fn ownership_at_reads_the_profile_lock_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let locks = dir.path().join("locks");
        std::fs::create_dir(&locks).unwrap();
        std::fs::write(locks.join("telegram_ab12.lock"), "1").unwrap();
        // A token lock with no live instance behind it: stale, not running.
        assert_eq!(ownership_at(&locks, "default"), Ownership::Stale);
        // This very process, stamped as the profile's instance: running.
        std::fs::create_dir(locks.join("instance")).unwrap();
        std::fs::write(
            locks.join("instance").join("default.lock"),
            std::process::id().to_string(),
        )
        .unwrap();
        assert_eq!(ownership_at(&locks, "default"), Ownership::Running);
        // Another profile's stamp is not this one's.
        assert_eq!(ownership_at(&locks, "other"), Ownership::Stale);
    }

    #[test]
    fn the_wire_round_trips_and_an_unknown_word_is_not_running() {
        for own in [Ownership::Running, Ownership::Stale, Ownership::Unowned] {
            assert_eq!(from_wire(wire_name(own)), own);
        }
        assert_eq!(from_wire(""), Ownership::Unowned);
        assert_eq!(from_wire("RUNNING"), Ownership::Unowned);
    }
}
