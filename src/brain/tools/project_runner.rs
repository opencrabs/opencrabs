//! What "run the tests" means in this repository.
//!
//! Verification commands come from `ralph_loop.toml`, and the machine-wide
//! file that governs every project without its own names cargo. On a box that
//! also holds Zig, Flutter, Python and TypeScript work, that is wrong twice
//! over: a type with no entry verifies nothing and the task is skipped, and an
//! entry that does exist runs a toolchain the project does not have.
//!
//! This detects the project from its manifest so a task can be verified with
//! the runner it actually uses. It is a fallback only: an explicit entry in
//! `ralph_loop.toml` always wins, since a project that has stated how it wants
//! to be verified has said something no marker file can contradict.
//!
//! #3548: for Rust the fallback prefers `forge` when it is installed (PATH or
//! `$HOME/.forge/bin/forge`, the same detection as `scripts/clippy-gate.sh`)
//! and falls back to raw `cargo` only when forge is absent, so a forge-only
//! machine is never handed the tool the operator banned.

use std::path::Path;

/// A toolchain recognised by its manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectKind {
    Rust,
    Zig,
    Flutter,
    Node,
    Python,
    Go,
}

impl ProjectKind {
    /// The command that runs this project's tests.
    ///
    /// #3548: a Rust project prefers `forge` when it is installed and falls
    /// back to raw `cargo` only when forge is absent. On a box where forge has
    /// replaced cargo, the old hardcoded cargo fallback launched the exact
    /// tool the operator banned.
    pub(crate) fn test_command(self) -> String {
        match self {
            ProjectKind::Rust => rust_test_command(forge_binary().as_deref()),
            ProjectKind::Zig => "zig build test".to_string(),
            ProjectKind::Flutter => "flutter test".to_string(),
            ProjectKind::Node => "npm test".to_string(),
            ProjectKind::Python => "pytest".to_string(),
            ProjectKind::Go => "go test ./...".to_string(),
        }
    }

    /// The command that proves this project still builds cleanly.
    ///
    /// #3548: same forge preference as [`Self::test_command`].
    pub(crate) fn build_command(self) -> String {
        match self {
            ProjectKind::Rust => rust_build_command(forge_binary().as_deref()),
            ProjectKind::Zig => "zig build".to_string(),
            ProjectKind::Flutter => "flutter analyze".to_string(),
            ProjectKind::Node => "npm run build".to_string(),
            ProjectKind::Python => "python -m compileall -q .".to_string(),
            ProjectKind::Go => "go build ./...".to_string(),
        }
    }

    /// Human name for a diagnostic (#3550): a message that says "the manifest
    /// fallback covers test/build only" is useless without saying WHICH
    /// manifest was found and what it implies.
    pub(crate) fn label(self) -> &'static str {
        match self {
            ProjectKind::Rust => "Rust/Cargo",
            ProjectKind::Zig => "Zig",
            ProjectKind::Flutter => "Flutter/Dart",
            ProjectKind::Node => "Node/npm",
            ProjectKind::Python => "Python",
            ProjectKind::Go => "Go",
        }
    }
}

/// The `forge` invocation to use when it is installed: the bare name when it
/// is on PATH, else the quoted absolute installer path (`$HOME/.forge/bin/forge`).
/// `None` when forge is absent, so the caller falls back to cargo. Mirrors the
/// detection in `scripts/clippy-gate.sh`: PATH first, then the installer dir.
fn forge_binary() -> Option<String> {
    if which::which("forge").is_ok() {
        return Some("forge".to_string());
    }
    if let Some(home) = std::env::var_os("HOME") {
        let candidate = Path::new(&home).join(".forge/bin/forge");
        if candidate.is_file() {
            // Quoted: the command runs through a shell and the path may hold
            // spaces.
            return Some(format!("\"{}\"", candidate.to_string_lossy()));
        }
    }
    None
}

/// Rust test command, forge preferred (#3548). Split from detection so the
/// choice is testable without touching the real PATH or HOME.
fn rust_test_command(forge: Option<&str>) -> String {
    match forge {
        Some(forge) => format!("{forge} test --all-features"),
        None => "cargo test".to_string(),
    }
}

/// Rust build/clippy command, forge preferred (#3548).
fn rust_build_command(forge: Option<&str>) -> String {
    match forge {
        Some(forge) => format!("{forge} clippy --all-features -- -D warnings"),
        None => "cargo clippy --all-features -- -D warnings".to_string(),
    }
}

/// Identify the project the session is working in, from its manifest.
///
/// `working_dir` is the session's own working directory, the same path the
/// verification commands run in, so this asks about the folder the work is
/// actually happening in rather than guessing at a project.
///
/// Walks up to find the nearest manifest, because a session is often parked in
/// a subdirectory of the project it is working on. Without that, a session in
/// `<repo>/src` recognised nothing and the task went back to being skipped,
/// which is the behaviour this exists to remove. The NEAREST manifest wins, so
/// a package inside a monorepo is verified as itself rather than as its parent.
///
/// Bounded by [`MAX_ANCESTORS`] so an unrecognised directory cannot walk to the
/// filesystem root and adopt something unrelated on the way.
pub(crate) fn detect(working_dir: &Path) -> Option<ProjectKind> {
    working_dir
        .ancestors()
        .take(MAX_ANCESTORS)
        .find_map(detect_exactly_in)
}

/// How far up to look for a manifest. Deep enough for the nested layouts that
/// occur in practice, shallow enough that a stray directory does not inherit a
/// project it has nothing to do with.
const MAX_ANCESTORS: usize = 6;

/// The manifest in exactly this directory, checked most specific first: a
/// Flutter package carries a `package.json` too, and answering Node there
/// would run the wrong runner in the repositories that matter most.
fn detect_exactly_in(working_dir: &Path) -> Option<ProjectKind> {
    let has = |name: &str| working_dir.join(name).is_file();
    if has("pubspec.yaml") {
        return Some(ProjectKind::Flutter);
    }
    if has("Cargo.toml") {
        return Some(ProjectKind::Rust);
    }
    if has("build.zig") {
        return Some(ProjectKind::Zig);
    }
    if has("go.mod") {
        return Some(ProjectKind::Go);
    }
    if has("pyproject.toml") || has("setup.py") || has("setup.cfg") {
        return Some(ProjectKind::Python);
    }
    if has("package.json") {
        return Some(ProjectKind::Node);
    }
    None
}

/// Verification commands for `task_type` in this project, when the config
/// named none.
///
/// Only the two types with an unambiguous meaning are answered. Anything else
/// returns `None` and stays unverified rather than being handed a command that
/// does not describe it, which is the behaviour the config already documents.
pub(crate) fn fallback_commands(working_dir: &Path, task_type: &str) -> Option<Vec<String>> {
    let kind = detect(working_dir)?;
    match task_type.to_lowercase().as_str() {
        "test" => Some(vec![kind.test_command()]),
        "build" => Some(vec![kind.build_command()]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_test_prefers_forge_when_present() {
        assert_eq!(
            rust_test_command(Some("forge")),
            "forge test --all-features"
        );
    }

    #[test]
    fn rust_test_falls_back_to_cargo_without_forge() {
        assert_eq!(rust_test_command(None), "cargo test");
    }

    #[test]
    fn rust_build_prefers_forge_when_present() {
        assert_eq!(
            rust_build_command(Some("forge")),
            "forge clippy --all-features -- -D warnings"
        );
    }

    #[test]
    fn rust_build_falls_back_to_cargo_without_forge() {
        assert_eq!(
            rust_build_command(None),
            "cargo clippy --all-features -- -D warnings"
        );
    }

    #[test]
    fn an_installer_path_forge_is_quoted_for_the_shell() {
        // forge found only at $HOME/.forge/bin is invoked by absolute path,
        // quoted so a path with spaces survives the shell.
        let quoted = "\"/home/dev/.forge/bin/forge\"";
        assert_eq!(
            rust_test_command(Some(quoted)),
            "\"/home/dev/.forge/bin/forge\" test --all-features"
        );
    }

    #[test]
    fn non_rust_runners_are_unchanged_by_the_forge_preference() {
        assert_eq!(ProjectKind::Node.test_command(), "npm test");
        assert_eq!(
            ProjectKind::Python.build_command(),
            "python -m compileall -q ."
        );
        assert_eq!(ProjectKind::Go.test_command(), "go test ./...");
    }
}
