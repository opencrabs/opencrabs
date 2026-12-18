//! The composer's busy/queued hint line (#3334).

use crate::composer_view::{
    BUSY_COMPOSER_COPY, busy_composer_copy, composer_hint_for, composer_hint_for_tick,
};

/// The queued hint names both Esc presses (#3334): one Esc sends the
/// queue, the second stops. The old string claimed "esc stops" while a
/// queue waited, teaching the operator the wrong contract.
#[test]
fn the_queued_hint_says_the_first_esc_sends_and_the_second_stops() {
    let queued = composer_hint_for(true, 2, false);
    assert!(
        queued.contains("esc sends") && queued.contains("x2 stops"),
        "a queued line names both presses: {queued}"
    );
    assert!(
        !queued.contains("esc stops"),
        "one Esc is not a stop while a queue waits, the #3334 lie: {queued}"
    );
    let busy = composer_hint_for(true, 1, false);
    assert!(
        busy.contains("esc sends") && busy.contains("x2 stops"),
        "with queued work the hint preserves the two-press contract: {busy}"
    );
}

#[test]
fn busy_copy_rotates_only_when_unqueued_work_is_running() {
    let first = busy_composer_copy(true, 0, 0).expect("busy copy");
    let second = busy_composer_copy(true, 0, 80).expect("rotated copy");
    assert_eq!(busy_composer_copy(true, 0, 79), Some(first));
    assert_ne!(first, second);
    assert_eq!(
        busy_composer_copy(true, 0, 239),
        Some(BUSY_COMPOSER_COPY[2])
    );
    assert_eq!(busy_composer_copy(true, 0, 240), Some(first));
    assert_eq!(first, BUSY_COMPOSER_COPY[0]);
    assert_eq!(busy_composer_copy(false, 0, 80), None);
    assert_eq!(busy_composer_copy(true, 1, 80), None);
    assert_eq!(
        composer_hint_for_tick(false, 0, false, 80),
        composer_hint_for_tick(false, 0, false, 0),
        "idle task-driven hints never rotate"
    );
}

#[test]
fn required_busy_copy_is_exact() {
    assert_eq!(
        BUSY_COMPOSER_COPY[0],
        "OpenCrabs is on it, hold tight. Send any follow up if need or press esc to stop."
    );
}
