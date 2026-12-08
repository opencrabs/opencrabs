//! The composer's busy/queued hint line (#3334).

use crate::composer_view::composer_hint_for;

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
    let busy = composer_hint_for(true, 0, false);
    assert!(
        busy.contains("esc stops"),
        "with nothing queued one Esc IS the stop: {busy}"
    );
}
