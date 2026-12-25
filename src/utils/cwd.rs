//! Launch working-directory sanitization.
//!
//! A process started by a Windows service, scheduled task, registry Run
//! key, or a shortcut with no explicit "Start in" directory begins in a
//! SYSTEM directory — typically `C:\Windows\System32`. A process started
//! by a desktop bundle (macOS LaunchServices opening a `.app`, a Linux
//! `.desktop` entry) or a service manager without a `WorkingDirectory=`
//! (systemd) begins at the filesystem root `/`. Same accident class:
//! that is almost never where an agent should root its work. Every
//! relative tool path then resolves inside the system tree or the disk
//! root, `write_file` refuses home-directory targets as "outside the
//! working directory", shell commands litter artifacts there, and the
//! Runtime Info tells the model its project is `/` or `System32`.
//!
//! [`launch_cwd`] is the single decision point: use the process working
//! directory unless it is a launch accident (root, empty, nonexistent,
//! or a Windows system directory), in which case fall back to the
//! user's OpenCrabs home (`~/.opencrabs`), which is deterministic on
//! every machine. Every startup site that seeds a working directory
//! from `std::env::current_dir()` should call this instead. Explicit
//! user choices (launching from a real project directory, `/cd`) are
//! never touched — only the launch accident is corrected.
//!
//! The root check is generic (a parentless path), not gated on the
//! target OS, so a macOS bundle launch and a Linux `.desktop` or
//! systemd launch heal identically.

use std::path::{Path, PathBuf};

/// The directory the process should treat as its working directory at
/// startup: the process cwd, unless that is a launch accident (root,
/// empty, nonexistent, Windows system directory), in which case the
/// user's OpenCrabs home.
pub fn launch_cwd() -> PathBuf {
    sanitize_launch_cwd(std::env::current_dir().unwrap_or_default())
}

/// Pure form of [`launch_cwd`]: map `raw` to the directory to use, so the
/// decision is testable without touching the process environment.
pub fn sanitize_launch_cwd(raw: PathBuf) -> PathBuf {
    if is_launch_accident(&raw) {
        return crate::config::opencrabs_home();
    }
    raw
}

/// Is `dir` a directory no launch should be seeded with: a filesystem
/// root (`/`, `C:\`), an empty or relative path from a failed
/// `current_dir()` read, a path that does not exist on disk, or a
/// Windows system directory? A real project directory is never an
/// accident, so deliberate user choices pass through untouched.
pub fn is_launch_accident(dir: &Path) -> bool {
    dir.parent().is_none()            // filesystem root: `/`, `C:\`
        || !dir.is_absolute()         // empty or relative junk
        || !dir.is_dir()              // deleted or never existed
        || is_windows_system_dir(dir) // service / scheduled-task launch
}

/// Did THIS process start in a launch accident? Bundle and service
/// launches root at `/` on both macOS and Linux. Callers use it to
/// decide whether a heavier recovery (querying stored session
/// directories for a better seed) is worth the read.
pub fn cwd_is_launch_accident() -> bool {
    is_launch_accident(&std::env::current_dir().unwrap_or_default())
}

/// Canonicalize `dir` into a form Windows tools accept.
///
/// `std::fs::canonicalize` on Windows returns a verbatim path (`\\?\D:\proj`
/// or `\\?\UNC\server\share\proj`). cmd.exe refuses a verbatim path as its
/// current directory ("UNC paths are not supported. Defaulting to Windows
/// directory."), so a session rooted there ran every shell tool call in
/// `C:\Windows` while the footer showed the project. Stripping the prefix
/// keeps the canonical spelling without handing the shell a device path it
/// will not take. A path that does not canonicalize is returned as given.
pub fn canonical_dir(dir: &Path) -> PathBuf {
    strip_verbatim(dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()))
}

/// Drop the Windows verbatim prefix from a path, if present.
///
/// `\\?\UNC\server\share` becomes `\\server\share`; `\\?\C:\dir` becomes
/// `C:\dir`. Identity off Windows and for paths without the prefix.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest.to_string());
        }
    }
    p
}

/// Is `p` one of the Windows system directories a service/task launch
/// lands in (`%SystemRoot%`, `System32`, `SysWOW64`, `Sysnative`)?
/// Case- and separator-insensitive; always false off Windows.
#[cfg(windows)]
fn is_windows_system_dir(p: &Path) -> bool {
    fn norm(p: &Path) -> String {
        p.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
    }
    let raw = norm(p);
    let raw = raw.trim_end_matches('\\');

    let root = std::env::var("SYSTEMROOT")
        .map(|v| v.replace('/', "\\").to_ascii_lowercase())
        .unwrap_or_else(|_| "c:\\windows".to_string());
    let root = root.trim_end_matches('\\').to_string();

    [
        root.clone(),
        format!("{root}\\system32"),
        format!("{root}\\syswow64"),
        format!("{root}\\sysnative"),
    ]
    .iter()
    .any(|c| raw == c.trim_end_matches('\\'))
}

#[cfg(not(windows))]
fn is_windows_system_dir(_p: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_root_is_an_accident() {
        assert!(is_launch_accident(Path::new("/")));
    }

    #[test]
    fn empty_and_relative_paths_are_accidents() {
        assert!(is_launch_accident(Path::new("")));
        assert!(is_launch_accident(Path::new("relative/dir")));
    }

    #[test]
    fn nonexistent_paths_are_accidents() {
        let ghost = std::env::temp_dir().join("opencrabs-cwd-test-missing-3304");
        assert!(is_launch_accident(&ghost));
    }

    #[test]
    fn real_project_dir_is_kept() {
        let tmp = tempfile::tempdir().expect("tempdir");
        assert!(!is_launch_accident(tmp.path()));
        assert_eq!(sanitize_launch_cwd(tmp.path().to_path_buf()), tmp.path());
    }

    #[test]
    fn root_heals_to_opencrabs_home_under_override() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let healed = crate::config::profile::with_home_override(tmp.path().to_path_buf(), || {
            sanitize_launch_cwd(PathBuf::from("/"))
        });
        assert_eq!(healed, tmp.path());
    }

    #[test]
    fn dead_launch_dir_heals_under_override() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ghost = tmp.path().join("deleted-launch-dir");
        let healed = crate::config::profile::with_home_override(tmp.path().to_path_buf(), || {
            sanitize_launch_cwd(ghost)
        });
        assert_eq!(healed, tmp.path());
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_prefix_is_stripped_before_it_reaches_the_shell() {
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\D:\proj")),
            PathBuf::from(r"D:\proj")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"\\?\UNC\srv\share\proj")),
            PathBuf::from(r"\\srv\share\proj")
        );
        assert_eq!(
            strip_verbatim(PathBuf::from(r"D:\proj")),
            PathBuf::from(r"D:\proj")
        );
    }

    #[test]
    fn canonical_dir_accepts_a_real_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let canon = canonical_dir(tmp.path());
        assert!(canon.is_dir(), "canonical_dir must keep a usable directory");
        assert_eq!(
            canon,
            strip_verbatim(canon.clone()),
            "the result must not carry a prefix its own strip would remove"
        );
    }
}
