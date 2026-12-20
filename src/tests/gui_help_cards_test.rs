//! The Help Center is four section cards, not one long column (#2893).
//!
//! The window still has no headless harness, so these read the renderer's
//! source the same way the other GUI guards do. What they pin is the shape
//! that would be expensive to lose silently: one data source, one section
//! order, one close hint, and counts that come from the rows rather than from
//! a number somebody typed.

const HELP_VIEW: &str = include_str!("../gui/help_view.rs");
const OVERLAYS: &str = include_str!("../gui/overlays.rs");
const GUI_MAIN: &str = concat!(
    include_str!("../gui/main.rs"),
    include_str!("../gui/app.rs"),
    include_str!("../gui/dashboard_render.rs"),
    include_str!("../gui/dashboard_state.rs"),
);

#[test]
fn the_cards_read_the_shared_table_and_its_order() {
    // One source for the rows, one for their order. The view must not hold a
    // shortcut or a section name of its own, or the terminal and the window
    // drift apart again the way they did in #2319.
    assert!(
        HELP_VIEW.contains("help_rows()"),
        "the cards must paint the shared rows"
    );
    assert!(
        HELP_VIEW.contains("HelpSection::ALL"),
        "the cards must follow the declared section order"
    );
    for title in ["GLOBAL", "CHAT", "INPUT EDITING", "SESSIONS"] {
        assert!(
            !HELP_VIEW.contains(&format!("\"{title}\"")),
            "the card view spells {title} instead of reading it from the section"
        );
    }
}

#[test]
fn every_shared_section_reaches_the_cards_exactly_once() {
    use crate::ui_core::help_keys::{self, HelpSection};

    // The cards iterate `HelpSection::ALL`, so a section missing from ALL
    // would vanish from the window, and a section whose rows the window
    // cannot answer would paint an empty card.
    let painted: Vec<HelpSection> = help_keys::gui_rows().map(|row| row.section).collect();
    for section in HelpSection::ALL {
        assert!(
            painted.contains(&section),
            "{} has no row the window answers",
            section.title()
        );
    }
    // Grouping must neither drop nor duplicate: the flat collection the view
    // reads has to equal the sum of what each card would print.
    let per_section: usize = HelpSection::ALL
        .iter()
        .map(|section| {
            help_keys::section_rows(*section)
                .filter(|row| row.gui.is_some())
                .count()
        })
        .sum();
    assert_eq!(
        painted.len(),
        per_section,
        "a row is missing from the cards or printed twice"
    );
}

#[test]
fn the_old_single_column_list_is_gone() {
    // The old renderer printed a heading into the same scroller as the rows
    // and remembered the last heading it had seen. Both markers have to be
    // gone, together with the function that painted them.
    assert!(!HELP_VIEW.contains("printed: Option<"));
    assert!(!OVERLAYS.contains("fn help_overlay"));
    assert!(!OVERLAYS.contains("struct HelpView"));
    assert!(HELP_VIEW.contains("fn section_card"));
}

#[test]
fn the_close_hint_is_printed_once() {
    // #2888 fixed the duplicated close affordance on Projects; the Help
    // Center had the same defect, once in the header and once in the footer.
    assert_eq!(
        HELP_VIEW.matches("\"esc\"").count(),
        1,
        "esc is printed more than once"
    );
    assert!(
        !HELP_VIEW.contains("child(SharedString::from(\"esc\"))"),
        "esc is bare text again, not a keycap"
    );
}

#[test]
fn the_screen_keeps_its_layer_contract() {
    // The screen covers the window and takes the pointer, the background is
    // the palette's, and the arrows still drive the page scroll.
    for needle in [
        ".id(\"help-screen\")",
        ".occlude()",
        ".size_full()",
        ".bg(rgb(shown.bg))",
        "overflow_y_scroll()",
        "track_scroll(&view.scroll)",
    ] {
        assert!(HELP_VIEW.contains(needle), "the help screen lost {needle}");
    }
}

#[test]
fn the_counts_are_derived_from_the_rows() {
    // A literal total goes stale the day a chord is added, and a literal per
    // card count goes stale even sooner. Only the render path counts: this
    // file's own unit test feeds `header_counts` a sample number to pin its
    // wording, and that is not a painted total (#3048).
    let painted = HELP_VIEW.split("#[cfg(test)]").next().unwrap_or(HELP_VIEW);
    assert!(
        painted.contains("groups.iter().map(HelpGroup::count).sum()"),
        "the total must be summed from the groups"
    );
    assert!(
        painted.contains("group.count().to_string()"),
        "each card must print its own row count"
    );
    assert!(
        !painted.contains("36"),
        "the painted row total is hardcoded"
    );
}

#[test]
fn the_grid_collapses_on_a_narrow_window() {
    assert!(
        HELP_VIEW.contains("if view.narrow"),
        "the grid has no single-column fallback"
    );
    assert!(
        GUI_MAIN.contains("narrow: f32::from(window.viewport_size().width)"),
        "the window never tells the screen how wide it is"
    );
    assert!(
        GUI_MAIN.contains("root = root.child(help_screen(&view, cx))"),
        "the help screen is not attached to the render"
    );
}

/// The search box (#3511): the filter always worked on `/`, but nothing on
/// screen showed it. The header now mounts a real field where the crab was,
/// and the footer's old `/ query` chip is gone because the box owns the query.
#[test]
fn the_header_mounts_the_search_box() {
    assert!(
        HELP_VIEW.contains("fn search_box("),
        "the search box painter is gone"
    );
    let header = HELP_VIEW
        .split_once("let header = ")
        .expect("the help header moved")
        .1;
    let header = header
        .split_once("let mut body = ")
        .expect("the help header lost its end")
        .0;
    assert!(
        header.contains("search_box(view.filter.as_deref(), view.narrow, shown)"),
        "the header must mount the search box with the live query"
    );
    assert!(
        !HELP_VIEW.contains("\"🦀\""),
        "the crab is back in the header where the search box belongs"
    );
    assert!(
        !HELP_VIEW.contains("format!(\"/ {filter}\")"),
        "the footer prints the old / query chip again"
    );
}

/// Clicking the box arms the filter through the one door the `/` key uses,
/// and the screen takes the `cx` that click needs (#3511).
#[test]
fn the_search_box_arms_the_filter_on_click() {
    assert!(
        HELP_VIEW.contains("pub(crate) fn help_screen("),
        "help_screen moved or lost its visibility"
    );
    assert!(
        HELP_VIEW.contains("cx: &mut Context<crate::Dashboard>"),
        "help_screen must take cx so the box can take a click"
    );
    assert!(
        HELP_VIEW.contains("this.arm_help_filter(cx)"),
        "the box click must arm the filter through the one door"
    );
    let screens = include_str!("../gui/dashboard_screens.rs");
    assert!(
        screens.contains("pub(crate) fn arm_help_filter("),
        "the one arm door is gone from dashboard_screens"
    );
}

/// A reader who opens the reference and types a letter is answered: the
/// first printable character arms the search and lands in the query, the
/// same rule the sessions rail already follows (#2812, #3511).
#[test]
fn a_typed_letter_on_the_help_screen_arms_the_search() {
    let keys = include_str!("../gui/dashboard_keys.rs");
    let block = keys
        .split_once("if self.help_open {")
        .expect("the help key block moved")
        .1;
    let block = block
        .split_once("// A warning that stopped a pick has one answer")
        .expect("the help key block lost its end")
        .0;
    assert!(
        block.contains("self.arm_help_filter(cx);"),
        "the slash key must arm the search through the one door"
    );
    assert!(
        block.contains("ks.key != \"escape\""),
        "Esc must be named out of the type-ahead or it would arm the filter"
    );
    assert!(
        block.contains("filter.push(ch);"),
        "the letter that armed the search must also land in it"
    );
    assert!(
        block.contains("!ks.modifiers.platform && !ks.modifiers.control"),
        "cmd and ctrl chords must not type into the search"
    );
    assert!(
        block.contains("self.help_scroll.set_offset(gpui::point(px(0.0), px(0.0)))"),
        "every query change must scroll the body back to the top"
    );
}

/// The screen prints why it is empty: a query that matches nothing names
/// itself, and the footer's Esc label stops promising close while the first
/// Esc clears (#3511).
#[test]
fn the_empty_state_and_the_esc_label_are_wired() {
    assert!(
        HELP_VIEW.contains("no_match_line(query)"),
        "the body must print the no-match line"
    );
    assert!(
        HELP_VIEW.contains("esc_label(view.filter.as_deref())"),
        "the footer must label Esc from the filter's state"
    );
    assert!(
        HELP_VIEW.contains("SEARCH_PLACEHOLDER"),
        "the idle box must print its placeholder"
    );
}
