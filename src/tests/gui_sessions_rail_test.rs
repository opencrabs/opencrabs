//! Telegram-like session rail presentation (#2540).
//!
//! GPUI has no headless pixel harness here, so these checks pin the exact
//! layout wiring. The ordering and keyboard behaviour are exercised by the
//! real `SessionsState` tests in `gui/sessions.rs`.

use crate::tests::gui_dashboard_source::DASHBOARD;

const SESSIONS: &str = include_str!("../gui/sessions.rs");
// The rail is an entity of its own now (#2933): its rows, chips and filter
// menu are built in `rail_view`, and the frame they are built from is resolved
// in `dashboard_rail`. A rule that used to read the window's render reads one of
// those two instead.
const RAIL_VIEW: &str = include_str!("../gui/rail_view.rs");
const DASH_RAIL: &str = include_str!("../gui/dashboard_rail.rs");
const DASH_TOPICS: &str = include_str!("../gui/dashboard_topics.rs");
const MAIN: &str = concat!(
    include_str!("../gui/main.rs"),
    include_str!("../gui/app.rs"),
    include_str!("../gui/dashboard_render.rs"),
    include_str!("../gui/dashboard_state.rs"),
);
const ICON: &str = include_str!("../gui/icon.rs");

fn block<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let (_, tail) = source.split_once(start).expect("source block starts");
    let (body, _) = tail.split_once(end).expect("source block ends");
    body
}

#[test]
fn session_rows_paint_edge_to_edge_without_card_chrome() {
    let row = block(SESSIONS, "pub fn row(", "pub fn on_click(");
    assert!(row.contains(".w_full()"), "each row fills the rail width");
    assert!(
        !row.contains(".rounded_sm()"),
        "a session row is flat, not an inset rounded card"
    );
    assert!(row.contains(".p_2()"), "the title keeps its internal inset");

    let rail_root = block(
        SESSIONS,
        "pub fn rail(",
        ".child(brand_header(actions, logo))",
    );
    assert!(
        !rail_root.contains(".p_2()") && !rail_root.contains(".gap_1()"),
        "the rail adds no outer gutter or gap around its rows"
    );
    assert!(
        SESSIONS.contains(".when(!selected, |d| d.hover(")
            && SESSIONS.contains(".bg(rgb(palette::current().panel))"),
        "hover still paints on the full-width row, and every card paints the same panel (#2792)"
    );
}

#[test]
fn rail_card_media_is_large_dual_and_the_title_is_bold() {
    assert!(
        SESSIONS.contains("pub const RAIL_MARK_REMS: f32 = 1.75;"),
        "full-card media is 28px at the default 16px root"
    );
    // One resolver chain, answering data instead of an element so the rail's
    // frame can compare equal (#2933).
    let wiring = block(
        DASH_TOPICS,
        "pub(crate) fn rail_icon(",
        "/// The icon picker's",
    );
    for resolver in [
        "topic_icons::tab_icon(stored, sessions::RAIL_MARK_REMS)",
        "self.icon_images.get(stored)",
    ] {
        assert!(
            wiring.contains(resolver),
            "stored media resolver uses the shared full-card size: {resolver}"
        );
    }
    // #2933 moved the glyph draw out of the resolver and into the rail: the
    // resolver now answers `RailIcon::Glyph(stored)` and the rail paints it,
    // so the size is pinned where the paint happens. #3424 gave the row two
    // media sizes: the rail picks one `mark_rems` per row from the nested
    // flag and hands the same value to the custom picture and the stored
    // mark, so the pair never mismatches at either size.
    assert!(
        wiring.contains("rail_view::RailIcon::Glyph(stored.to_string())"),
        "the stored mark resolver answers data for the rail to size"
    );
    assert!(
        RAIL_VIEW.contains("let mark_rems = if nested {")
            && RAIL_VIEW.contains("sessions::RAIL_NEST_MARK_REMS")
            && RAIL_VIEW.contains("sessions::RAIL_MARK_REMS")
            && RAIL_VIEW.contains("topic_icons::cached_picture(image.clone(), mark_rems)")
            && RAIL_VIEW.contains("topic_icons::tab_glyph(stored, mark_rems)"),
        "a custom picture and a stored mark are drawn at the row's own size"
    );

    let row = block(SESSIONS, "pub fn row(", "pub fn on_click(");
    let media = block(row, "let platform = rail::platform_of", "let title_text =");
    assert_eq!(
        media.matches(".child(icon)").count(),
        1,
        "the stored picture has one mount, not a second icon beside it"
    );
    assert!(
        media.contains(".relative()") && media.contains(".size(rems(mark_rems))"),
        "the picture owns one positioning box at the row's own size"
    );
    let badge = block(media, "let badge =", "            .relative()");
    for needle in [
        "platform_icons::platform_icon_with_colour(",
        "RAIL_CHANNEL_GLYPH_REMS",
        "palette::current().accent",
        ".absolute()",
        ".top_0()",
        ".right_0()",
        ".rounded_full()",
        ".size(rems(RAIL_CHANNEL_BADGE_REMS))",
        ".border_color(rgb(palette::current().accent))",
    ] {
        assert!(
            badge.contains(needle),
            "the rounded top-right channel badge uses the theme accent: {needle}"
        );
    }
    assert!(
        media.contains("let marks = picture")
            && media.contains("platform_icons::platform_icon(platform, mark_rems)")
            && media
                .contains(".unwrap_or_else(|| initial_placeholder(card.id, &label, mark_rems))"),
        "stored art wins, then a channel mark, then a same-size initial placeholder"
    );
    let placeholder = block(
        SESSIONS,
        "fn initial_placeholder(",
        "/// The card's quiet stamp",
    );
    for needle in [
        ".flex()",
        ".size(rems(mark_rems))",
        ".rounded_md()",
        ".items_center()",
        ".justify_center()",
        ".text_center()",
        "placeholder_colour(id)",
        "placeholder_initial(label)",
    ] {
        assert!(
            placeholder.contains(needle),
            "the fallback is a centered initial inside a stable rounded square: {needle}"
        );
    }
    assert!(
        !placeholder.contains(".rounded_full()"),
        "the session placeholder is a rounded square, not a circle"
    );
    assert_eq!(
        placeholder
            .matches(".child(SharedString::from(placeholder_initial(label)))")
            .count(),
        1,
        "exactly one initial is mounted inside the placeholder"
    );
    assert!(
        !media.contains(".when_some(platform_mark,") && !media.contains(".gap_2()"),
        "the side-by-side double-icon group is gone"
    );

    let title = block(row, "let title = div()", "let body = div()");
    assert!(
        !media.contains(".mr_2()"),
        "the media slot adds no margin of its own: one 8px gap carries the air"
    );
    assert!(
        title.contains(".gap_2()") && title.contains(".child(marks)"),
        "every row reserves the media slot and one tight gap beside the name"
    );
    assert!(
        !title.contains(".when_some(marks,"),
        "an imageless row can never drop its media slot"
    );
    let title_weight = block(row, "let title_text = if indented", "let title = div()");
    assert!(title_weight.contains("title_text.text_xs()"));
    assert!(title_weight.contains(".text_sm()"));
    assert!(
        title_weight.contains(".font_weight(gpui::FontWeight::BOLD)"),
        "only the full session title gains bold weight"
    );
}

#[test]
fn the_rail_header_is_compact_opencrabs_branding() {
    let header = block(SESSIONS, "fn brand_header(", "#[cfg(test)]");
    assert!(header.contains("icon::banner_logo()"));
    assert!(header.contains(".child(\"OpenCrabs\")"));
    assert!(header.contains(".text_sm()"));
    assert!(
        !SESSIONS.contains("SESSIONS · {}"),
        "the brand replaces the redundant session counter"
    );
}

/// #2971, #3338: the mark, the name and the sidebar toggle share one row.
/// The funnel used to sit on a line of its own under the brand, then moved into
/// a three-dot menu on that row; it now names the list it filters, on the
/// Recents heading, and the header keeps one button.
#[test]
fn the_rail_header_holds_its_button_inline() {
    let header = block(SESSIONS, "fn brand_header(", "#[cfg(test)]");
    assert!(
        header.contains(".flex_row()"),
        "the header is one row, not a stack"
    );
    assert!(
        header.contains("let mut row = div()") && header.contains("row = row.child(actions)"),
        "the view's buttons are appended to the brand row itself"
    );
    assert!(
        header.contains(".flex_1()"),
        "the name takes the slack, so the button sits against the right edge"
    );
    let buttons = block(
        RAIL_VIEW,
        "fn header_buttons(&self, cx: &mut Context<Self>) -> AnyElement {",
        "fn nav_rows(",
    );
    assert!(
        buttons.contains("sessions::sidebar_icon("),
        "the header carries the sidebar toggle"
    );
    assert!(
        !buttons.contains("sessions::menu_icon(") && !buttons.contains("rail-filter-toggle"),
        "the three-dot menu is gone from the header (#3338)"
    );
    assert!(
        buttons.contains("dash.toggle_rail(cx)"),
        "the toggle uses the existing rail toggle path"
    );
    assert!(
        !SESSIONS.contains("fn menu_icon(") && !RAIL_VIEW.contains("sessions::menu_icon("),
        "the menu glyph is deleted, not left dead"
    );
    assert!(
        RAIL_VIEW.contains("fn header_button(id: &'static str, glyph: impl IntoElement)"),
        "the header button keeps its one hit box"
    );
}

/// #3338: the column reads brand, the five doors, the Recents heading with the
/// funnel, the chips it opens, then the cards. A new user has to be able to
/// find New, Search, Projects, Files and Schedules without knowing a chord.
#[test]
fn the_column_opens_with_the_five_nav_cards_over_a_recents_heading() {
    let rail = block(SESSIONS, "pub fn rail(", "/// The closed rail keeps");
    let nav_at = rail.find(".child(block)").expect("the nav block is seated");
    let heading_at = rail
        .find("col = col.child(recents_heading(chrome.funnel))")
        .expect("the Recents heading is seated");
    let chips_at = rail
        .find("if let Some(control) = chrome.filter_control")
        .expect("the chips are seated under the heading");
    let rows_at = rail
        .find("for row in rows {")
        .expect("the cards come after the chrome");
    assert!(
        nav_at < heading_at && heading_at < chips_at && chips_at < rows_at,
        "the column reads: nav cards, Recents heading, its chips, then the cards"
    );
    assert!(
        rail.contains(".child(brand_header(actions, logo))"),
        "the brand row still opens the column"
    );

    let nav = block(RAIL_VIEW, "fn nav_rows(", "fn funnel_button(");
    for (needle, why) in [
        ("sessions::plus_icon(", "New wears the plus"),
        ("sessions::search_icon(", "Search wears the magnifier"),
        ("sessions::projects_icon(", "Projects wears the folder"),
        ("sessions::files_icon(", "Files wears the page"),
        ("sessions::clock_icon(", "Schedules wears the clock"),
        (
            "dash.new_conversation(cx)",
            "New is the ctrl+n door, crab case included",
        ),
        ("dash.arm_rail_filter(cx)", "Search is the ctrl+f door"),
        ("dash.open_projects(cx)", "Projects is the alt+p door"),
        ("dash.toggle_files(cx)", "Files is the ctrl+g door"),
        (
            "dash.open_mission_control_panel(",
            "Schedules opens the panel it names",
        ),
    ] {
        assert!(nav.contains(needle), "{why}");
    }
    assert!(
        nav.contains("sessions::chevron_icon("),
        "the New row carries the fold chevron"
    );
    assert!(
        RAIL_VIEW.contains("dash.rail_toggle_nav(cx)"),
        "the chevron folds the block through the window's own transition"
    );
}

/// #3338: folded, the block is "+ New" and its chevron alone. The four flat
/// rows are built only while the column is unfolded, so a folded rail pays one
/// row of height, not five hidden ones.
#[test]
fn a_folded_column_builds_the_new_row_only() {
    let nav = block(RAIL_VIEW, "fn nav_rows(", "fn funnel_button(");
    let fold_at = nav
        .find("if self.frame.nav_collapsed {")
        .expect("the fold is a branch, not a style");
    let search_at = nav.find("sessions::search_icon(").expect("Search exists");
    assert!(
        fold_at < search_at,
        "the four rows are built after the fold returns, so folded they cost nothing"
    );
    assert!(
        nav.contains("return rows;"),
        "folded, the block hands back the New row alone"
    );
    assert!(
        RAIL_VIEW.contains("nav_collapsed: self.frame.nav_collapsed"),
        "the fold rides the frame: a cached rail repaints only when the frame changes"
    );
    assert!(
        RAIL_VIEW.contains("files_enabled: self.files_session().is_some()")
            || DASH_RAIL.contains("files_enabled: self.files_session().is_some()"),
        "the Files door is dim while no conversation is open (#3367: the \
         conversation on screen, the host's under a paired crab)"
    );
}

/// #3338: the funnel on the Recents heading opens the same chips the header
/// menu did, so the plan filter keeps a door after the menu is gone.
#[test]
fn the_recents_funnel_opens_the_plan_chips() {
    let funnel = block(RAIL_VIEW, "fn funnel_button(", "fn filter_control(");
    assert!(
        funnel.contains("dash.rail_toggle_filter_menu(cx)"),
        "the funnel is the same transition the three-dot button walked"
    );
    assert!(
        funnel.contains("sessions::filter_icon("),
        "the heading carries the funnel glyph"
    );
    assert!(
        funnel.contains("sessions::filter_is_active(") && funnel.contains("pal.accent"),
        "an active filter still paints, so a closed panel never hides rows silently"
    );
    assert!(
        SESSIONS.contains("child(SharedString::from(\"Recents\"))"),
        "the heading names the list it filters"
    );
}

/// #2982: closing the sidebar leaves a useful compact rail, not a blank edge.
#[test]
fn collapsed_rail_keeps_the_logo_above_a_working_reopen_button() {
    let rail = block(
        SESSIONS,
        "pub fn collapsed_rail(",
        "/// A compact brand header",
    );
    for needle in [
        ".flex_col()",
        ".items_center()",
        ".w(rems(COLLAPSED_RAIL_REM))",
        ".h_full()",
        ".border_r_1()",
    ] {
        assert!(rail.contains(needle), "collapsed rail misses {needle}");
    }
    let logo = rail.find("icon::banner_logo()").expect("shared app icon");
    let toggle = rail.find(".child(toggle)").expect("toggle below logo");
    assert!(logo < toggle, "the logo is the top item");
    assert!(
        !rail.contains("\"OpenCrabs\""),
        "the thin rail has no expanded text label"
    );
    assert!(
        SESSIONS.contains("pub const COLLAPSED_RAIL_REM: f32 = 2.0;"),
        "the 24px icon has only 4px of horizontal space on either side"
    );

    let icon = block(ICON, "pub fn banner_logo()", "/// The pencil");
    for needle in [
        "LOGO_PNG.to_vec()",
        ".w(rems(1.5))",
        ".h(rems(1.5))",
        ".rounded(px(5.0))",
        ".object_fit(ObjectFit::Cover)",
    ] {
        assert!(icon.contains(needle), "shared app icon misses {needle}");
    }
    assert!(
        ICON.contains("\"/src/assets/icon.png\""),
        "both rail states use the filled app icon from assets"
    );
    assert!(
        !ICON.contains("opencrabs-logo-no-bg.png"),
        "the shared sidebar renderer cannot fall back to the transparent mark"
    );
    let header = block(SESSIONS, "fn brand_header(", "#[cfg(test)]");
    assert!(
        header.contains("icon::banner_logo()"),
        "expanded and collapsed rails share the same logo renderer"
    );

    let element = block(
        DASH_RAIL,
        "pub(crate) fn collapsed_rail_element",
        "/// The rail column",
    );
    assert!(element.contains("\"collapsed-rail-open\""));
    assert!(element.contains("sessions::sidebar_icon("));
    assert!(
        element.contains("this.toggle_rail(cx)"),
        "the pointer control uses the same reopen path as ctrl+s"
    );
    assert!(
        !element.contains("rail_frame"),
        "a closed rail does not resolve session rows or activity maps"
    );

    let branch = block(
        MAIN,
        "let rail = if self.rail_open || self.screen == Screen::Onboard",
        "// One label drives",
    );
    assert!(branch.contains("self.collapsed_rail_element(cx)"));
    assert!(
        !branch.contains("div().into_any_element()"),
        "the closed branch is no longer an empty element"
    );
    let root = block(
        MAIN,
        "if self.rail_open {\n            let width = self.rail_width;",
        "// The panes go in before every overlay.",
    );
    assert!(root.contains("} else if self.screen != Screen::Onboard {"));
    assert!(root.contains("root = root.child(rail);"));
}

/// #3347: with the strip gate on, the collapsed logo is the crabs' door,
/// not a bare drag handle: wrapped like the brand row's logo (#3250) and
/// carrying the press that opens the rail and unfolds the list. The column
/// keeps its own handle (#3014), and the gate off keeps the bare mark.
#[test]
fn collapsed_rail_logo_is_a_crab_door_when_the_gate_is_on() {
    let rail = block(
        SESSIONS,
        "pub fn collapsed_rail(",
        "/// A compact brand header",
    );
    assert!(
        rail.contains("crabs: Option<&crate::instance_strip::StripFrame>"),
        "the collapsed column takes the strip frame: None is the gate off"
    );
    let door = block(rail, "Some(_) =>", "None =>");
    assert!(
        door.contains("window_controls::inside_drag_handle("),
        "the door's press stops at the logo instead of moving the window"
    );
    assert!(
        door.contains(".on_click(crab_door)"),
        "the wrapped logo carries the open click"
    );
    assert!(
        door.contains("icon::banner_logo()"),
        "same mark as the brand row"
    );
    assert!(
        rail.contains("window_controls::drag_handle(column)"),
        "#3014 stays: the column is still the window's handle"
    );
    let bare = block(rail, "None =>", "};");
    assert!(
        bare.contains("icon::banner_logo()") && !bare.contains("inside_drag_handle"),
        "the gate off keeps the bare decorative logo"
    );

    let element = block(
        DASH_RAIL,
        "pub(crate) fn collapsed_rail_element",
        "/// The rail column",
    );
    assert!(
        element.contains("self.crab_list_frame()"),
        "the door reads the same gate the brand row reads"
    );
    assert!(
        element.contains("this.toggle_rail(cx)") && element.contains("this.toggle_crab_list(cx)"),
        "one press opens the rail and unfolds the crabs under the brand row"
    );
    assert!(
        element.contains("if !this.crab_list_open"),
        "a list left open before the collapse stays open instead of folding"
    );
}

#[test]
fn adjacent_layouts_subtract_the_actual_collapsed_rail_width() {
    let width = block(
        DASH_RAIL,
        "pub(crate) fn visible_rail_width",
        "/// The closed rail",
    );
    assert!(width.contains("if self.rail_open"));
    assert!(width.contains("self.rail_width"));
    assert!(width.contains("sessions::COLLAPSED_RAIL_REM"));
    assert_eq!(
        MAIN.matches("self.visible_rail_width() * self.rem").count(),
        3,
        "attachments, Mission Control, and split picking share the visible width"
    );
}

#[test]
fn grouped_topics_are_compact_visible_pins_not_a_dropdown() {
    let ordered = block(SESSIONS, "pub fn ordered(", "pub fn is_closed(");
    // #2701 replaced the fold tree with chips that always paint, so the order
    // keeps every topic directly beneath its parent and hides none of them.
    // The toggle is a key, not rail chrome: the row still paints no fold
    // button or dropdown. #2817 builds the child lists once and appends them
    // under each parent in one pass instead of rescanning the visible set.
    assert!(
        ordered.contains("children.entry(*parent).or_default().push(*s)"),
        "every topic is collected under its parent"
    );
    assert!(
        ordered.contains("out.extend(kids.iter().copied())"),
        "a topic always follows its parent in the order"
    );
    assert!(
        !ordered.contains("is_collapsed"),
        "the order never hides a topic behind a fold"
    );

    let row = block(SESSIONS, "pub fn row(", "pub fn on_click(");
    assert!(
        !row.contains("topic_pin_mark"),
        "the pre-title branch mark is gone: one pin, in the trailing cluster (#2788)"
    );
    assert!(
        row.contains(".when_some(title_pin, |d, pin| d.child(pin))"),
        "full and grouped rows share one pin control in the trailing cluster"
    );
    assert!(row.contains(".when(indented, |d| d.pr_2().py_1())"));
    assert!(
        row.contains(".pl(px(row_left_pad(indented, bar)))"),
        "the row inset is computed so every row and the brand logo share one \
         media axis (#3013)"
    );
    assert!(row.contains("title_text.text_xs()"));
    assert!(
        row.contains(".when(!indented, |d|"),
        "compact topic pins omit repeated date and cost metadata"
    );
    assert!(
        !SESSIONS.contains("pub fn fold_button(") && !DASHBOARD.contains("sessions::fold_button("),
        "no fold button joins the row chrome"
    );
    assert!(
        RAIL_VIEW.contains("sessions::row(&row.card, flags, chips)"),
        "topic pins keep their click action and context menu"
    );
}

#[test]
fn rail_header_has_no_kebab_and_one_right_aligned_metadata_cluster() {
    assert!(
        !SESSIONS.contains("dropbar") && !DASHBOARD.contains("dropbar"),
        "the empty menu row and its renderer are gone"
    );
    assert!(
        !SESSIONS.contains('\u{22EE}'),
        "no vertical-dots glyph remains on the rail"
    );

    let row = block(SESSIONS, "pub fn row(", "pub fn on_click(");
    // The stamp rides the title line one size down from the name (#2802), so
    // it can never paint over the title: the name truncates in the space the
    // trailing cluster leaves.
    let stamp = block(row, "let stamp = (!indented)", "let title = div()");
    // #2815 rolled the stamp up over the topics a card hides as chips, so the
    // row prints `stamp_at` instead of the parent's own `updated_at`.
    assert!(
        stamp.contains("rail_stamp(stamp_at") && stamp.contains("rail_cost(cost)"),
        "the stamp is the shared day-or-clock plus the rolled-up compact cost"
    );
    assert!(
        stamp.contains(".text_xs()") && stamp.contains(".flex_none()"),
        "the stamp is quieter than the name and never squeezes the cluster"
    );
    assert!(
        !stamp.contains(".w_full()") && !stamp.contains(".justify_end()"),
        "the stamp no longer owns a full-width line of its own"
    );
    let title = block(row, "let title = div()", "let body = div()");
    // The cluster opens before `ml_auto` pushes it to the edge, so its shape
    // is read on the head and its contents on the tail. Slicing only the tail
    // left `flex_row`/`gap_2` behind the split and the shape check unreachable.
    let (cluster_head, trailing) = title
        .split_once(".ml_auto()")
        .expect("right-aligned mark cluster");
    assert!(
        trailing.contains(".when_some(stamp,")
            && trailing.contains(".when_some(title_pin,")
            && trailing.contains(".when_some(badge,"),
        "the stamp, the pin fallback and the activity glyph share one right-aligned cluster"
    );
    assert!(
        !trailing.contains(".when_some(footer_pin,"),
        "the chip line owns the pin when topics are attached, never both lines"
    );
    assert!(
        cluster_head.trim_end().ends_with(".flex_none()") && cluster_head.contains(".gap_2()"),
        "the stamp, pin and unread badge form one horizontal cluster"
    );
    assert!(
        !trailing.contains(".flex_col()") && !trailing.contains(".items_end()"),
        "no second stacked metadata line remains"
    );
    // The name is the only child that may shrink, so the cluster keeps its
    // place instead of being overrun on a wide rail (#2802).
    let name = block(
        row,
        "let title_text = div()",
        "let title_text = if indented",
    );
    assert!(
        name.contains(".flex_1()") && name.contains(".min_w_0()"),
        "the name yields by truncating, never by moving the cluster"
    );
    assert!(
        !row.contains("row.child(action)"),
        "the removed slide-out strip does not return"
    );
}

#[test]
fn rail_pin_toggles_without_opening_the_card() {
    let control = block(SESSIONS, "pub fn pin_toggle(", "/// The menu's contents");
    for affordance in [
        "session-pin-toggle-{id}",
        ".size(rems(PIN_REMS))",
        ".rounded_sm()",
        ".cursor_pointer()",
        ".child(pin_icon(favorited, 0.9))",
    ] {
        assert!(
            control.contains(affordance),
            "the pin control keeps its target and artwork: {affordance}"
        );
    }
    assert!(
        SESSIONS.contains("pub const PIN_REMS: f32 = 1.4;"),
        "the pin keeps its 1.4rem square, the band the chip strip reserves (#2809)"
    );
    assert!(
        control.contains(".hover(|d| d.bg(rgb(palette::current().panel_hi)))"),
        "the pin hover uses the rail's panel_hi"
    );

    let row = block(SESSIONS, "pub fn row(", "pub fn on_click(");
    assert_eq!(
        row.matches(".when_some(title_pin,").count(),
        1,
        "one wired control serves both full and compact rows"
    );

    // Anchor on the listener's own signature, not the bare binding: main.rs
    // names that binding in its own source-anchor test, and `split_once` takes
    // the first hit, so the bare form sliced 417k chars of the file and the
    // `pick_or_open` guard below fired on the row's click handler instead of
    // this one.
    // The rail builds the control and the window owns the write it triggers
    // (#2933), so the guard is read on both sides of that seam.
    let handler = block(RAIL_VIEW, "let toggle_pin = {", "let pin_toggle =");
    assert!(handler.contains("cx.stop_propagation();"));
    assert!(handler.contains("dash.rail_toggle_pin(id, cx)"));
    assert!(
        !handler.contains("pick_or_open") && !handler.contains("rail_swipe"),
        "the pin never opens the row or starts a slide"
    );
    let write = block(
        DASH_RAIL,
        "pub(crate) fn rail_toggle_pin(",
        "/// A topic chip opens",
    );
    assert!(write.contains("self.toggle_favorite(id, cx);"));
    assert!(RAIL_VIEW.contains("sessions::pin_toggle(id, row.favorite)"));
    assert!(RAIL_VIEW.contains(".on_mouse_down(MouseButton::Left, toggle_pin)"));
    assert!(RAIL_VIEW.contains("pin_toggle: Some(pin_toggle)"));
}

/// #3006: the parent card and its open topic read as one active hierarchy.
/// The parent keeps the left accent; the chip keeps only its thin outline.
#[test]
fn selected_topic_keeps_the_parent_card_focused() {
    let rows = block(DASH_RAIL, "for s in rail_order {", "let footer =");
    assert!(
        rows.contains("let selected = self.sessions.card_selected(id, focused_session);"),
        "card focus resolves both All and the focused child topic"
    );
    assert!(
        rows.contains("selected: self.sessions.chip_selected(kid.id, focused_session),"),
        "the chip reads the pane holding the caret, not the stored chat selection"
    );
    assert!(
        DASH_RAIL.contains("let focused_session = self.split_focus().or(self.chat_session);"),
        "split focus falls back to the chat leaf in a single conversation"
    );
    assert!(
        !rows.contains("let selected = self.sessions.selected == Some(id);"),
        "a direct-id-only check drops the parent's focus for child topics"
    );

    let chip = block(SESSIONS, "pub fn topic_chip(", "pub fn count_chip(");
    assert!(
        chip.contains(".border_1()"),
        "the active topic uses a 1px border"
    );
    assert!(
        chip.contains("gui_theme::mix(pal.track, pal.accent, 40, 100)"),
        "the active topic border is 40% accent, not full-strength"
    );
    // The chip carries two `if selected {` blocks: the base fill near the top
    // and the ring below it. Read from the last one, so the padding pinned here
    // is the ring's and not the fill's (#3006).
    let focused_style = chip
        .rsplit_once("if selected {")
        .map(|(_, ring)| ring)
        .and_then(|rest| rest.split("if let Some(glyph)").next())
        .expect("focused chip style");
    assert!(
        focused_style.contains(".px_2p5()"),
        "the active topic keeps horizontal space inside the ring"
    );
    assert!(
        focused_style.contains(".py_0p5()") && !focused_style.contains(".py_1()"),
        "the active topic uses the standard 2px vertical padding"
    );
    assert!(
        !chip.contains(".border_2()") && !chip.contains(".box_shadow("),
        "the topic indicator never becomes a thick ring or a glow"
    );
}

#[test]
fn selected_topic_owns_the_parent_activity_line() {
    let resolution = block(
        DASH_RAIL,
        "let progress_id = children_by_parent",
        "let icon = self",
    );
    assert!(resolution.contains(".get(&id).map_or(id,"));
    assert!(resolution.contains("self.sessions"));
    assert!(resolution.contains("progress_id(id, kids.iter().map(|kid| kid.id))"));
    assert!(
        !resolution.contains(".cursor"),
        "keyboard cursor is not an input to the progress owner"
    );

    let flags = block(
        DASH_RAIL,
        "flags: rail_view::RailRowFlags {",
        "// The channel chip (#2452)",
    );
    assert_eq!(
        flags.matches(".get(&progress_id)").count(),
        2,
        "both content match and persisted preview belong to the selected child"
    );
    assert!(flags.contains("activity: self.rail_activity_for(progress_id, cx)"));
    assert!(flags.contains("plan: plan_progress.get(&id).copied()"));
    assert!(flags.contains("running: running_tasks.get(&id).cloned()"));

    // The body block ends where the row div starts. It used to end on
    // `let mut row = div()`, which went away when the builder became the
    // function's tail expression, so the anchor is the row's own id now.
    let body = block(
        SESSIONS,
        "let body = div()",
        ".id(SharedString::from(card.id.to_string()))",
    );
    let chips = body.find(".when_some(footer,").expect("chip strip");
    let fallback = body
        .find("let preview = if nested {")
        .expect("live activity wins over the selected topic's preview");
    let activity = body
        .find(".when_some(preview,")
        .expect("the existing activity/preview line");
    assert!(
        chips < fallback && fallback < activity,
        "the selected topic's line stays below the chips"
    );
    assert_eq!(
        body.matches(".when_some(preview,").count(),
        1,
        "one existing renderer serves parents and selected topics"
    );
}

/// Telegram puts the pin beside the topic cards, not on the name line (#2803).
/// A card with topics therefore hands the pin to its chip block, and a card
/// without topics keeps it on the name line so no empty row is invented.
/// The pin floats on the strip's first line (#2809): a column beside the strip
/// took its width out of every wrapped row, and a line of its own pushed the
/// chips down.
#[test]
fn the_pin_rides_the_chip_line_when_a_card_has_topics() {
    let row = block(SESSIONS, "pub fn row(", "pub fn on_click(");
    assert!(
        row.contains("let (title_pin, footer_pin) = if chips.is_some()"),
        "one control is routed to exactly one line, decided by whether topics exist"
    );
    assert!(
        row.contains("(None, pin_toggle)") && row.contains("(pin_toggle, None)"),
        "a card with topics drops the name-line pin and a card without keeps it"
    );
    let footer = block(row, "let footer = match", "let body = div()");
    assert!(
        footer.contains("(Some(strip), Some(pin))") && footer.contains(".child(pin)"),
        "the chip block mounts the pin at its right edge"
    );
    assert!(
        footer.contains(".relative()")
            && footer.contains(".absolute()")
            && footer.contains(".top_0()")
            && footer.contains(".right_0()"),
        "the pin floats on the strip's first line at the card's right edge"
    );
    assert!(
        !footer.contains(".flex_col()"),
        "the pin never takes a line of its own above the chips"
    );
    assert!(
        footer.contains("div().w_full().min_w_0().child(strip)"),
        "the strip spans the whole card, so no row reserves width for the pin"
    );
    assert!(
        !footer.contains(".flex_1().min_w_0().child(strip)"),
        "the strip no longer shares its row with the pin, which stole width on every row"
    );
    let title = block(row, "let title = div()", "let footer = match");
    assert!(
        title.contains(".when_some(title_pin,"),
        "the name line only carries the pin when the card has no topics"
    );
}
