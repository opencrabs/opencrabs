//! Which key leaves or enters a screen, decided by one pure table.
//!
//! The window used to answer these chords inline in `on_key`, in an order that
//! mattered and was impossible to test: the branch that leaves the usage
//! ledger sat between an editor gate and a busy gate, and whether it ever ran
//! could only be learned by pressing keys in a real window (#2335 shipped on a
//! test that greps its own source). The table here takes the key, the
//! modifiers and the current screen, and returns the action. No window, no
//! focus, no context: so the routing is exercised by ordinary unit tests.

use crate::Screen;

/// What a screen chord asks the window to do. The caller owns the effect; this
/// type only names it, which is what lets the table stay pure.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScreenAction {
    /// ctrl+u from anywhere that is not the ledger.
    EnterUsage,
    /// ctrl+u or esc while the ledger is showing.
    LeaveUsage,
    /// ctrl+g while the conversation is showing.
    EnterFiles,
    /// ctrl+g or esc while the files list is showing.
    LeaveFiles,
    /// alt+p opens the project organizer without taking a printable rail key.
    EnterProjects,
    /// alt+p while the organizer is showing returns to the conversation.
    LeaveProjects,
    /// esc while Mission Control is showing.
    LeaveMissionControl,
    /// ctrl+h, or Cmd+? on a Mac.
    ToggleHelp,
}

/// Where focus belongs once a screen is showing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FocusTarget {
    /// The message composer, so typing lands without a click.
    Composer,
    /// The window root, so screen keys have a known receiver rather than
    /// relying on gpui's fallback for an element that is no longer drawn.
    Root,
}

/// The modifiers that matter to the screen table, copied out of a keystroke so
/// the table does not depend on gpui's event types.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ChordMods {
    pub control: bool,
    pub shift: bool,
    /// The command key on macOS, the "platform" modifier in gpui.
    pub platform: bool,
    pub alt: bool,
}

/// The painted order of the six focusable Usage cards: the chart/cache row
/// left to right, then the secondary row left to right. The indices stay the
/// shared contract's numbers (0 daily, 1 projects, 2 models, 3 tools,
/// 4 activities, 5 cache); only the desktop traversal walks this ring, because
/// the shared index+1 order skipped the cache card beside the chart (#3503).
pub(crate) const USAGE_FOCUS_RING: [usize; 6] = [0, 5, 1, 2, 3, 4];

/// One Tab (forward) or Shift+Tab (back) step around [`USAGE_FOCUS_RING`],
/// wrapping at both ends. An index outside the ring starts at its head.
pub(crate) fn usage_ring_step(focused: usize, forward: bool) -> usize {
    let at = USAGE_FOCUS_RING
        .iter()
        .position(|&card| card == focused)
        .unwrap_or(0);
    let next = if forward {
        at + 1
    } else {
        at + USAGE_FOCUS_RING.len() - 1
    };
    USAGE_FOCUS_RING[next % USAGE_FOCUS_RING.len()]
}

/// The action a key takes on the screen showing now, or `None` when the key
/// belongs to someone else.
///
/// Escape is deliberately unclaimed on the conversation: backing out of the
/// chat into the ledger was the mixing the owner called out, and Esc must
/// never close the window.
pub fn screen_chord(key: &str, mods: ChordMods, screen: Screen) -> Option<ScreenAction> {
    if key == "escape" {
        return match screen {
            Screen::Usage => Some(ScreenAction::LeaveUsage),
            Screen::Files => Some(ScreenAction::LeaveFiles),
            Screen::MissionControl => Some(ScreenAction::LeaveMissionControl),
            Screen::Chat
            | Screen::Models
            | Screen::Skills
            | Screen::Projects
            | Screen::Onboard
            | Screen::DirectoryPicker => None,
        };
    }
    if mods.alt && !mods.control && !mods.shift && !mods.platform && key == "p" {
        return Some(match screen {
            Screen::Projects => ScreenAction::LeaveProjects,
            _ => ScreenAction::EnterProjects,
        });
    }
    // ctrl+shift+u, not ctrl+u: plain ctrl+u is delete-to-line-start in the
    // composer, the TUI's binding (#2430).
    if mods.control && mods.shift && key == "u" {
        return Some(match screen {
            Screen::Usage => ScreenAction::LeaveUsage,
            _ => ScreenAction::EnterUsage,
        });
    }
    if mods.control && key == "g" {
        return Some(match screen {
            Screen::Chat => ScreenAction::EnterFiles,
            _ => ScreenAction::LeaveFiles,
        });
    }
    // Cmd+? is the same door for a hand already on the command key: the
    // platform reports it as `/` with shift, and a layout that reports the
    // glyph itself is answered too.
    let cmd_question = mods.platform && (key == "?" || (key == "/" && mods.shift));
    if (mods.control && key == "h") || cmd_question {
        return Some(ScreenAction::ToggleHelp);
    }
    None
}

/// An inline overlay that can hold the keyboard while it is open. The caller
/// passes them bottom to top, so the last one is what the user is nearest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayId {
    /// The session rail, armed with Tab.
    Rail,
    /// A session's running tasks, armed with Down from the composer.
    Tasks,
    /// A session's follow-up offer, armed with Up from the composer (#3101).
    Options,
    /// One task opened into its full view, which covers the window.
    TaskDetail,
    /// The rail's find field, armed with ctrl+f.
    RailFind,
    /// The topic name prompt.
    TopicPrompt,
    /// The read only topic facts panel.
    TopicInfo,
    /// The key reference, filter included.
    Help,
    /// The delete confirmation.
    ConfirmDelete,
    /// The multi select that groups existing sessions under a parent row.
    GroupPick,
    /// A warning that stopped a pick and waits on its one answer.
    Warning,
    /// A file preview, which covers the window.
    Preview,
    /// The built-in editor a bang command opened (#3163), which covers the
    /// window and owns the keyboard while it is up.
    Editor,
    /// A row's context menu.
    RailMenu,
    /// Waiting for a second session while a split is set up.
    SplitPick,
    /// The forward destination picker (#2608): one filter field the user
    /// types into. Without it the owner stayed `Composer`, the caret repair
    /// kept focus on the field the picker stands in for (the chat's, or a
    /// paired crab's), and that editor took every character (#3412).
    ForwardPick,
    /// A remote crab's panel. It draws the only composer on screen, so the
    /// keyboard is its own: without this the owner stayed `Composer`, the
    /// caret went to the local editor that is not drawn, and every character
    /// (IME included) landed in a draft nobody could see.
    RemoteCrab,
    /// The pairing form: three fields and a submit.
    InstancePair,
    /// The badge's mark editor: one field.
    InstanceGlyph,
    /// A paired crab's new address (#3250): one field.
    InstanceRepoint,
    /// The co-work picker (#3450): no field of its own, arrows, space and
    /// enter belong to the root. Without this the owner stayed `Composer`,
    /// the caret repair kept the keys on the hidden editor, and the picker
    /// fought the composer for every character.
    InstanceCowork,
    /// Seeker.
    CommandPalette,
    /// The theme modal, which owns the window while it is open (#2619).
    Themes,
    /// The settings modal, which owns the window while it is open (#2878).
    Settings,
}

/// Who answers a keystroke. Exactly one of these is true at a time, which is
/// what the window lacked: every inline overlay opened while the composer
/// stayed focused, so the composer's keymap answered Enter and the arrows
/// under a field that claimed to own them (#2454, #2455).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyboardOwner {
    /// Nothing else is showing, so typing belongs to the message field.
    Composer,
    /// An inline overlay is on top and takes every key.
    Overlay(OverlayId),
    /// A full screen is showing, so its own key branch answers.
    Screen(Screen),
}

/// Who holds the keys right now, read off the window. The mirror of
/// [`KeyboardOwner`]: that one says who should answer, this one says who
/// does, and a repair is the distance between the two (#3451).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaretHolder {
    /// No element is focused.
    Nothing,
    /// The field the keyboard belongs to.
    Composer,
    /// The window root, which owns overlays and non-chat screens.
    Root,
    /// A rewrite open on a row (#2826): a field that owns the keys on
    /// purpose, until it is sent or closed.
    Rewrite,
    /// Any other field: a neighbouring pane's, the remote's, a closed
    /// prompt's.
    Field,
}

impl CaretHolder {
    /// The name the caret receipt writes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Nothing => "none",
            Self::Composer => "composer",
            Self::Root => "root",
            Self::Rewrite => "rewrite",
            Self::Field => "field",
        }
    }
}

/// The one decision. Overlays win in stack order, then a screen that is not
/// the conversation, then the composer.
pub fn keyboard_owner(overlays: &[OverlayId], screen: Screen) -> KeyboardOwner {
    // A remote crab on top draws the only composer on screen, and the window
    // resolves that composer through `keyboard_field` (#3133): its keys are the
    // composer's, not the root's. A root owner made the render pull the caret
    // out of the remote field every frame and dropped the key between (#3363).
    if let Some(OverlayId::RemoteCrab) = overlays.last() {
        return KeyboardOwner::Composer;
    }
    if let Some(top) = overlays.last() {
        return KeyboardOwner::Overlay(*top);
    }
    match screen {
        Screen::Chat => KeyboardOwner::Composer,
        other => KeyboardOwner::Screen(other),
    }
}

/// Whether the Seeker may open over this overlay stack.
///
/// Only when nothing else owns the keyboard, so two overlays never stack and
/// the card always has something to hand focus back to. A remote crab is not
/// "something else": its panel draws the only composer on screen, the same
/// reading `keyboard_owner` gives it (#3363), so the card opens over it the
/// way it opens over the local composer (#3377). Whatever sits above the crab
/// still blocks.
pub fn seeker_may_open(overlays: &[OverlayId]) -> bool {
    overlays
        .iter()
        .all(|overlay| *overlay == OverlayId::RemoteCrab)
}

/// Where focus belongs for an owner: the composer only when the composer owns
/// the keyboard, the window root otherwise. Focus is the mechanism, so the
/// composer's keymap and its input handler are out of the dispatch path while
/// anything else is open, instead of each overlay patching around them.
pub fn focus_target(owner: KeyboardOwner) -> FocusTarget {
    match owner {
        KeyboardOwner::Composer => FocusTarget::Composer,
        KeyboardOwner::Overlay(_) | KeyboardOwner::Screen(_) => FocusTarget::Root,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: ChordMods = ChordMods {
        control: false,
        shift: false,
        platform: false,
        alt: false,
    };
    const CTRL_SHIFT: ChordMods = ChordMods {
        control: true,
        shift: true,
        platform: false,
        alt: false,
    };

    const CTRL: ChordMods = ChordMods {
        control: true,
        shift: false,
        platform: false,
        alt: false,
    };

    #[test]
    fn esc_leaves_usage() {
        assert_eq!(
            screen_chord("escape", PLAIN, Screen::Usage),
            Some(ScreenAction::LeaveUsage)
        );
    }

    #[test]
    fn ctrl_shift_u_leaves_usage() {
        assert_eq!(
            screen_chord("u", CTRL_SHIFT, Screen::Usage),
            Some(ScreenAction::LeaveUsage)
        );
    }

    #[test]
    fn esc_leaves_mission_control() {
        assert_eq!(
            screen_chord("escape", PLAIN, Screen::MissionControl),
            Some(ScreenAction::LeaveMissionControl)
        );
    }

    #[test]
    fn esc_leaves_files() {
        assert_eq!(
            screen_chord("escape", PLAIN, Screen::Files),
            Some(ScreenAction::LeaveFiles)
        );
    }

    #[test]
    fn ctrl_shift_u_enters_usage() {
        assert_eq!(
            screen_chord("u", CTRL_SHIFT, Screen::Chat),
            Some(ScreenAction::EnterUsage)
        );
        assert_eq!(
            screen_chord("u", CTRL_SHIFT, Screen::Files),
            Some(ScreenAction::EnterUsage)
        );
    }

    #[test]
    fn plain_ctrl_u_is_left_to_the_composer() {
        assert_eq!(screen_chord("u", CTRL, Screen::Chat), None);
    }

    #[test]
    fn esc_on_chat_is_unclaimed() {
        assert_eq!(screen_chord("escape", PLAIN, Screen::Chat), None);
        assert_eq!(screen_chord("escape", PLAIN, Screen::Models), None);
    }

    #[test]
    fn ctrl_g_toggles_files() {
        assert_eq!(
            screen_chord("g", CTRL, Screen::Chat),
            Some(ScreenAction::EnterFiles)
        );
        assert_eq!(
            screen_chord("g", CTRL, Screen::Files),
            Some(ScreenAction::LeaveFiles)
        );
    }

    #[test]
    fn ctrl_h_opens_the_key_reference() {
        assert_eq!(
            screen_chord("h", CTRL, Screen::Chat),
            Some(ScreenAction::ToggleHelp)
        );
    }

    #[test]
    fn cmd_question_opens_the_key_reference() {
        let cmd = ChordMods {
            control: false,
            shift: true,
            platform: true,
            alt: false,
        };
        assert_eq!(
            screen_chord("/", cmd, Screen::Usage),
            Some(ScreenAction::ToggleHelp)
        );
    }

    #[test]
    fn plain_letters_are_unclaimed() {
        for key in ["u", "g", "h", "q", "escape"] {
            assert_eq!(screen_chord(key, PLAIN, Screen::Chat), None, "{key}");
        }
    }

    #[test]
    fn focus_for_screen_puts_the_caret_in_the_composer_on_chat() {
        assert_eq!(
            focus_target(keyboard_owner(&[], Screen::Chat)),
            FocusTarget::Composer
        );
    }

    #[test]
    fn focus_for_screen_puts_focus_on_the_root_off_chat() {
        for screen in [Screen::Usage, Screen::Files, Screen::MissionControl] {
            assert_eq!(
                focus_target(keyboard_owner(&[], screen)),
                FocusTarget::Root,
                "{screen:?}"
            );
        }
    }

    /// The owner is the topmost overlay, whatever the screen says. Before
    /// this, an overlay opened under a focused composer and the composer
    /// kept answering (#2454, #2455).
    #[test]
    fn keyboard_owner_prefers_the_topmost_overlay() {
        let overlays = [OverlayId::Rail, OverlayId::Help, OverlayId::Preview];
        assert_eq!(
            keyboard_owner(&overlays, Screen::Chat),
            KeyboardOwner::Overlay(OverlayId::Preview)
        );
        // A screen does not outrank an overlay either: Seeker opens over
        // the models screen and keeps the keys.
        assert_eq!(
            keyboard_owner(&[OverlayId::CommandPalette], Screen::Models),
            KeyboardOwner::Overlay(OverlayId::CommandPalette)
        );
    }

    #[test]
    fn keyboard_owner_falls_back_to_the_screen_then_the_composer() {
        assert_eq!(keyboard_owner(&[], Screen::Chat), KeyboardOwner::Composer);
        assert_eq!(
            keyboard_owner(&[], Screen::Models),
            KeyboardOwner::Screen(Screen::Models)
        );
        // The theme modal is an overlay, not a screen, so it outranks whichever
        // screen it was opened over (#2619).
        assert_eq!(
            keyboard_owner(&[OverlayId::Themes], Screen::MissionControl),
            KeyboardOwner::Overlay(OverlayId::Themes)
        );
        // The settings modal obeys the same law (#2878).
        assert_eq!(
            keyboard_owner(&[OverlayId::Settings], Screen::Models),
            KeyboardOwner::Overlay(OverlayId::Settings)
        );
    }

    /// Focus is the whole mechanism: an overlay gets the window root, so the
    /// composer's keymap is not in the dispatch path at all.
    #[test]
    fn only_the_composer_owner_focuses_the_composer() {
        for owner in [
            KeyboardOwner::Overlay(OverlayId::RailFind),
            KeyboardOwner::Overlay(OverlayId::ConfirmDelete),
            KeyboardOwner::Screen(Screen::Usage),
        ] {
            assert_eq!(focus_target(owner), FocusTarget::Root, "{owner:?}");
        }
        assert_eq!(focus_target(KeyboardOwner::Composer), FocusTarget::Composer);
    }

    /// A remote crab's panel draws the only composer on screen, and since
    /// #3133 that composer is an `Editor` the window resolves through
    /// `keyboard_field`. So the keys belong to the composer, not to the root:
    /// a root owner made the render's leak repair pull the caret out of the
    /// remote field on every frame, the key handler hand it back, and the
    /// keystroke in between was dropped, so a letter took three presses to
    /// show up (#3363). The overlay stays in the stack for everything else
    /// that reads it (the Seeker, the send gate).
    #[test]
    fn a_remote_crab_leaves_the_keyboard_on_its_own_composer() {
        assert_eq!(
            keyboard_owner(&[OverlayId::RemoteCrab], Screen::Chat),
            KeyboardOwner::Composer
        );
        assert_eq!(
            focus_target(keyboard_owner(&[OverlayId::RemoteCrab], Screen::Chat)),
            FocusTarget::Composer
        );
    }

    /// The same hole for the two instance forms and the co-work picker: a
    /// character typed into the pairing form or the mark editor reached the
    /// hidden editor, so the field looked dead and "guardar" wrote an empty
    /// mark. The picker owns no field, but the same law holds (#3450).
    #[test]
    fn the_instance_forms_take_the_keyboard_too() {
        for overlay in [
            OverlayId::InstancePair,
            OverlayId::InstanceGlyph,
            OverlayId::InstanceRepoint,
            OverlayId::InstanceCowork,
        ] {
            assert_eq!(
                keyboard_owner(&[overlay], Screen::Chat),
                KeyboardOwner::Overlay(overlay),
                "{overlay:?}"
            );
            assert_eq!(
                focus_target(KeyboardOwner::Overlay(overlay)),
                FocusTarget::Root
            );
        }
    }

    /// Tab still arms the rail over a remote crab: the rail sits higher in the
    /// stack because a key put it there, and its arrows must keep answering.
    #[test]
    fn the_rail_outranks_a_remote_crab() {
        assert_eq!(
            keyboard_owner(&[OverlayId::RemoteCrab, OverlayId::Rail], Screen::Chat),
            KeyboardOwner::Overlay(OverlayId::Rail)
        );
    }

    /// The Seeker opens over a remote crab (#3377). The crab's panel is the
    /// conversation on screen, not a modal: `keyboard_owner` already reads it
    /// as the composer (#3363), and the Seeker's guard has to read it the
    /// same way, or alt+space, cmd-k and both Seeker buttons do nothing while
    /// a crab is open. Anything opened above the crab still blocks the card,
    /// exactly as it does over the local composer.
    #[test]
    fn the_seeker_opens_over_a_remote_crab() {
        assert!(seeker_may_open(&[]));
        assert!(seeker_may_open(&[OverlayId::RemoteCrab]));
        for top in [
            OverlayId::Rail,
            OverlayId::Tasks,
            OverlayId::Help,
            OverlayId::Preview,
            OverlayId::RailMenu,
            OverlayId::InstancePair,
            OverlayId::CommandPalette,
            OverlayId::Themes,
            OverlayId::Settings,
        ] {
            assert!(!seeker_may_open(&[top]), "{top:?} alone");
            assert!(
                !seeker_may_open(&[OverlayId::RemoteCrab, top]),
                "{top:?} over a remote crab"
            );
        }
    }
}
