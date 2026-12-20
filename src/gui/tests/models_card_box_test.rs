//! The models card: a definite height, so the shell wrapper resolves to the
//! exact leftover after the real header and footer and a body that fills it
//! ends where the visible card ends. An estimated chrome budget left the
//! provider card's bottom border in a clipped band at high zoom.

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
fn models_card_fits_the_window_at_every_zoom() {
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
            assert!(card.max_height >= 0.0);
            assert!(card.width >= 0.0);
        }
    }
}

#[test]
fn models_card_keeps_the_desktop_width_and_height_at_zoom_one() {
    let card = models_card_box(16.0, 1920.0, 1080.0);
    assert_eq!(card.width, 880.0);
    assert_eq!(card.max_height, 620.0);
}

#[test]
fn models_card_shrinks_with_a_tiny_window() {
    let card = models_card_box(16.0, 400.0, 200.0);
    assert_eq!(card.width, 352.0);
    assert_eq!(card.max_height, 152.0);
}

#[test]
fn models_modal_fills_the_wrapper_and_hands_the_shell_a_definite_height() {
    let src = include_str!("../models_modal.rs");
    let (_, modal) = src
        .split_once("pub(crate) fn models_modal(")
        .expect("the models modal exists");
    for needle in [
        "window.viewport_size()",
        "models_card_box(",
        ".h_full()",
        "width: card.width,",
        "max_height: card.max_height,",
        "fixed_height: Some(card.max_height),",
    ] {
        assert!(modal.contains(needle), "models modal is missing {needle}");
    }
    for gone in [
        ".h(px(440.0))",
        ".h(px(card.body_height))",
        "width: 880.0",
        "CHROME_REM",
    ] {
        assert!(
            !src.contains(gone),
            "the estimated body row is back: {gone}"
        );
    }
    assert!(
        production_half().contains("self.models_modal(window, cx)"),
        "the render must hand the modal the window it measures"
    );
}

#[test]
fn the_shell_branches_on_the_definite_height_and_keeps_the_cap_otherwise() {
    let shell = include_str!("../modal_shell.rs");
    for needle in [
        "pub fixed_height: Option<f32>,",
        "Some(height) => card.h(px(height)),",
        "None => card.max_h(px(view.max_height)),",
    ] {
        assert!(shell.contains(needle), "modal shell is missing {needle}");
    }
}

#[test]
fn every_other_modal_literal_keeps_the_content_sized_card() {
    for (src, want) in [
        (include_str!("../dashboard_instances.rs"), 5),
        (include_str!("../directory_modal.rs"), 1),
        (include_str!("../editor_dialog.rs"), 1),
        (include_str!("../onboard_modal.rs"), 1),
        (include_str!("../overlays.rs"), 2),
        (include_str!("../preview.rs"), 1),
        (include_str!("../projects_screen.rs"), 1),
        (include_str!("../task_detail.rs"), 1),
        (include_str!("../themes_view.rs"), 1),
    ] {
        assert_eq!(
            src.matches("fixed_height: None,").count(),
            want,
            "a modal literal lost or gained the content-sized card field"
        );
    }
}
