//! Pure animation rules for the working-state composer and timer.

use crate::rail_activity::{RING_PERIOD_MS, timer_pulse_opacity};
use std::time::Duration;

#[test]
fn running_tool_timer_pulses_slowly_on_the_shared_spinner_phase() {
    let dim = timer_pulse_opacity(true, Duration::ZERO).expect("running timer pulses");
    let bright = timer_pulse_opacity(true, Duration::from_millis((RING_PERIOD_MS / 2) as u64))
        .expect("running timer pulses");

    assert!(bright > dim);
    assert_eq!(
        dim,
        timer_pulse_opacity(true, Duration::from_millis(RING_PERIOD_MS as u64))
            .expect("running timer pulses")
    );
    assert_eq!(
        bright,
        timer_pulse_opacity(true, Duration::from_millis((RING_PERIOD_MS * 3 / 2) as u64))
            .expect("running timer pulses")
    );
    assert_eq!(timer_pulse_opacity(false, Duration::ZERO), None);
    assert_eq!(RING_PERIOD_MS, 2400);
}
