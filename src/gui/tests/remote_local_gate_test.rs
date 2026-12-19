// Every slice below goes through `get`: find offsets are boundary-safe by
// construction, and the byte-slice ratchet counts bare indexing as a site
// (scripts/check-byte-slice-ratchet.py).

//! The local-only gate (#3314), read both ways: the card's marking, tested by
//! calling it, and the doors, tested as source text because they need a live
//! window to run.
//!
//! The rule is one sentence: with a paired crab on screen, a command that
//! names this machine does not act here. It is enforced in the dispatch (so a
//! typed line and a click share one door) and shown in the card, so the row
//! and the act cannot disagree.

use crate::command_palette::rows;
use crate::text_commands;
use opencrabs::ui_core::commands;
use opencrabs::ui_core::palette::{PaletteAction, PaletteItem, PaletteKind, PaletteState};

fn item(name: &str, kind: PaletteKind) -> PaletteItem {
    PaletteItem::new(name, "", kind, PaletteAction::RunSlash("/usage"))
}

/// A local-only command prints dimmed with its tag only while the window is on
/// a paired crab; a command that follows the crab, and a row that is not a
/// command at all, are never marked.
#[test]
fn a_local_only_command_is_marked_only_while_a_remote_crab_is_on_screen() {
    let state = PaletteState::new(vec![
        item("/restart", PaletteKind::Command),
        item("/usage", PaletteKind::Command),
        item("Some conversation", PaletteKind::Session),
    ]);

    let local = rows(&state, false);
    assert!(
        local.iter().all(|row| !row.blocked),
        "this machine's own crab runs every row it knows"
    );

    let remote = rows(&state, true);
    let find = |title: &str| {
        remote
            .iter()
            .find(|row| row.title == title)
            .expect("the row prints")
    };
    assert!(
        find("/restart").blocked,
        "/restart cycles this process, so a paired crab must not run it"
    );
    assert!(
        !find("/usage").blocked,
        "a command that follows the crab is not gated"
    );
    assert!(
        !find("Some conversation").blocked,
        "a session row belongs to the crab on screen, so it is never local-only"
    );
}

/// The two maps agree: the phrase the card greys out is the one the dispatch
/// refuses, so a row can never be dimmed and still act.
#[test]
fn the_refusal_list_and_the_card_list_are_one_list() {
    for command in [
        text_commands::TextCommand::Restart,
        text_commands::TextCommand::Whisper,
        text_commands::TextCommand::Profiles,
    ] {
        let name = text_commands::local_only(command).expect("the command is local-only");
        assert_eq!(name, text_commands::name(command));
        assert!(
            commands::is_local_only(name),
            "{name} is refused by the dispatch, so the card must grey it too"
        );
    }
    // `/cd` follows the crab (#3312, #3374, #3395): the picker lists and
    // applies on the host, so a bare `/cd` typed under a remote must reach it.
    // Refused here, it wrote "acts on this machine only" into a notice the
    // remote panel does not draw, and the line read as dead.
    assert_eq!(
        text_commands::local_only(text_commands::TextCommand::Cd),
        None,
        "/cd is answered on the crab on screen, never refused"
    );
    assert!(
        !commands::is_local_only("/cd"),
        "the card does not grey a command the dispatch runs on the crab"
    );
    // And the screens that are not text commands.
    for name in ["/onboard", "/evolve", "/daemon"] {
        assert!(
            commands::is_local_only(name),
            "{name} opens this machine's screen, so it is local-only"
        );
    }
    // A command that composes a turn is never gated.
    // /models and /settings read the crab on screen (#3311, #3310), so the
    // card must not grey them on a remote (#3366).
    for name in [
        "/compact",
        "/goal",
        "/usage",
        "/new",
        "/models",
        "/settings",
    ] {
        assert!(!commands::is_local_only(name), "{name} follows the crab");
    }
}

/// One line after the anchor, so a test can say "this function calls the gate"
/// without a parser.
fn window<'a>(src: &'a str, anchor: &str, len: usize) -> &'a str {
    let at = src
        .find(anchor)
        .unwrap_or_else(|| panic!("{anchor} exists"));
    src.get(at..)
        .and_then(|tail| tail.get(..len.min(tail.len())))
        .expect("find lands on a char boundary")
}

/// The four doors the issue names all ask the gate before acting: the command
/// dispatch, the daemon chip, the log viewer and the evolve arm.
#[test]
fn every_local_door_asks_the_gate_first() {
    let dispatch = include_str!("../dashboard_commands.rs");
    assert!(
        dispatch.contains("pub(crate) fn remote_blocks_local"),
        "the gate is defined once"
    );
    assert!(
        dispatch.contains("text_commands::local_only(command)"),
        "/restart, /whisper, /profiles and /cd are refused by the shared map"
    );
    for anchor in [
        "commands::GuiAction::OpenOnboard(name) => {",
        "commands::GuiAction::Evolve => {",
    ] {
        assert!(
            window(dispatch, anchor, 400).contains("remote_blocks_local"),
            "{anchor} must ask the gate before opening this machine's screen"
        );
    }

    // Settings left the gate (#3394): the modal reads and writes the crab on
    // screen over `config/get` and `config/set` (#3310), so a paired crab's
    // `/settings` opens its own table instead of a refusal.
    assert!(
        !window(dispatch, "commands::GuiAction::OpenSettings => {", 400)
            .contains("remote_blocks_local"),
        "/settings follows the crab on screen and is not refused"
    );

    // /models left the gate (#3366): the picker reads the crab on screen over
    // `models/list` (#3311), so a typed `/models` on a paired crab opens the
    // same picker the footer chevron does instead of a refusal.
    // The arm is one call now, to the opener the chevron uses, so the gate
    // would have to live in that opener, and it does not: a host on screen is
    // handed its own catalogue there.
    let arm = "commands::GuiAction::OpenModels => self.open_models(arg, session, cx),";
    assert!(
        dispatch.contains(arm),
        "/models goes straight to the picker's own opener"
    );
    let models = include_str!("../dashboard_models.rs");
    let open = models
        .split("pub(crate) fn open_models(")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .expect("the picker's opener");
    assert!(
        !open.contains("remote_blocks_local"),
        "/models follows the crab on screen and is not refused"
    );
    assert!(
        open.contains("self.open_remote_models(arg, target, cx);"),
        "a paired crab's /models opens that crab's picker"
    );

    let nav = include_str!("../dashboard_nav.rs");
    let chip = window(nav, "pub(crate) fn start_daemon", 400);
    assert!(
        chip.contains("remote_blocks_local"),
        "the daemon chip installs this machine's service, so it asks the gate"
    );

    let screens = include_str!("../dashboard_screens.rs");
    let logs = window(screens, "if ks.modifiers.shift && ks.key == \"l\" {", 500);
    assert!(
        logs.contains("remote_blocks_local"),
        "the log viewer reads this machine's log, so it asks the gate"
    );

    let render = include_str!("../dashboard_render.rs");
    assert!(
        render.contains("remote: self.crab.as_remote().is_some()"),
        "the card is told which crab the window is on, so it can grey the rows"
    );

    let palette = include_str!("../command_palette.rs");
    assert!(
        palette.contains("child(\"local only\")"),
        "a gated row keeps its place and says why it is dimmed"
    );
}

/// Under a remote crab every Seeker row is one of three things (#3377): it
/// acts on the crab on screen, it touches only this window's chrome, or it is
/// not listed. The third is for rows whose only path is this machine's crab
/// behind the remote view: topics, pins and splits are local stores the
/// remote rail does not carry, so a pick there would change a crab nobody is
/// looking at.
#[test]
fn a_seeker_row_under_a_remote_acts_on_the_crab_or_is_not_listed() {
    use crate::dashboard_finder::{RemoteRow, remote_row};
    use opencrabs::ui_core::palette::{Channel, CrabPick, Surface};
    use opencrabs::ui_core::split::Layout;

    for action in [
        PaletteAction::RunSlash("/compact"),
        PaletteAction::OpenSession(7),
        PaletteAction::SwitchModel {
            provider: "anthropic".to_string(),
            model: "claude".to_string(),
        },
        PaletteAction::RunSkill("/review".to_string()),
        PaletteAction::RunUserCommand("/deploy".to_string()),
        PaletteAction::SetupChannel(Channel::Telegram),
        PaletteAction::Ask("what changed".to_string()),
        PaletteAction::ToggleDictation,
    ] {
        assert_eq!(
            remote_row(&action),
            RemoteRow::Crab,
            "{action:?} acts on the crab on screen"
        );
    }
    for action in [
        PaletteAction::OpenSurface(Surface::Help),
        PaletteAction::OpenSidebar,
        PaletteAction::CloseSidebar,
        PaletteAction::OpenDocs("/docs".to_string()),
        PaletteAction::Calc {
            answer: "4".to_string(),
        },
        PaletteAction::Crab(CrabPick::Switch(None)),
    ] {
        assert_eq!(
            remote_row(&action),
            RemoteRow::Window,
            "{action:?} is this window's chrome"
        );
    }
    for action in [
        PaletteAction::NewTopic,
        PaletteAction::NewTopicOn(7),
        PaletteAction::Favorite,
        PaletteAction::FavoriteToggle(7),
        PaletteAction::GroupTopics,
        PaletteAction::GroupTopicsOn(7),
        PaletteAction::BeginSplit(Layout::Side),
    ] {
        assert_eq!(
            remote_row(&action),
            RemoteRow::Hidden,
            "{action:?} has no path to the crab on screen"
        );
    }
}

/// The card's rows and its pick follow the table above (#3377), read as
/// source text because both need a live window. Before this, a remote crab
/// on screen got this machine's rows and this machine's acts: a session row
/// opened a local conversation behind the panel and a command row ran in a
/// session the panel was not drawing.
#[test]
fn the_seeker_lists_and_acts_on_the_remote_crab() {
    let finder = include_str!("../dashboard_finder.rs");
    let items = window(finder, "pub(crate) fn finder_items(&self)", 6000);
    assert!(
        items.contains("self.remote_rail_rows()"),
        "the conversation rows are the crab's, from the remote rail's own list"
    );
    assert!(
        items.contains("remote_row(&item.action) != RemoteRow::Hidden"),
        "a row with no path to the crab is not listed under a remote"
    );

    let pick = window(finder, "pub(crate) fn run_finder_pick(", 3000);
    assert!(
        pick.contains("RemoteRow::Hidden"),
        "the pick refuses a row the table hides, even if one slips into the list"
    );
    for door in ["self.open_remote_session_by_id(", "self.seeker_send("] {
        assert!(pick.contains(door), "the pick walks {door}");
    }
    let dictation = window(finder, "PaletteAction::ToggleDictation => {", 1200);
    assert!(
        dictation.contains("self.keyboard_field(cx)"),
        "the dictation row hands the take to the field on screen, the crab's \
         under a remote, not the hidden local composer"
    );
    let send = window(finder, "fn seeker_send(", 1200);
    assert!(
        send.contains("self.send_remote_text(text, cx)"),
        "a command, a skill or a question goes through the remote composer's \
         own send, so the slash route (#3366) decides where it runs"
    );
    let model = window(
        finder,
        "PaletteAction::SwitchModel { provider, model } =>",
        900,
    );
    assert!(
        model.contains("self.open_models("),
        "a model row under a remote takes the footer chip's door, which \
         switches on the host (#3311)"
    );

    let rail = include_str!("../dashboard_rail.rs");
    assert!(
        rail.contains("self.open_remote_session_by_id(id, cx)"),
        "the rail and the card open a remote session through one door"
    );
}
