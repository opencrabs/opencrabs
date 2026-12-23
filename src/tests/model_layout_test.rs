use crate::ui_core::model_layout::{FooterLayout, ModelRowLayout, model_layout};

const BASE_REM: f32 = 14.0;
const MIN_CONTENT_REM: f32 = 20.0;
const PANE_PADDING_REM: f32 = 3.0;

#[test]
fn model_layout_keeps_rail_and_content_separate_at_normal_size() {
    let layout = model_layout(708.0, BASE_REM, BASE_REM, true);
    assert_eq!(layout.onboarding_rail_width, 189.0);
    assert_eq!(layout.footer, FooterLayout::Row);
    assert_eq!(layout.model_row, ModelRowLayout::Stacked);
    assert_eq!(layout.provider_label_width, 0.0);
    let remaining = layout.pane_width - PANE_PADDING_REM * BASE_REM - layout.onboarding_rail_width;
    assert!(remaining >= MIN_CONTENT_REM * BASE_REM);
}

#[test]
fn model_layout_drops_rail_before_content_can_overlap_at_zoom() {
    let normal = model_layout(708.0, BASE_REM, BASE_REM, true);
    let zoomed = model_layout(572.0, BASE_REM * 1.5, BASE_REM, true);
    assert!(normal.onboarding_rail_width > 0.0);
    assert_eq!(zoomed.onboarding_rail_width, 0.0);
    assert_eq!(zoomed.footer, FooterLayout::Column);
    assert_eq!(zoomed.model_row, ModelRowLayout::Stacked);
    assert_eq!(zoomed.provider_label_width, 0.0);
}

#[test]
fn model_layout_stacks_footer_before_hints_can_collide() {
    assert_eq!(
        model_layout(700.0, BASE_REM, BASE_REM, false).footer,
        FooterLayout::Row
    );
    assert_eq!(
        model_layout(520.0, BASE_REM, BASE_REM, false).footer,
        FooterLayout::Column
    );
}

#[test]
fn model_layout_standalone_never_reserves_onboarding_rail() {
    let layout = model_layout(1_400.0, BASE_REM, BASE_REM, false);
    assert_eq!(layout.onboarding_rail_width, 0.0);
    assert_eq!(layout.model_row, ModelRowLayout::Columns);
    assert!(layout.provider_label_width > 0.0);
    assert!(layout.provider_label_width <= 12.0 * BASE_REM);
}

#[test]
fn model_layout_handles_narrow_and_invalid_geometry_without_negative_space() {
    for width in [0.0, 100.0, f32::NAN] {
        let layout = model_layout(width, BASE_REM, BASE_REM, true);
        assert!(layout.pane_width >= 0.0);
        assert_eq!(layout.onboarding_rail_width, 0.0);
        assert_eq!(layout.footer, FooterLayout::Column);
    }
}

/// The wizard's body keeps a readable measure on a wide window and never
/// outruns the room it has on a narrow one (#3262). Painted at the pane's
/// full width, every step put its labels against the left edge with an
/// empty half window beside them.
///
/// The cap is 64rem, 896px at the stock 14px rem: the wizard is the whole
/// screen, so on a full-screen desktop it is at least as wide as the `/models`
/// card (880px) rather than a narrow column in the middle of a large pane.
#[test]
fn model_layout_gives_the_wizard_body_a_readable_measure() {
    let wide = model_layout(1_400.0, BASE_REM, BASE_REM, false);
    assert_eq!(
        wide.onboarding_body_width,
        64.0 * BASE_REM,
        "a wide window caps the body instead of stretching the step across it"
    );
    assert!(
        wide.onboarding_body_width < wide.pane_width,
        "the measure is the point: the pane has room to spare"
    );

    for width in [0.0, 300.0, 604.0, 708.0, f32::NAN] {
        let layout = model_layout(width, BASE_REM, BASE_REM, true);
        assert!(
            layout.onboarding_body_width >= 0.0,
            "a body never claims negative width: {width}"
        );
        assert!(
            layout.onboarding_body_width <= layout.pane_width,
            "the body never outruns the pane it is drawn in: {width}"
        );
    }
}

/// A narrow window stacks a step's nav column above its rows, and a wide one
/// keeps them side by side (#3262).
#[test]
fn model_layout_stacks_the_step_columns_only_when_they_no_longer_fit() {
    let wide = model_layout(1_400.0, BASE_REM, BASE_REM, false);
    assert!(
        !wide.onboarding_columns_stacked,
        "a desktop window has room for the nav beside the rows"
    );
    // The measure is capped at 64rem and the threshold is 34rem, so the
    // stacking decision has to be driven by the pane, not by the cap.
    for width in [0.0, 200.0, 400.0, 500.0] {
        let layout = model_layout(width, BASE_REM, BASE_REM, true);
        assert!(
            layout.onboarding_columns_stacked,
            "{width}px leaves no room for a nav column beside the rows"
        );
    }
    // Zooming in grows every rem-based measure, so a window that was wide
    // enough has to stack once the rows need the room back.
    let zoomed = model_layout(900.0, BASE_REM * 2.0, BASE_REM, false);
    assert!(
        zoomed.onboarding_columns_stacked,
        "at 200% zoom a 900px pane leaves 816px of body, about 29rem, below the 34rem threshold"
    );
}

/// The voice step's section rail carries text, so it grows with the same zoom
/// as the labels inside it (#3546). The card around the step grows too, which
/// is what pays for the wider rail instead of squeezing the option rows.
#[test]
fn model_layout_scales_the_voice_section_rail_with_zoom() {
    let normal = model_layout(1_400.0, BASE_REM, BASE_REM, false);
    let zoomed = model_layout(1_400.0, BASE_REM * 2.0, BASE_REM, false);
    assert_eq!(
        normal.onboarding_section_rail_width,
        12.0 * BASE_REM,
        "the rail is a rem measure, not a fixed pixel width"
    );
    assert_eq!(
        zoomed.onboarding_section_rail_width,
        normal.onboarding_section_rail_width * 2.0,
        "the rail holds text, so it doubles when the text doubles"
    );
    assert!(
        zoomed.onboarding_body_width > normal.onboarding_body_width,
        "the card grows with zoom, so the wider rail has somewhere to live"
    );
    assert!(
        normal.onboarding_section_rail_width * 2.0 < normal.onboarding_body_width,
        "the option rows keep the larger share of the step"
    );
    assert!(
        !zoomed.onboarding_columns_stacked,
        "a wide pane keeps the rail beside the rows even at 200% zoom"
    );
}

/// A rem that is not a usable size collapses the rail instead of handing the
/// renderer a NaN width.
#[test]
fn model_layout_never_plans_a_nan_section_rail() {
    for rem in [f32::NAN, 0.0, -1.0, f32::INFINITY] {
        let layout = model_layout(1_400.0, rem, BASE_REM, false);
        assert_eq!(
            layout.onboarding_section_rail_width, 0.0,
            "rem {rem} must not become a width"
        );
    }
}
