//! The cache price breakdown panel and the key footer.
//!
//! Labels are render-side strings; which of them show comes from
//! [`input::advertises`], so a key the handler ignores is never advertised
//! and the footer cannot promise a dead key. Colours and lengths follow the
//! live palette and the rem scale like the rest of the dashboard, so `/theme`
//! and window zoom reach this panel too.

use gpui::{Div, SharedString, div, prelude::*, rems, rgb};

use crate::palette;
use crate::theme::{self, Size};
use opencrabs::ui_core::keys::UiKey;
use opencrabs::ui_core::usage::input::{self, DashboardState};
use opencrabs::ui_core::usage::view_model::CacheView;

fn text(s: impl Into<SharedString>, size: Size, color: u32) -> Div {
    theme::text(s, size, color)
}

/// One labelled amount: a faint caption over the value. The caller picks the
/// value's ink, so `saved` keeps the semantic green while the rest read in the
/// palette's normal text.
fn metric(label: &str, value: &str, size: Size, color: u32) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(rems(0.1))
        .child(text(
            label.to_string(),
            Size::Xs,
            palette::current().text_faint,
        ))
        .child(text(value.to_string(), size, color))
}

/// The breakdown the Enter key opens on the Cache card: a totals panel, one
/// card per model, then the footnotes. Every value is the view model's own
/// formatted string; this only chooses how they are laid out and coloured.
pub fn panel(cache: Option<&CacheView>) -> Div {
    let shown = palette::current();
    let mut body = div().flex().flex_col().w_full().gap(rems(0.75)).child(text(
        "Cache price breakdown",
        Size::Sm,
        shown.text_title,
    ));

    let Some(c) = cache else {
        return body.child(text(
            "no cache data recorded for this period",
            Size::Xs,
            shown.text_faint,
        ));
    };

    // Totals: one themed panel, the four amounts as labelled cells that wrap
    // instead of clipping at a narrow width or high zoom.
    body = body.child(
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(rems(1.25))
            .bg(rgb(shown.panel))
            .border_1()
            .border_color(rgb(shown.track))
            .rounded_md()
            .p(rems(1.0))
            .child(metric(
                "cached",
                &c.total.cached_str,
                Size::Sm,
                shown.text_strong,
            ))
            .child(metric(
                "read",
                &c.total.read_str,
                Size::Sm,
                shown.text_strong,
            ))
            .child(metric(
                "full rate",
                &c.total.full_rate_str,
                Size::Sm,
                shown.text_strong,
            ))
            .child(metric("saved", &c.total.saved_str, Size::Sm, shown.green)),
    );

    // Model cards share a wrapping grid: the 18rem basis fits two abreast in
    // a narrow dialog, three at the default width and four when wide, and
    // grow/shrink split the remainder so no row keeps a dead right margin.
    let mut grid = div().flex().flex_row().flex_wrap().gap(rems(0.75));
    for m in &c.models {
        grid = grid.child(
            div()
                .flex()
                .flex_col()
                .gap(rems(0.35))
                .flex_basis(rems(18.0))
                .flex_grow()
                .flex_shrink()
                .min_w_0()
                .bg(rgb(shown.panel_hi))
                .rounded_md()
                .p(rems(0.75))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(rems(0.5))
                        .child(text(m.model.clone(), Size::Sm, shown.text_strong).min_w_0())
                        .child(
                            text(
                                format!("{:.0}%", m.hit_pct),
                                Size::Sm,
                                super::usage_view::band_color(m.band),
                            )
                            .flex_shrink_0(),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(rems(1.0))
                        .child(metric("cached", &m.cached_str, Size::Xs, shown.text_normal))
                        .child(metric("read", &m.read_str, Size::Xs, shown.text_normal))
                        .child(metric(
                            "full rate",
                            &m.full_rate_str,
                            Size::Xs,
                            shown.text_normal,
                        ))
                        .child(metric("saved", &m.saved_str, Size::Xs, shown.green)),
                ),
        );
    }
    body = body.child(grid);

    body = body
        .child(text(c.footnote1.clone(), Size::Xs, shown.text_faint))
        .child(text(c.footnote2.clone(), Size::Xs, shown.text_faint));
    body
}

/// The key footer. A hint line is rendered only while [`input::advertises`]
/// says the key is live in this state, so the labels and the handler share
/// one rule set.
pub fn footer(dash: &DashboardState) -> Div {
    let hints: [(&str, UiKey); 8] = [
        ("esc close", UiKey::Esc),
        ("tab next card", UiKey::Tab),
        ("shift-tab prev card", UiKey::BackTab),
        ("enter breakdown", UiKey::Enter),
        ("t today", UiKey::Char('t')),
        ("w week", UiKey::Char('w')),
        ("m month", UiKey::Char('m')),
        ("a all time", UiKey::Char('a')),
    ];
    let mut bar = div().flex().flex_row().flex_wrap().gap(rems(0.75));
    for (label, key) in hints {
        if input::advertises(dash, key) {
            bar = bar.child(text(label, Size::Xs, palette::current().text_muted));
        }
    }
    bar
}
