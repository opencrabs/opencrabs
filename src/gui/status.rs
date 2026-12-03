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
/// The row is live state, and two of its fields have a screen behind them:
/// the provider/model pair is `/models`, the directory is `/cd`. The
/// terminal's footer answers a click on those same two fields, so the
/// window's does too (#3276).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FooterPartKind {
    /// Live state with no screen behind it: the conversation's name, the
    /// branch.
    Plain,
    /// Opens what bare `/models` opens.
    Models,
    /// Opens what bare `/cd` opens.
    Directory,
}

/// One run of the footer identity row.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct FooterPart {
    pub(crate) text: String,
    pub(crate) kind: FooterPartKind,
}

/// The footer identity row, split into the runs it is painted from.
///
/// Session, provider/model, directory and branch, in that order: the fields
/// the terminal's footer carries. Every field is read live; a field with no
/// value prints a dash instead of a guess.
///
/// The provider/model pair travels as ONE run, so a click cannot land between
/// the two halves of a single choice, and the directory is its own run, so
/// `/cd` has a target. Session and branch stay plain: nothing behind them is
/// a screen.
///
/// No streaming rate here (#3143). A number that moves several times a second
/// while an answer is written is a per-turn measurement, not an identity: it
/// says nothing about who is answering or from where.
pub(crate) fn footer_parts(
    session: &str,
    provider: &str,
    model: &str,
    cwd: &str,
    branch: &str,
) -> Vec<FooterPart> {
    let run = |text: String, kind| FooterPart { text, kind };
    vec![
        run(session.to_string(), FooterPartKind::Plain),
        run(format!("{provider} · {model}"), FooterPartKind::Models),
        run(cwd.to_string(), FooterPartKind::Directory),
        run(branch.to_string(), FooterPartKind::Plain),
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
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() { None } else { Some(name) }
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
