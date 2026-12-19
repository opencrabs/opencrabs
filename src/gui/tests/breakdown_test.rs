//! The cache price breakdown follows the live theme, and Esc inside it returns
//! to the Usage dashboard rather than Chat (#3499). Source pins in the
//! dashboard's existing style: the panel is themed and rem-based with its data
//! strings intact, and the detail-Esc guard sits ahead of the screen chord.

const BREAKDOWN: &str = include_str!("../breakdown.rs");
const KEYS: &str = include_str!("../dashboard_keys.rs");

#[test]
fn breakdown_panel_is_themed_and_rem_based() {
    assert!(
        BREAKDOWN.contains("palette::current()"),
        "colours come from the live palette, not fixed hex"
    );
    assert!(
        BREAKDOWN.contains("theme::text"),
        "text uses the shared rem-sized helper"
    );
    assert!(
        BREAKDOWN.contains("rems("),
        "layout is rem-based so window zoom reaches it"
    );
    for legacy in ["0x1a1a1a", "0xf0f0f0", "0x909090", "0x4f8f6f", "0x606060"] {
        assert!(
            !BREAKDOWN.contains(legacy),
            "hardcoded colour {legacy} must be gone"
        );
    }
    assert!(
        !BREAKDOWN.contains("px("),
        "no fixed pixel sizing remains in the panel"
    );
}

#[test]
fn breakdown_keeps_the_view_model_strings() {
    for field in [
        "cached_str",
        "read_str",
        "full_rate_str",
        "saved_str",
        "footnote1",
        "footnote2",
    ] {
        assert!(
            BREAKDOWN.contains(field),
            "the panel still reads the view model's {field}"
        );
    }
    assert!(
        BREAKDOWN.contains("input::advertises(dash, key)"),
        "footer hints stay gated by the shared advertises rule"
    );
}

#[test]
fn esc_in_the_cache_detail_stays_on_usage() {
    let guard = KEYS
        .find("self.dash.cache_detail_open = false;")
        .expect("the detail-Esc guard closes cache_detail_open");
    let chord = KEYS
        .find("let screen_action = screen_chord")
        .expect("the screen chord still exists");
    assert!(
        guard < chord,
        "the detail-Esc guard must answer before the screen chord leaves Usage"
    );
    // The guard is scoped to the Usage screen, the open detail, and Esc, so it
    // cannot swallow Esc on another screen or with the detail closed.
    let condition = &KEYS[KEYS.floor_char_boundary(guard.saturating_sub(200))..guard];
    assert!(condition.contains("self.screen == Screen::Usage"));
    assert!(condition.contains("self.dash.cache_detail_open"));
    assert!(condition.contains("ev.keystroke.key == \"escape\""));
}

#[test]
fn model_cards_wrap_in_a_responsive_grid() {
    let grid = BREAKDOWN
        .find("let mut grid")
        .expect("the model cards collect into a wrapping grid");
    let loop_at = BREAKDOWN
        .find("for m in &c.models")
        .expect("the per-model loop still exists");
    let attach = BREAKDOWN
        .find("body = body.child(grid);")
        .expect("the grid attaches to the panel body");
    assert!(
        grid < loop_at && loop_at < attach,
        "cards fill the grid, then the grid joins the body"
    );
    let wrapper = &BREAKDOWN[grid..loop_at];
    assert!(
        wrapper.contains("flex_row()"),
        "the grid lays cards in a row"
    );
    assert!(
        wrapper.contains("flex_wrap()"),
        "the row wraps instead of stacking"
    );
    assert!(
        BREAKDOWN.contains("flex_basis(rems(18.0))"),
        "18rem basis: two abreast narrow, three default, four wide"
    );
    assert!(
        BREAKDOWN.contains(".flex_grow()"),
        "cards share the leftover width"
    );
    assert!(
        BREAKDOWN.contains(".flex_shrink()"),
        "cards yield when the dialog narrows"
    );
    assert!(
        BREAKDOWN.contains(".min_w_0()"),
        "cards may shrink below their content"
    );
}

#[test]
fn each_model_card_paints_its_cache_hit_percentage() {
    assert!(
        BREAKDOWN.contains("format!(\"{:.0}%\", m.hit_pct)"),
        "the card header shows the model's cache hit rate"
    );
    assert!(
        BREAKDOWN.contains("band_color(m.band)"),
        "the rate wears the same semantic band colour as the cache card"
    );
    const USAGE: &str = include_str!("../usage_view.rs");
    assert!(
        USAGE.contains("pub(crate) fn band_color"),
        "band_color is shared with the breakdown panel"
    );
}
