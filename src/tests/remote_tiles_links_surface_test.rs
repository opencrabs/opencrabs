//! Tiles and links in a transcript read from a paired crab (#3320).
//!
//! The remote panel draws its rows through the same `transcript::view` the
//! window's own conversation uses, and that renderer used to decide everything
//! from the path alone: `thumbs::picture` decoded whatever sat at the crab's
//! path on THIS disk, `FileFacts::probe` stat-ed it, and a click resolved the
//! same path here. A paired crab's file has nothing to do with this machine's
//! file at that path, so three things are pinned:
//!
//! 1. A remote row states the kind of its attachment and touches no disk: no
//!    thumbnail, no `stat`, and a clip is not handed to a decoder.
//! 2. A destination that only means something on the crab's disk is refused
//!    before anything opens, and the refusal is visible on the panel.
//! 3. What travels (a page, a mail address) still reaches the opener, so the
//!    remote transcript is not inert.
//!
//! The window is a gpui view, which this crate does not drive in a test; those
//! parts read the window's source, the convention the other remote surface
//! tests follow.

use crate::ui_core::links::ClickTarget;

/// The transcript renderer both surfaces share.
const TRANSCRIPT: &str = include_str!("../gui/transcript.rs");
/// The read-only panel that draws a paired crab's conversation.
const PANEL: &str = include_str!("../gui/remote_panel.rs");
/// The window's own conversation.
const WINDOW: &str = include_str!("../gui/dashboard_render.rs");
/// A split pane's conversation, which is always this machine's.
const PANE: &str = include_str!("../gui/pane_view.rs");
/// The click that ends in an open, and the notice a refusal lands on.
const SESSIONS: &str = include_str!("../gui/dashboard_sessions.rs");
/// The pane wiring, which keeps the local rule.
const PANES: &str = include_str!("../gui/dashboard_panes.rs");
/// The resolver whose predicate decides what travels.
const LINKS: &str = include_str!("../ui_core/links.rs");

/// One function's body, from its signature to the next top-level item.
fn body<'a>(src: &'a str, signature: &str) -> &'a str {
    let start = src
        .find(signature)
        .unwrap_or_else(|| panic!("{signature} is gone"));
    let rest = &src[start..];
    let end = rest
        .find("\nfn ")
        .into_iter()
        .chain(rest.find("\n/// "))
        .min()
        .unwrap_or(rest.len());
    &rest[..end]
}

/// Nothing a remote row draws may read this disk (#3320).
#[test]
fn a_remote_tile_states_the_kind_and_reads_no_disk() {
    let cell = body(TRANSCRIPT, "fn attachment_cell(");
    assert!(
        cell.contains("fn attachment_cell(path: &std::path::Path, side: f32, remote: bool)"),
        "the tile has to know whose disk its path names"
    );
    // The picture is the decode: a local image decodes its own path, a remote
    // one only the copy the window holds for it (#3403), never the host's
    // path read against this disk.
    assert!(
        cell.contains("} else if remote {\n        crate::thumbs::remote_copy(path)\n"),
        "a remote image may not be decoded from this machine's copy of its path"
    );
    // The caption is the stat.
    let probe = cell.find("FileFacts::probe(").expect("the stat is here");
    let guard = cell.find("if remote {").expect("the remote branch is here");
    assert!(
        guard < probe,
        "the stat runs before the remote guard, so a remote tile stat-ed the local disk"
    );
    // And the glyph still says what the file is, so the row is not blank.
    for glyph in ["\\u{1f3ac}", "\\u{1f3a4}", "\\u{1f5bc}", "\\u{1f4c4}"] {
        assert!(
            cell.contains(glyph),
            "the glyph {glyph} is what a remote tile shows instead"
        );
    }
}

/// A clip over the wire is a file, never something to decode (#3320).
#[test]
fn a_remote_clip_is_not_handed_to_the_player() {
    let strip = body(TRANSCRIPT, "fn history_attachments(");
    assert!(
        strip.contains("remote: bool"),
        "the strip has to know whose disk its paths name"
    );
    let guard = strip
        .find("if remote {")
        .expect("the remote branch that skips the player");
    let player = strip
        .find("composer_orb::player_plain(")
        .expect("the audio row is still here for local files");
    assert!(
        guard < player,
        "the player is built before the remote branch, so a remote clip was decoded"
    );
    // The remote branch hands the clip to the tiles instead of dropping it.
    assert!(
        strip.contains("(Vec::new(), paths.iter().collect())"),
        "a remote clip still belongs on screen, as a glyph tile"
    );
}

/// The flag comes from the surface's own origin, not from the window's mode.
#[test]
fn the_flag_follows_the_rows_origin() {
    let hooks = body(PANEL, "fn read_only_hooks(");
    assert!(
        hooks.contains("remote: true"),
        "the panel draws the crab's rows, so it says so"
    );
    for (name, src) in [("the window", WINDOW), ("a pane", PANE)] {
        assert!(
            src.contains("remote: false"),
            "{name} draws this machine's rows, so it says so"
        );
    }
    // And the renderer threads it into the strip that builds the tiles. The
    // call carries four arguments, so rustfmt writes it across lines: the pin
    // compares the source with its whitespace collapsed, or a reformat reads
    // as a renderer that dropped the flag.
    let flat: String = TRANSCRIPT.split_whitespace().collect();
    assert!(
        flat.contains("history_attachments(&paths,attachment_width,handlers,remote"),
        "the strip is called without the origin, so every tile read this disk"
    );
}

/// A page and a mail address are the only destinations that travel (#3320).
#[test]
fn only_what_travels_opens_away_from_home() {
    for url in [
        "https://opencrabs.dev/docs",
        "http://127.0.0.1:8080/",
        "mailto:geral4x@gmail.com",
        "HTTPS://OPENCrabs.DEV",
    ] {
        assert!(
            ClickTarget::Url(url.to_string()).opens_anywhere(),
            "{url} opens from any machine"
        );
    }
    for url in [
        "file:///home/loonix/notes.md",
        "vscode://file/home/loonix/notes.md",
        "ftp://example.com/pub",
        "zotero://select/items/1",
    ] {
        assert!(
            !ClickTarget::Url(url.to_string()).opens_anywhere(),
            "{url} names an app or a disk, not a page"
        );
    }
    assert!(
        !ClickTarget::File(std::path::PathBuf::from("/home/loonix/notes.md")).opens_anywhere(),
        "a path is one machine's arrangement"
    );
}

/// The refusal happens before anything opens, and it is said on the panel.
#[test]
fn a_remote_file_target_is_refused_before_it_opens() {
    let open = body(SESSIONS, "pub(crate) fn open_transcript_target(");
    assert!(
        open.contains("if self.instance_remote_open() && !target.opens_anywhere() {"),
        "the crab's rows have to be told apart from this machine's"
    );
    let guard = open.find("!target.opens_anywhere()").expect("the guard");
    let opener = open
        .find("self.open_local_target(target, cx)")
        .expect("the local open");
    assert!(
        guard < opener,
        "the local open runs before the guard, so a remote path was read here"
    );
    assert!(
        open.contains("self.remote_notice("),
        "a refused click that says nothing reads as a broken window"
    );
    let notice = body(SESSIONS, "pub(crate) fn remote_notice(");
    assert!(
        notice.contains("transcript.notice = Some("),
        "the refusal has to land where the reader is looking"
    );
}

/// A pane is this machine's even while a paired crab owns the column (#3320).
#[test]
fn a_pane_keeps_opening_its_own_files() {
    let pane = PANES
        .split("pane_copy.set_open_target_listener")
        .nth(1)
        .expect("the pane's listener");
    assert!(
        pane.contains("this.open_local_target(target, cx)"),
        "a pane's row would be refused by the remote guard, and it is local"
    );
    assert!(
        !pane.contains("this.open_transcript_target(target, cx)"),
        "the pane still goes through the remote gate"
    );
}

/// The predicate is one rule, so both clients cannot drift (#1772).
#[test]
fn the_travel_rule_has_one_home() {
    assert!(
        LINKS.contains("pub fn opens_anywhere(&self) -> bool"),
        "the rule belongs to the target, not to a caller"
    );
    for (name, src) in [("the transcript", TRANSCRIPT), ("the window", SESSIONS)] {
        assert!(
            !src.contains("starts_with(\"https://\")"),
            "{name} re-implements the travel rule instead of asking for it"
        );
    }
}
