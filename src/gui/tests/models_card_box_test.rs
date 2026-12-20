//! The models card box: the body row must fit the cap minus the chrome at
//! every zoom and window size, or the shell's shrink-and-clip wrapper hides
//! the bottom of the provider scroll box again, + custom row included.

use crate::dashboard_source::production_half;
use crate::models_modal::{ModelsCardBox, models_card_box};

/// The window's zoom range is 0.7 to 2.0 on the 16px base rem, so these are
/// the rems a live window can actually carry.
const ZOOM_REMS: [f32; 6] = [11.2, 16.0, 17.6, 20.0, 24.0, 32.0];
const WINDOWS: [(f32, f32); 4] = [
    (1920.0, 1080.0),
    (1280.0, 800.0),
    (900.0, 620.0),
    (700.0, 400.0),
];

#[test]
fn models_card_fits_the_window_and_the_chrome_at_every_zoom() {
    for rem in ZOOM_REMS {
        for (width, height) in WINDOWS {
            let card: ModelsCardBox = models_card_box(rem, width, height);
            assert!(
                card.width + 3.0 * rem <= width + 0.01,
                "card and scrim exceed a {width}px window at rem {rem}"
            );
            assert!(
                card.max_height + 3.0 * rem <= height + 0.01,
                "card and scrim exceed a {height}px window at rem {rem}"
            );
            assert!(
                card.body_height + 15.0 * rem <= card.max_height + 0.01,
                "the body row leaves the chrome no room at rem {rem}, \
                 so the shell wrapper clips the provider scroll bottom"
            );
            assert!(
                card.body_height <= 27.5 * rem + 0.01,
                "the body row outgrows its cap at rem {rem}"
            );
            assert!(card.body_height >= 0.0);
        }
    }
}

#[test]
fn models_card_keeps_the_desktop_width_and_cap_at_zoom_one() {
    let card = models_card_box(16.0, 1920.0, 1080.0);
    assert_eq!(card.width, 880.0);
    assert_eq!(card.max_height, 620.0);
    // The cap minus the worst-case chrome, not the old fixed row: the row
    // that matched the cap exactly was the one the wrapper clipped.
    assert_eq!(card.body_height, 620.0 - 15.0 * 16.0);
}

#[test]
fn models_card_body_collapses_to_zero_on_a_tiny_window() {
    let card = models_card_box(16.0, 400.0, 200.0);
    assert_eq!(card.body_height, 0.0);
    assert!(card.max_height >= 0.0);
    assert!(card.width >= 0.0);
}

#[test]
fn models_modal_reads_the_card_box_and_drops_the_fixed_row() {
    let src = include_str!("../models_modal.rs");
    let (_, modal) = src
        .split_once("pub(crate) fn models_modal(")
        .expect("the models modal exists");
    for needle in [
        "window.viewport_size()",
        "models_card_box(",
        ".h(px(card.body_height))",
        "width: card.width,",
        "max_height: card.max_height,",
    ] {
        assert!(modal.contains(needle), "models modal is missing {needle}");
    }
    assert!(
        !src.contains(".h(px(440.0))"),
        "the fixed body row is back, and the wrapper clips it again"
    );
    assert!(
        !src.contains("width: 880.0"),
        "the card width is fixed again instead of measured"
    );
    assert!(
        production_half().contains("self.models_modal(window, cx)"),
        "the render must hand the modal the window it measures"
    );
}
