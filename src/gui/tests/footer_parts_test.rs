//! The footer identity row's chips, and what each one opens.
//!
//! The row is split so the session can open the rail, the model `/models` and
//! the place `/cd` (#3276, #3290). The split lives in `status.rs` as pure
//! data, so these tests need no window: the parts are what the row paints, in
//! the order the row paints them, and the doors ride the right runs.

use crate::status::{DOWN_ARROW, FooterPart, FooterPartKind, footer_parts, place_chip};

fn kinds(parts: &[FooterPart]) -> Vec<FooterPartKind> {
    parts.iter().map(|p| p.kind).collect()
}

fn texts(parts: &[FooterPart]) -> Vec<&str> {
    parts.iter().map(|p| p.text.as_str()).collect()
}

/// Three chips in the order the row paints them: session, model, place.
#[test]
fn the_row_is_three_chips_in_paint_order() {
    let parts = footer_parts("chat", "zai/glm-5.4", "~/srv/rs/opencrabs", "main");
    assert_eq!(
        texts(&parts),
        vec!["chat ▾", "glm-5.4 ▾", "📁 opencrabs (main) ▾"],
        "session, model, place — each one a chip with its arrow"
    );
    assert_eq!(
        kinds(&parts),
        vec![
            FooterPartKind::Sessions,
            FooterPartKind::Models,
            FooterPartKind::Directory,
        ],
        "the session opens the rail, the model opens /models and the place \
         opens /cd; nothing on the row is inert any more (#3290)"
    );
    // Every door says it is a door: the arrow rides each clickable run.
    for part in &parts {
        assert!(
            part.text.ends_with(DOWN_ARROW),
            "chip {:?} carries no dropdown arrow (#3290)",
            part.text
        );
    }
}

/// The chip names the model, not the pair. The provider stays in /models
/// where the full pair lives, and the model is the thing a click changes
/// (#3290). A namespaced model collapses to its leaf name.
#[test]
fn the_model_chip_names_only_the_model() {
    let parts = footer_parts("chat", "zai/glm-5.4", "~/srv/rs/opencrabs", "main");
    assert_eq!(texts(&parts)[1], "glm-5.4 ▾");
    assert_eq!(parts[1].kind, FooterPartKind::Models);
    // An already-short name passes through untouched.
    let short = footer_parts("chat", "glm-5.4", "~", "main");
    assert_eq!(texts(&short)[1], "glm-5.4 ▾");
}

/// The place chip names the project and its branch, one run, so `/cd` has a
/// target and the bar says which checkout the branch belongs to (#3290).
#[test]
fn the_place_chip_is_the_project_and_its_branch() {
    assert_eq!(
        place_chip("~/srv/rs/opencrabs", "main"),
        "📁 opencrabs (main)"
    );
    // No repo, no parens: a dash is the caller's no-branch answer (#2817
    // follow-up: footer_place prints `-` before it ever reaches here).
    assert_eq!(place_chip("~", "-"), "📁 ~");
    // A path with nothing nameable at its end keeps the whole address rather
    // than an empty chip.
    assert_eq!(place_chip("/", "main"), "📁 / (main)");
}

/// The three chips are wired in the paint (#3290). Read as source text:
/// the paint is a GUI-binary surface a unit test cannot build a window for.
#[test]
fn the_window_footer_chips_are_wired_to_their_doors() {
    // The row is built by the composer chrome since #3365, so a paired crab's
    // panel draws the same doors.
    let render = include_str!("../composer_chrome.rs");
    assert!(
        render.contains("FooterPartKind::Sessions => div()"),
        "the session chip has a paint arm of its own"
    );
    assert!(
        render.contains("this.set_rail_open(true, cx)"),
        "the session chip opens the rail (#3290)"
    );
    assert!(
        render.contains("crate::status::DOWN_ARROW"),
        "the Seeker pill carries the same dropdown arrow"
    );
}

/// The pane's own name is the rail's door too (#3290): in a split the window
/// footer stands down and the session lives in the header, so the header
/// carries the same open the window footer's session chip does. Read as
/// source text, same reason as the window footer test above.
#[test]
fn the_pane_header_name_opens_the_rail() {
    let chrome = include_str!("../pane_chrome.rs");
    assert!(
        chrome.contains("pane-title-"),
        "the title child is stateful, so it can carry an on_click"
    );
    assert!(
        chrome.contains(".on_click(open_sessions)"),
        "the name opens the rail, not nothing"
    );
    let view = include_str!("../pane_view.rs");
    assert!(
        view.contains("this.set_rail_open(true, cx)"),
        "the header door is the same set_rail_open the footer chip uses"
    );
}

/// The split pane's status row carries the same chips as the window footer
/// (#3290): model, place and Seeker are doors scoped to the pane's own
/// session, and a click hands the pane the keyboard before its door opens.
/// Read as source text, same reason as the tests above.
#[test]
fn the_pane_footer_chips_are_wired_to_their_doors() {
    let chrome = include_str!("../pane_chrome.rs");
    assert!(chrome.contains("enum PaneFooterPartKind"));
    assert!(
        chrome.contains("this.focus_pane(session, cx)"),
        "a chip click means THAT pane, not the old keyboard owner"
    );
    assert!(chrome.contains("this.open_models(None, Some(session), cx)"));
    assert!(chrome.contains("this.open_cd_picker(cx)"));
    assert!(chrome.contains("this.open_finder(cx)"));

    let panes = include_str!("../dashboard_panes.rs");
    assert!(panes.contains("pub(crate) fn pane_footer_parts("));
    assert!(panes.contains("pub(crate) fn focus_pane("));
    assert!(
        panes.contains("pane_branches"),
        "the per-pane branch comes from a cache, not a per-frame git call"
    );
}

/// A paired crab's footer names the HOST's model, or a dash (#3373). Measured
/// 10 Dec: the crab ran `opencrabs`/`combo`, reported no model on the wire,
/// and the footer read this machine's `opus-5-5`. A host that answers no model
/// must never be shown as running ours.
#[test]
fn a_remote_footer_with_no_host_model_reads_a_dash() {
    use crate::composer_chrome::remote_chrome_model;
    use opencrabs::remote::instance_client::RemoteFacts;

    // No facts at all: the host has not answered yet, or never will.
    assert_eq!(remote_chrome_model(None), "-");
    // Facts without a model, as an older host answers.
    assert_eq!(remote_chrome_model(Some(&RemoteFacts::unknown())), "-");
    // A blank model is no model.
    let blank = RemoteFacts {
        model: Some("  ".to_string()),
        ..RemoteFacts::unknown()
    };
    assert_eq!(remote_chrome_model(Some(&blank)), "-");
    // The host's own model passes through as it reported it.
    let combo = RemoteFacts {
        provider: Some("opencrabs".to_string()),
        model: Some("combo".to_string()),
        ..RemoteFacts::unknown()
    };
    assert_eq!(remote_chrome_model(Some(&combo)), "combo");
    // And the chip names the dash, never a local fallback.
    let parts = footer_parts("chat", &remote_chrome_model(None), "~", "-");
    assert_eq!(texts(&parts)[1], format!("- {DOWN_ARROW}"));
}

/// A paired crab's folder chip names the HOST's directory, or a dash
/// (#3373). The place had the same fallback the model had: keyed on the
/// facts, a host that had not sent them fell through to the local bridge,
/// and the chip named this machine's directory under the crab's session.
#[test]
fn a_remote_footer_with_no_host_facts_names_no_local_folder() {
    use crate::composer_chrome::remote_chrome_place;
    use opencrabs::remote::instance_client::RemoteFacts;

    let dash = ("-".to_string(), "-".to_string());
    // No facts at all: the host has not answered yet.
    assert_eq!(remote_chrome_place(None), dash);
    // Facts with no directory, as an older host answers.
    assert_eq!(remote_chrome_place(Some(&RemoteFacts::unknown())), dash);
    // The host's own directory and branch pass through.
    let host = RemoteFacts {
        working_directory: "/srv/host/project".to_string(),
        branch: Some("main".to_string()),
        ..RemoteFacts::unknown()
    };
    assert_eq!(
        remote_chrome_place(Some(&host)),
        ("/srv/host/project".to_string(), "main".to_string())
    );
    // A directory with no branch keeps the directory and dashes the branch.
    let bare = RemoteFacts {
        working_directory: "/srv/host/project".to_string(),
        ..RemoteFacts::unknown()
    };
    assert_eq!(remote_chrome_place(Some(&bare)).1, "-");
    // And the chip names the dash, never a local folder.
    let (cwd, branch) = remote_chrome_place(None);
    let parts = footer_parts("chat", "-", &cwd, &branch);
    assert_eq!(texts(&parts)[2], format!("📁 - {DOWN_ARROW}"));
}

/// The place is resolved through that one helper whenever a crab is on
/// screen, before the local bridge is ever asked (#3373). Read as source
/// text: `footer_place` reads the window's state.
#[test]
fn the_footer_place_never_falls_back_to_this_machine_on_a_remote() {
    let panes = include_str!("../dashboard_panes.rs");
    let (_, place) = panes
        .split_once("pub(crate) fn footer_place(")
        .expect("the footer's place exists");
    let (place, _) = place
        .split_once("\n    pub(crate) fn ")
        .expect("the place ends at the next item");
    let remote = place
        .find("if self.instance_remote_open() {")
        .expect("the remote arm is keyed on the open remote, not on its facts");
    let helper = place
        .find("return remote_chrome_place(self.remote_facts());")
        .expect("the remote arm reads the host's place only");
    let local = place
        .find("agent_bridge::bridge()")
        .expect("a local chat still reads its bridge");
    assert!(
        remote < helper && helper < local,
        "the remote arm returns before the local bridge is ever asked"
    );
}

/// The identity row reads the remote model through that one helper whenever
/// a crab is on screen, and only reaches the local bridge for a local chat
/// (#3373). Read as source text: the row is a GUI paint.
#[test]
fn the_identity_row_never_falls_back_to_the_local_model_on_a_remote() {
    let chrome = include_str!("../composer_chrome.rs");
    let (_, row) = chrome
        .split_once("pub(crate) fn identity_footer(")
        .expect("the identity row exists");
    let (row, _) = row
        .split_once("let (cwd, branch) = self.footer_place();")
        .expect("the model is resolved before the place");
    let remote = row
        .find("if self.instance_remote_open() {")
        .expect("the remote arm is keyed on the open remote, not on its facts");
    let helper = row
        .find("remote_chrome_model(self.remote_facts())")
        .expect("the remote arm reads the host's model only");
    let local = row
        .find("agent_bridge::bridge()")
        .expect("a local chat still reads its bridge");
    assert!(
        remote < helper && helper < local,
        "the remote arm decides before the local bridge is ever asked"
    );
}

/// The folder chip under a paired crab's composer opens the `/cd` picker on
/// the HOST's folders (#3374). The chip called the picker, and the picker
/// looked for a local leaf: with a crab on screen the window holds no chat
/// session, so it wrote "no conversation" into a notice the remote panel
/// does not draw, and the chip read as dead. Read as source text: the chip
/// and the picker are GUI paths a unit test cannot build a window for.
#[test]
fn the_remote_folder_chip_opens_the_host_cd_picker() {
    let chrome = include_str!("../composer_chrome.rs");
    let (_, chip) = chrome
        .split_once("FooterPartKind::Directory => div()")
        .expect("the folder chip has a paint arm of its own");
    let (chip, _) = chip
        .split_once(".child(label)")
        .expect("the chip arm ends at its label");
    assert!(
        chip.contains("this.open_cd_picker(cx)"),
        "the chip runs the picker `/cd` opens, on every surface"
    );

    let screens = include_str!("../dashboard_screens.rs");
    let (_, picker) = screens
        .split_once("pub(crate) fn open_cd_picker(")
        .expect("the picker's open path exists");
    let (picker, _) = picker
        .split_once("\n    pub(crate) fn ")
        .expect("the open path ends at the next item");
    let remote = picker
        .find("Some(remote) if self.instance_remote_open() => Some(remote.session_id)")
        .expect("a crab on screen opens the picker for its own session");
    let local = picker
        .find("self.focused_pane()")
        .expect("a local chat still opens on the reader's leaf");
    assert!(
        remote < local,
        "the crab's session is asked for before the local leaf, which is \
         empty while a crab is on screen"
    );
    assert!(
        picker.contains("self.crab.host_id().is_some()"),
        "the rows are listed on the host (#3312), not on this disk"
    );
    assert!(
        picker.contains("self.cd_session = Some(session)"),
        "the pick applies to the crab's session it was opened for"
    );
}

/// Under a paired crab the `/cd` picker is one screen with two doors and one
/// way out (#3395). The chip and a typed bare `/cd` both land in
/// `open_cd_picker`; Esc on the open picker closes the picker. The remote
/// panel's Esc arm sat ahead of the picker's and answered every Esc while a
/// crab was open, so Esc on the picker left the crab (`instance_clear`) and
/// kept the picker up over this machine's crab, aimed at the host's session.
/// The open is also written to the log: the report that started this had a
/// log with nothing in it after the click, and nothing to tell a dead door
/// from a refused one.
#[test]
fn the_remote_cd_picker_has_two_doors_and_esc_closes_it() {
    let keys = include_str!("../dashboard_keys.rs");
    let (_, escape) = keys
        .split_once("if ev.keystroke.key == \"escape\" {")
        .expect("the window has an Esc branch");
    let remote = escape
        .find("self.remote_key(&ev.keystroke, cx);\n                return;")
        .expect("Esc still leaves an open crab from the conversation");
    let before_remote = escape.get(..remote).expect("find lands on a char boundary");
    let guard = before_remote
        .rfind("if ")
        .and_then(|at| before_remote.get(at..))
        .expect("the remote Esc arm has a condition");
    assert!(
        guard.contains("self.screen == Screen::Chat && self.instance_remote_open()"),
        "the crab's Esc answers only on the conversation; a screen over it \
         (the /cd picker, /models) closes on its own arm first: {guard}"
    );

    let screens = include_str!("../dashboard_screens.rs");
    let (_, picker) = screens
        .split_once("pub(crate) fn open_cd_picker(")
        .expect("the picker's open path exists");
    let (picker, _) = picker
        .split_once("\n    pub(crate) fn ")
        .expect("the open path ends at the next item");
    assert!(
        picker.contains("logging::info(") && picker.contains("\"cd picker: open for"),
        "an open picker leaves a line in the log"
    );
    assert!(
        picker.contains("logging::warn(\"cd picker: no conversation"),
        "a refused open says why in the log, not only in a notice the remote \
         panel does not draw"
    );

    let commands = include_str!("../dashboard_commands.rs");
    let (_, cd) = commands
        .split_once("C::Cd => {")
        .expect("the window answers /cd");
    let (cd, _) = cd.split_once("} else {").expect("bare and path arms");
    assert!(
        cd.contains("self.open_cd_picker(cx)"),
        "a typed bare /cd opens the same picker the chip opens"
    );
}

/// The `/models` picker on a paired crab names the HOST's pair in its header,
/// or a dash (#3366 follow-up). Seen 11 Dec 15:24: the picker listed the BB
/// catalogue with `combo` ticked, and its header read this machine's
/// `claude-cli / opus-5-5 · this session`.
#[test]
fn a_remote_models_header_names_the_host_pair_or_a_dash() {
    use crate::composer_chrome::remote_models_pair;
    use opencrabs::remote::instance_client::RemoteFacts;

    assert_eq!(remote_models_pair(None), "- / -");
    assert_eq!(remote_models_pair(Some(&RemoteFacts::unknown())), "- / -");
    let combo = RemoteFacts {
        provider: Some("opencrabs".to_string()),
        model: Some("combo".to_string()),
        ..RemoteFacts::unknown()
    };
    assert_eq!(remote_models_pair(Some(&combo)), "opencrabs / combo");

    // And the header reads it while a crab is open, before any local bridge.
    let modal = include_str!("../models_modal.rs");
    let remote = modal
        .find("remote_models_pair(")
        .expect("the models header must read the host pair on a crab");
    let bridge = modal
        .find("agent_bridge::bridge()")
        .expect("the local pair still comes from the bridge");
    assert!(
        remote < bridge,
        "the crab branch is decided before the local bridge is read"
    );
}

/// #3518: in a narrow remote pane the session chip kept its full width
/// (`flex_none`), the folder shrank to nothing and the rest of the identity
/// overflowed its cell, under the Seeker pill: `combo ▾ · 📁 ~ ▾` painted as
/// `comb⊔space · seek ▾`. The name truncates like the folder and the row
/// clips. Read as source text: the row is a GUI paint.
#[test]
fn a_long_session_name_truncates_instead_of_running_under_the_seeker() {
    let chrome = include_str!("../composer_chrome.rs");
    let (_, row) = chrome
        .split_once("pub(crate) fn identity_footer(")
        .expect("the identity row exists");
    let (identity, _) = row
        .split_once(".id(\"seeker-hint\")")
        .expect("the Seeker pill closes the row");
    let (_, chip) = identity
        .split_once("FooterPartKind::Sessions => div()")
        .expect("the session chip has a paint arm of its own");
    let (chip, _) = chip
        .split_once(".child(label)")
        .expect("the chip arm ends at its label");
    assert!(
        !chip.contains(".flex_none()"),
        "a name that refuses to shrink pushes the row under the pill: {chip}"
    );
    assert!(
        chip.contains(".min_w_0()") && chip.contains(".truncate()"),
        "the name ends in an ellipsis inside its cell: {chip}"
    );
    assert!(
        identity.contains(".overflow_hidden()"),
        "the identity clips to its cell, so nothing paints past it"
    );
}
