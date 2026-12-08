//! The footer's identity row parts and the key reference's rows.
//!
//! Both are plain data: the runs a row is painted from, built from state the
//! window already holds, and the list of chords the window actually answers.
//! Neither needs a window, which is why a test can read them without one.
//!
//! Moved out of the crate root (#2817 follow-up) as pure code motion: the
//! functions and their comments are unchanged, only the module boundary is
//! new.

/// What one run of the footer identity row does when clicked.
///
/// The row is live state, and three of its fields have a screen behind them:
/// the session is the rail where switching happens, the model is `/models`,
/// the place is `/cd`. The terminal's footer answers a click on the same
/// fields, so the window's does too (#3276), and every door carries the same
/// dropdown arrow so the row says what opens before it is pressed (#3290).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FooterPartKind {
    /// Opens the sessions rail, where switching happens (#3290).
    Sessions,
    /// Opens what bare `/models` opens.
    Models,
    /// Opens what bare `/cd` opens.
    Directory,
}

/// The arrow a clickable chip carries, so the affordance is visible before a
/// first click has to teach it (#3290). The same glyph the rail's own rows
/// use, so the row borrows a shape the window already speaks.
pub(crate) const DOWN_ARROW: &str = "▾";

/// The place chip: the project's own name and the branch it is on, in the
/// shape the row was asked to carry (#3290): `📁 opencrabs (main)`. The bar
/// names the project, not the address; the full path stays where `/cd`
/// shows it. No repo, no parens: `📁 ~`.
pub(crate) fn place_chip(cwd: &str, branch: &str) -> String {
    let dir = std::path::Path::new(cwd)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| cwd.to_string());
    match branch {
        "" | "-" => format!("📁 {dir}"),
        branch => format!("📁 {dir} ({branch})"),
    }
}

/// One run of the footer identity row.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct FooterPart {
    pub(crate) text: String,
    pub(crate) kind: FooterPartKind,
}

/// The footer identity row, split into the runs it is painted from.
///
/// Session, model and place, in that order: the fields the terminal's footer
/// carries, folded to what a chip can name (#3290). Every field is read
/// live; a field with no value prints a dash instead of a guess.
///
/// Each of the three is ONE run with a door and an arrow: the session opens
/// the rail, the model opens `/models`, and the place chip opens `/cd`. A
/// click cannot land between the halves of a single choice.
///
/// No streaming rate here (#3143). A number that moves several times a second
/// while an answer is written is a per-turn measurement, not an identity: it
/// says nothing about who is answering or from where.
pub(crate) fn footer_parts(session: &str, model: &str, cwd: &str, branch: &str) -> Vec<FooterPart> {
    let run = |text: String, kind| FooterPart { text, kind };
    // The provider keeps its paint in /models where the full pair lives; the
    // chip names the model, because the model is the thing a click changes
    // (#3290).
    let model_only = model.rsplit('/').next().unwrap_or(model);
    vec![
        run(format!("{session} {DOWN_ARROW}"), FooterPartKind::Sessions),
        run(format!("{model_only} {DOWN_ARROW}"), FooterPartKind::Models),
        run(
            format!("{} {DOWN_ARROW}", place_chip(cwd, branch)),
            FooterPartKind::Directory,
        ),
    ]
}

/// A path with the home directory collapsed to `~`, the way a shell prompt
/// prints it. The home prefix is compared as a whole component, so
/// `/Users/al` never matches `/Users/adolfousierstudio`.
pub(crate) fn tilde_path(p: &std::path::Path) -> String {
    let Some(home) = dirs::home_dir() else {
        return p.display().to_string();
    };
    match p.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// The checkout's branch name, or `None` when the directory is not a repo.
/// This runs a subprocess, so callers keep the answer beside the directory it
/// was read from and ask again only when that directory changes: it is a
/// footer label, never a per-frame read.
pub(crate) fn git_branch(dir: &std::path::Path) -> Option<String> {
    // #3313: this runs inside the frame, so it must not spawn anything. The
    // TUI has always resolved the branch by walking to `.git/HEAD` and reading
    // it, which is a ~30-byte page-cached read; a `git` subprocess per new
    // directory stalled the frame on a cold page cache and put a process on the
    // critical path of a paint. Same function the terminal uses, one answer for
    // both surfaces.
    opencrabs::utils::git_branch::current_branch(dir)
}

/// The key reference, painted over everything else (#2320).
///
/// Rows come from `ui_core::help_keys`, the table the terminal's `/help`
/// prints, and only the rows this window actually answers are listed: `gui`
/// is `None` for a chord whose port has not landed yet, and a help screen
/// that advertises a dead chord is worse than one that stays quiet.
/// The rows the overlay paints, in display order: every row whose `gui`
/// spelling exists, section by section (#2320).
///
/// A function rather than a loop inside the renderer, so a test can compare
/// the painted list with the shared table without building a window. The
/// window answers a chord or it does not, and a row the window ignores is a
/// row it must not advertise.
pub(crate) fn help_rows() -> Vec<(
    opencrabs::ui_core::help_keys::HelpSection,
    &'static opencrabs::ui_core::help_keys::HelpRow,
)> {
    use opencrabs::ui_core::help_keys::{self, HelpSection};

    let mut out = Vec::new();
    for section in HelpSection::ALL {
        out.extend(
            help_keys::section_rows(section)
                .filter(|row| row.gui.is_some())
                .map(|row| (section, row)),
        );
    }
    out
}
