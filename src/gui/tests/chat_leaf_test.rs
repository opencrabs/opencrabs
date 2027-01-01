//! The turn settle handshake, as a pure decision (#3579). The rows that a
//! finished turn writes land late, and the wait for them is paced by a tick
//! and bounded by a budget. These pin the decision table the reload reads:
//! what a short row means, what the count survives, and where the wait stops.

use crate::chat_leaf::{Settle, Short};
use crate::turn_swap::{SETTLE_BUDGET, SETTLE_RECHECKS, SETTLE_TICK};
use std::time::Instant;

/// A handshake armed for a send, with its budget already running from
/// `now`, which is where the first short read leaves it.
fn armed_at(now: Instant) -> Settle {
    let mut settle = Settle::default();
    settle.begin(7);
    settle.deadline = Some(now + SETTLE_BUDGET);
    settle
}

/// The 2026-12-31 crash (#3579): the count was a `u8` and the 256th
/// short read stored `attempt + 1` into it. Every read past 255 is a
/// retry like any other now, and the count is still the truth afterwards.
#[test]
fn the_count_survives_the_256th_short_read() {
    let now = Instant::now();
    let mut settle = armed_at(now);
    settle.retries = 255;
    assert_eq!(settle.short(now, false), Short::Retry);
    assert_eq!(settle.retries, 256);

    settle.retries = u32::MAX - 1;
    assert_eq!(settle.short(now, false), Short::Retry);
    assert_eq!(settle.retries, u32::MAX);

    // Saturated, not wrapped: a count that fell back to zero would read
    // as the turn's first retry in the log.
    assert_eq!(settle.short(now, false), Short::Retry);
    assert_eq!(settle.retries, u32::MAX);
}

/// Short rows under a running turn are a turn still writing, not a
/// missed write: the wait is dropped and nothing is counted.
#[test]
fn a_running_turn_drops_the_wait_without_counting() {
    let now = Instant::now();
    let mut settle = armed_at(now);
    assert_eq!(settle.short(now, true), Short::Dropped);
    assert_eq!(settle.retries, 0);
    assert_eq!(settle.expect, None);
    assert_eq!(settle.deadline, None);
}

/// The whole ladder for a turn whose rows never land: retries while the
/// budget runs, then one recheck per allowance, each with the budget
/// re-armed for its own read, then the live turn is kept and the wait is
/// over.
#[test]
fn a_turn_that_never_lands_climbs_the_whole_ladder_and_stops() {
    let start = Instant::now();
    let mut settle = armed_at(start);

    // In budget: every short read is a retry and the expectation stays.
    for _ in 0..3 {
        assert_eq!(settle.short(start, false), Short::Retry);
    }
    assert_eq!(settle.retries, 3);
    assert_eq!(settle.expect, Some(8));

    // Out of budget: the rechecks, with the expectation kept so the late
    // read still knows what it is looking for.
    let late = start + SETTLE_BUDGET + SETTLE_TICK;
    for spent in 1..=u32::from(SETTLE_RECHECKS) {
        assert_eq!(settle.short(late, false), Short::Recheck);
        assert_eq!(u32::from(settle.rechecks), spent);
        assert_eq!(settle.expect, Some(8));
        assert_eq!(settle.deadline, None);
    }

    // The allowance is spent: the live turn is kept and the wait ends.
    assert_eq!(settle.short(late, false), Short::Keep);
    assert_eq!(settle.expect, None);
    assert_eq!(settle.retries, 0);
    assert_eq!(settle.deadline, None);
}

/// A recheck's read arms a fresh budget, so a write that lands during it
/// has the whole budget to show up, exactly as before the counter moved.
#[test]
fn a_recheck_read_runs_under_a_fresh_budget() {
    let start = Instant::now();
    let mut settle = armed_at(start);
    let late = start + SETTLE_BUDGET + SETTLE_TICK;
    assert_eq!(settle.short(late, false), Short::Recheck);
    assert_eq!(settle.deadline, None);
    settle.deadline = Some(late + SETTLE_BUDGET);
    assert_eq!(settle.short(late, false), Short::Retry);
    assert_eq!(settle.retries, 1);
}

/// The tick is what makes the budget the real bound (#3579). Before it,
/// a read cost about six milliseconds and five seconds were close to nine
/// hundred SQLite reads for one stuck turn. The budget must span a
/// bounded, modest number of ticks, and a tick must be long enough that
/// the arithmetic above stays true on a slow machine.
#[test]
fn the_budget_buys_a_bounded_number_of_reads() {
    let reads = SETTLE_BUDGET.as_millis() / SETTLE_TICK.as_millis();
    assert!(
        reads >= 10,
        "a tick this long starves a late write: {reads} reads"
    );
    assert!(
        reads <= 200,
        "a tick this short is the unpaced loop again: {reads} reads"
    );
    // A stopped pane already polls its marker at this cadence (#3444):
    // the same ledger, the same row, the same pace.
    assert_eq!(SETTLE_TICK, crate::turn_swap::STOP_SETTLE_TICK);
}
