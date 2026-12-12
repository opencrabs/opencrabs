//! The forward picker's filter takes the characters typed at it (#3412).
//!
//! The picker was never an overlay, so the keyboard owner stayed `Composer`
//! while it was up and the frame's caret repair put focus back on the field
//! the picker stands in for: the chat's composer, or the paired crab's field
//! whenever a crab is open. That editor's input handler took every printable
//! key, so `on_key` never pushed one into `forward_query` and the field stayed
//! empty. Arrows, Enter and Esc were the only keys that still answered.
//!
//! The picker now sits in the overlay stack like the split pick, so focus goes
//! to the window root and `on_key`'s forward branch, the one path both a local
//! and a paired crab's picker read, gets the keys.

use crate::Screen;
use crate::dashboard_source::production_half;
use crate::screen_keys::{FocusTarget, KeyboardOwner, OverlayId, focus_target, keyboard_owner};

/// The picker takes the keys off the composer on the chat, and off a paired
/// crab's field too: the crab's panel sits below it in the stack, so it no
/// longer hands the keyboard to its own composer.
#[test]
fn the_forward_picker_owns_the_keyboard_over_either_composer() {
    for stack in [
        &[OverlayId::ForwardPick][..],
        &[OverlayId::RemoteCrab, OverlayId::ForwardPick][..],
    ] {
        let owner = keyboard_owner(stack, Screen::Chat);
        assert_eq!(
            owner,
            KeyboardOwner::Overlay(OverlayId::ForwardPick),
            "{stack:?}"
        );
        assert_eq!(focus_target(owner), FocusTarget::Root, "{stack:?}");
    }
}

/// The window lists the picker while it is open, above the crab's panel, so
/// the stack the test above reads is the one the window builds.
#[test]
fn the_window_lists_an_open_forward_picker_above_the_crab() {
    let src = production_half();
    let open = src
        .split("pub(crate) fn open_overlays(&self)")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("open_overlays");
    let flat: String = open.split_whitespace().collect();
    let crab = flat
        .find("open.push(OverlayId::RemoteCrab);")
        .expect("the crab's panel is in the stack");
    let pick = flat
        .find("ifself.forward_pick.is_some(){open.push(OverlayId::ForwardPick);}")
        .unwrap_or_else(|| panic!("an open forward picker is not an overlay: {flat}"));
    assert!(pick > crab, "the picker must sit above the crab's panel");
}
