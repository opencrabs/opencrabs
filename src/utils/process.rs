//! Process-identity helpers shared by every surface that asks them.

/// True when the current process runs as root (euid 0). Unix only; false
/// elsewhere, where the root-swap and sudo concerns do not arise.
///
/// One copy for the whole tree (#3420): the bash tool's sudo decision, the
/// evolve root-swap opt-out, and the systemd scope probe all ask the same
/// question, and duplicating the `unsafe` libc call is how they drift.
pub fn running_as_root() -> bool {
    effective_uid() == Some(0)
}

/// The effective uid of this process, when the platform has one (#3418).
/// The sudo notice on dialog-less surfaces names it, so the operator can
/// see which account is actually asking instead of guessing.
pub fn effective_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        // SAFETY: geteuid() always succeeds and has no preconditions.
        Some(unsafe { libc::geteuid() })
    }
    #[cfg(not(unix))]
    {
        None
    }
}
