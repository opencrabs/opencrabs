//! Which card follows a turn a remote caller started (#3456).
//!
//! A turn sent over A2A runs on the process's agent, not on a surface's own,
//! so a window or a terminal showing the session learns of it from the hub's
//! echo and has to decide whether to draw it. The rule is the same on both:
//! a card that is idle takes the turn and shows it as it runs; a card already
//! running a local turn keeps it, because two turns painted into one card
//! would interleave their streams. The local turn's settle reloads the rows,
//! and the remote turn's rows come back with them.

/// Whether a surface takes a remote turn into its card.
///
/// `window_busy`: the window's own turn runs in the session on screen.
/// `pane_busy`: a split leaf showing the session runs a turn.
/// `parked_busy`: the session was switched away from while its turn ran.
pub fn adopts(window_busy: bool, pane_busy: bool, parked_busy: bool) -> bool {
    !(window_busy || pane_busy || parked_busy)
}

/// The label a row stored with `origin` carries on screen, or `None`.
/// Only the A2A channel is labelled: a NULL origin is a row typed locally.
pub fn origin_label(origin: Option<&str>) -> Option<&'static str> {
    (origin == Some(crate::services::remote_turn::CHANNEL)).then_some("via Crab Remote")
}

/// A bubble's header line: its time, and the origin label after it when
/// the row came from a remote app (#3456).
pub fn stamp_with_origin(stamp: String, origin: Option<&str>) -> String {
    match origin_label(origin) {
        Some(label) if stamp.is_empty() => label.to_string(),
        Some(label) => format!("{stamp} \u{b7} {label}"),
        None => stamp,
    }
}
