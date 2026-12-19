//! Process-identity helpers shared by every surface that asks them.

/// True when the current process runs as root (euid 0). Unix only; false
/// elsewhere, where the root-swap and sudo concerns do not arise.
///
/// One copy for the whole tree (#3420): the bash tool's sudo decision, the
/// evolve root-swap opt-out, and the systemd scope probe all ask the same
/// question, and duplicating the `unsafe` libc call is how they drift.
pub fn running_as_root() -> bool {
    #[cfg(unix)]
    {
        // SAFETY: geteuid() always succeeds and has no preconditions.
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}