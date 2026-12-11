//! Reading the usage ledger off the main thread.
//!
//! Moved out of the crate root as pure code motion: the functions, their
//! comments and their tests are unchanged, only the module boundary is new.

use super::*;

/// The period's display word for the usage chrome line: the owner asked for
/// one line reading `OpenCrabs Usage · All Time · v0.5.15`, the middle word
/// tracking the period switch (t/w/m/a).
pub(crate) fn period_word(p: Period) -> &'static str {
    match p {
        Period::Today => "Today",
        Period::Week => "Weekly",
        Period::Month => "Monthly",
        Period::AllTime => "All Time",
    }
}

/// Fetch the usage view from the crab on screen (#3394).
///
/// `CrabSource::run` gives the read a 4 MB thread with its own runtime, the
/// rule every ledger read in the window follows: gpui's background executor
/// polls on dispatch-queue threads whose stacks are tiny, and `Config::load`'s
/// frame chain blows them with a silent SIGILL (crash receipt 2026-10-30
/// 08:33:39, "Thread stack size exceeded", `ledger_path -> Config::load ->
/// resolve_profile_home -> _tlv_get_addr`). The local arm opens this
/// machine's ledger read-only by path, with no migrations, so the daemon and
/// the TUI stay the owners of the schema; the remote arm asks the host, which
/// builds the same view with the same loader. A host's refusal comes back as
/// the sentence the screen prints.
pub(crate) async fn load_view(
    crab: opencrabs::ui_core::crab_source::CrabSource,
    period: Period,
) -> LoadState {
    match crab
        .run("usage-fetch", move |crab| async move {
            crab.usage(period).await
        })
        .await
    {
        Ok(vm) => LoadState::Loaded(Box::new(vm)),
        Err(e) => {
            LoadState::Failed(opencrabs::ui_core::crab_source::refusal_line("usage", &e).into())
        }
    }
}
